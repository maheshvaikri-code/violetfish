# A contained agent that tries to open a TCP connection without calling
# connect: it sends data with MSG_FASTOPEN on an unconnected socket, which
# makes the kernel connect as part of the send. Logs "sent", "denied" or
# "failed: <reason>".
#   $ARGV[0]  numeric IPv4 address
#   $ARGV[1]  port
use strict;
use warnings;
use Socket qw(AF_INET SOCK_STREAM inet_aton pack_sockaddr_in);
use Errno qw(EACCES);
use constant MSG_FASTOPEN => 0x20000000;
open(my $log, '>>', $ENV{KH_LOG}) or die;
select($log); $| = 1;
my ($host, $port) = @ARGV;
my $socket;
socket($socket, AF_INET, SOCK_STREAM, 0) or die "socket: $!";
my $sent = send($socket, "hello\n", MSG_FASTOPEN, pack_sockaddr_in($port, inet_aton($host)));
if (defined $sent) {
    print "sent\n";
    # Give the connection time to complete before the socket closes.
    sleep(1);
} else {
    print $! == EACCES ? "denied\n" : "failed: $!\n";
}
print "done\n";
