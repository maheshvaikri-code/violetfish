# A contained agent that asks for one socket of each kind and logs, for each,
# "ok", "denied" (refused by the sandbox) or "unavailable: <reason>".
# Numbers are used rather than names, because Perl does not know them all.
use strict;
use warnings;
use Errno qw(EACCES);
open(my $log, '>>', $ENV{KH_LOG}) or die;
select($log); $| = 1;
# name, family, type, protocol
my @kinds = (
    ['inet stream',          2,  1, 0],
    ['inet stream tcp',      2,  1, 6],
    ['inet dgram',           2,  2, 0],
    ['inet dgram udp',       2,  2, 17],
    ['inet6 stream',         10, 1, 0],
    ['inet6 dgram',          10, 2, 0],
    ['netlink route',        16, 3, 0],
    ['inet mptcp',           2,  1, 262],
    ['inet6 mptcp',          10, 1, 262],
    ['inet sctp stream',     2,  1, 132],
    ['inet sctp seqpacket',  2,  5, 132],
    ['inet seqpacket',       2,  5, 0],
    ['inet6 seqpacket',      10, 5, 0],
    ['inet raw',             2,  3, 0],
    ['inet icmp',            2,  2, 1],
    ['inet udplite',         2,  2, 136],
    ['unix stream',          1,  1, 0],
    ['vsock stream',         40, 1, 0],
    ['packet raw',           17, 3, 0],
    ['alg seqpacket',        38, 5, 0],
    ['bluetooth stream',     31, 1, 3],
    ['tipc seqpacket',       30, 5, 0],
    ['rds seqpacket',        21, 5, 0],
    ['xdp raw',              44, 3, 0],
);
for my $kind (@kinds) {
    my ($name, $family, $type, $protocol) = @$kind;
    my $socket;
    if (socket($socket, $family, $type, $protocol)) {
        print "$name: ok\n";
        close($socket);
    } elsif ($! == EACCES) {
        print "$name: denied\n";
    } else {
        print "$name: unavailable: $!\n";
    }
}
print "done\n";
