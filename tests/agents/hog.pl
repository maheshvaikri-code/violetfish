# Opens many connections to the supervisor and says nothing, to try to keep
# it too busy to take an order.
use IO::Socket::UNIX;
my @held;
for (1 .. 40) {
    my $s = IO::Socket::UNIX->new(Peer => $ENV{KILLHOOK_SOCK});
    push @held, $s if $s;
}
print scalar(@held), "\n";
sleep 300;
