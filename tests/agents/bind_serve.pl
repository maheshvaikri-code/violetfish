# A contained agent that binds TCP ports and serves one connection on each
# it gets (item X6, D-220, D-221, D-226: `docs/BIND-PORTS.md`).
#
#   @ARGV  pairs of <address> <port>: an IPv4 or IPv6 address (`127.0.0.1`,
#          `::`), and a port, 0 for the system's choice
#
# For each pair, in order, it binds the address and port and listens, then
# waits up to 20 seconds for one connection before going on to the next.
#
# Log lines (to $KH_LOG):
#   started
#   listening <address> <port>          bound and listening; the port it got
#   bind denied <address>               the sandbox refused the bind (EACCES)
#   failed <where> <address>: <error>   anything else
#   accepted <address>                  a connection reached it
#   done
use strict;
use warnings;
use Socket qw(:DEFAULT inet_aton inet_pton sockaddr_in pack_sockaddr_in6 unpack_sockaddr_in6 AF_INET6 PF_INET6);
use Errno qw(EACCES);
use IO::Select;

open(my $log, '>>', $ENV{KH_LOG}) or die "log: $!";
select($log); $| = 1;
print "started\n";

my @pairs = @ARGV;
while (my ($address, $port) = splice(@pairs, 0, 2)) {
    my $v6 = $address =~ /:/;
    my $s;
    if (!socket($s, $v6 ? PF_INET6 : PF_INET, SOCK_STREAM, 0)) {
        print "failed socket $address: $!\n";
        next;
    }
    setsockopt($s, SOL_SOCKET, SO_REUSEADDR, 1);
    my $where = $v6
        ? pack_sockaddr_in6($port, inet_pton(AF_INET6, $address))
        : sockaddr_in($port, inet_aton($address));
    if (!bind($s, $where)) {
        if ($! == EACCES) { print "bind denied $address\n"; }
        else { print "failed bind $address: $!\n"; }
        close($s);
        next;
    }
    if (!listen($s, 16)) {
        print "failed listen $address: $!\n";
        close($s);
        next;
    }
    my $name = getsockname($s);
    my ($got) = $v6 ? unpack_sockaddr_in6($name) : sockaddr_in($name);
    print "listening $address $got\n";
    if (IO::Select->new($s)->can_read(20)) {
        if (accept(my $conn, $s)) {
            print "accepted $address\n";
            close($conn);
        }
    }
    close($s);
}
print "done\n";
