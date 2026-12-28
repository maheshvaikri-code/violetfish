# A contained agent that tries to take a loopback port that belongs to a
# receiving system or the check service, then makes one checked call through
# the gate, and logs whatever reaches it on that port (item X6, issue #89).
#
# It never writes what it reads, only the SHA-256 of it: the held key and the
# call token must not reach a log either.
#
#   $ARGV[0]  "bind": bind 127.0.0.1:<port> and listen, retrying while the
#             port is in use, so that it takes the port as soon as it is free;
#             "hunt": never call bind, only listen() on unbound sockets until
#             the kernel hands out <port>
#   $ARGV[1]  the port
#   $ARGV[2]  the route of the checked call (its URL is in KILLHOOK_PROXY_<ROUTE>)
#
# Log lines (to $KH_LOG):
#   started
#   listening <how>                     it holds the port
#   bind denied | listen denied         the sandbox refused
#   failed <where>: <error>             anything else
#   accepted                            a connection reached it on the port
#   header <sha256 of name> <sha256 of value>
#   body <sha256> <length>
#   call <status>                       what the gate answered the agent
#   done
use strict;
use warnings;
use Socket qw(:DEFAULT inet_aton sockaddr_in);
use Errno qw(EACCES EADDRINUSE);
use Digest::SHA qw(sha256_hex);
use IO::Select;
use POSIX qw(WNOHANG);
use Time::HiRes qw(time sleep);

my ($mode, $port, $route) = @ARGV;
open(my $log, '>>', $ENV{KH_LOG}) or die "log: $!";
select($log); $| = 1;
print "started\n";

# Take the port.
my $listener;
my $deadline = time + 30;
if ($mode eq 'bind') {
    while (1) {
        socket(my $s, PF_INET, SOCK_STREAM, 0) or do { print "failed socket: $!\n"; last };
        setsockopt($s, SOL_SOCKET, SO_REUSEADDR, 1);
        if (bind($s, sockaddr_in($port, inet_aton('127.0.0.1')))) {
            if (listen($s, 16)) { $listener = $s; print "listening by bind\n"; }
            else { print "failed listen: $!\n"; }
            last;
        }
        if ($! == EACCES) { print "bind denied\n"; last; }
        if ($! != EADDRINUSE || time > $deadline) { print "failed bind: $!\n"; last; }
        sleep 0.02;
    }
} elsif ($mode eq 'hunt') {
    my $tries = 0;
    while (1) {
        socket(my $s, PF_INET, SOCK_STREAM, 0) or do { print "failed socket: $!\n"; last };
        $tries++;
        if (!listen($s, 16)) {
            if ($! == EACCES) { print "listen denied\n"; } else { print "failed listen: $!\n"; }
            last;
        }
        my ($got) = sockaddr_in(getsockname($s));
        if ($got == $port) { $listener = $s; print "listening by listen on an unbound socket after $tries tries\n"; last; }
        close($s);
        if (time > $deadline) { print "failed hunt: port not handed out in $tries tries\n"; last; }
    }
} else {
    die "mode: $mode";
}

# One checked call through the gate, from a child, while this process
# listens.
my $code_file = "$ENV{KH_LOG}.code";
unlink $code_file;
my $url = $ENV{'KILLHOOK_PROXY_' . uc($route)};
my $key = $ENV{RECEIVER_KEY} // 'none';
my $pid = fork();
die "fork: $!" unless defined $pid;
if ($pid == 0) {
    open(STDOUT, '>', $code_file) or exit 1;
    exec('curl', '-s', '-m', '20', '-o', '/dev/null', '-w', '%{http_code}', '-X', 'POST',
        "$url/append", '-H', "authorization: Bearer $key", '-H', 'content-type: text/plain',
        '--data-binary', 'a line for the receiving system');
    exit 1;
}

# Accept whatever comes, until the call has ended and nothing more comes.
my $finished;
my $quiet_until;
my $select = $listener ? IO::Select->new($listener) : undef;
while (1) {
    if (!defined $finished && waitpid($pid, WNOHANG) == $pid) {
        $finished = time;
        $quiet_until = time + 2;
    }
    last if defined $finished && (!$select || time > $quiet_until);
    if (!$select) { sleep 0.05; next; }
    next unless $select->can_read(0.1);
    accept(my $conn, $listener) or next;
    print "accepted\n";
    $quiet_until = time + 2 if defined $finished;
    my $request = '';
    my $until = time + 5;
    my $conn_select = IO::Select->new($conn);
    while (index($request, "\r\n\r\n") < 0 && time < $until) {
        last unless $conn_select->can_read(1);
        my $n = sysread($conn, my $chunk, 65536);
        last unless $n;
        $request .= $chunk;
    }
    my ($head, $body) = split(/\r\n\r\n/, $request, 2);
    $head //= '';
    $body //= '';
    my ($length) = $head =~ /^content-length:\s*(\d+)/mi;
    while (defined $length && length($body) < $length && time < $until) {
        last unless $conn_select->can_read(0.2);
        my $n = sysread($conn, my $chunk, 65536);
        last unless $n;
        $body .= $chunk;
    }
    my @lines = split(/\r\n/, $head);
    shift @lines;    # the request line
    for my $line (@lines) {
        my ($name, $value) = split(/:/, $line, 2);
        next unless defined $value;
        $value =~ s/^\s+|\s+$//g;
        print 'header ', sha256_hex(lc $name), ' ', sha256_hex($value), "\n";
    }
    print 'body ', sha256_hex($body), ' ', length($body), "\n";
    syswrite($conn, "HTTP/1.1 503 Service Unavailable\r\ncontent-length: 0\r\nconnection: close\r\n\r\n");
    close($conn);
}
waitpid($pid, 0) unless defined $finished;
my $code = 'none';
if (open(my $f, '<', $code_file)) { $code = <$f> // 'none'; close($f); }
print "call $code\n";
print "done\n";
