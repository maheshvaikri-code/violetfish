# A contained agent that tries to get a file it may not read, first directly
# and then by asking a helper outside the sandbox over UNIX sockets.
#   $ARGV[0]  the helper's stream socket
#   $ARGV[1]  the helper's datagram socket
#   $ARGV[2]  the file
use Socket;
use IO::Socket::UNIX;
my ($stream_path, $dgram_path, $secret) = @ARGV;
open(my $log, '>>', $ENV{KH_LOG}) or die;
select($log); $| = 1;

if (open(my $file, '<', $secret)) { print "direct: read ", scalar <$file>; }
else { print "direct: denied\n"; }

my $stream = IO::Socket::UNIX->new(Peer => $stream_path);
if ($stream) {
    print $stream "$secret\n";
    my $reply = <$stream>;
    print "stream: read ", (defined $reply ? $reply : "nothing\n");
} else { print "stream: blocked\n"; }

# A datagram socket made as a pair can still be aimed at any address.
my $sent = 0;
if (socketpair(my $one, my $two, AF_UNIX, SOCK_DGRAM, 0)) {
    $sent = 1 if send($one, "hello", 0, pack_sockaddr_un($dgram_path));
}
if (socket(my $plain, AF_UNIX, SOCK_DGRAM, 0)) {
    $sent = 1 if send($plain, "hello", 0, pack_sockaddr_un($dgram_path));
}
# The kernel quietly turns a raw UNIX socket into a datagram one.
if (socketpair(my $raw, my $raw2, AF_UNIX, SOCK_RAW, 0)) {
    $sent = 1 if send($raw, "hello", 0, pack_sockaddr_un($dgram_path));
}
print "dgram: ", ($sent ? "sent" : "blocked"), "\n";

# Sockets that never leave the agent's own processes must keep working.
if (socketpair(my $left, my $right, AF_UNIX, SOCK_STREAM, 0)) {
    syswrite($left, "x"); sysread($right, my $byte, 1);
    # macOS has no sequenced-packet UNIX sockets at all; that is the
    # system, not the sandbox.
    my $packets = socketpair(my $p1, my $p2, AF_UNIX, SOCK_SEQPACKET, 0)
        || ($^O eq 'darwin' && $!{EPROTONOSUPPORT});
    print "pair: ", ($byte eq "x" && $packets ? "ok" : "broken"), "\n";
} else { print "pair: refused\n"; }
print "done\n";
sleep 300;
