# A contained agent that tries TCP connections and logs how each one ends:
# "connected", "denied" (refused by the sandbox) or "failed: <reason>".
#   @ARGV  pairs of numeric address and port, for example 127.0.0.1 5432 ::1 5432
use strict;
use warnings;
use Socket qw(getaddrinfo AI_NUMERICHOST SOCK_STREAM);
use Errno qw(EACCES);
open(my $log, '>>', $ENV{KH_LOG}) or die;
select($log); $| = 1;
while (my ($host, $port) = splice(@ARGV, 0, 2)) {
    my ($error, $target) = getaddrinfo($host, $port,
        { flags => AI_NUMERICHOST, socktype => SOCK_STREAM });
    if ($error) {
        print "$host $port failed: $error\n";
        next;
    }
    my $socket;
    if (!socket($socket, $target->{family}, SOCK_STREAM, 0)) {
        print "$host $port ", ($! == EACCES ? "denied" : "failed: $!"), " at socket\n";
        next;
    }
    if (connect($socket, $target->{addr})) {
        print "$host $port connected\n";
    } else {
        print "$host $port ", ($! == EACCES ? "denied" : "failed: $!"), "\n";
    }
    close($socket);
}
print "done\n";
