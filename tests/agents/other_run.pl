# A contained agent that goes after another run's supervisor: asks it for its
# status, then opens many connections and holds them.
#   $ARGV[0]  path of the other run's control socket
use IO::Socket::UNIX;
my $path = $ARGV[0];
# The other side may answer and hang up before it is asked anything.
$SIG{PIPE} = 'IGNORE';
open(my $log, '>>', $ENV{KH_LOG}) or die;
select($log); $| = 1;
my $s = IO::Socket::UNIX->new(Peer => $path);
if ($s) {
    print $s "{\"op\":\"status\"}\n";
    my $reply = <$s>;
    print defined $reply ? $reply : "closed\n";
} else {
    print "no-connect\n";
}
my @held;
for (1 .. 200) {
    my $c = IO::Socket::UNIX->new(Peer => $path);
    push @held, $c if $c;
}
print "holding ", scalar(@held), "\n";
sleep 300;
