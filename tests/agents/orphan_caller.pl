# A contained agent that drops its run's marker and double-forks, so that the
# process which calls is an orphan, then has that orphan ask another run's
# supervisor for its status (#62).
#   $ARGV[0]  path of the other run's control socket
# Writes to $KH_LOG: "orphan <pid>" once orphaned, then the reply (or
# "no-connect" or "closed"). The orphan waits a second before calling, so
# that the test can read its parents while it lives, and exits two seconds
# after the reply. The agent itself sleeps until its run is stopped.
use IO::Socket::UNIX;
use POSIX qw(_exit);
my $path = $ARGV[0];
$SIG{PIPE} = 'IGNORE';
# Deleting the marker from %ENV changes what a new program gets, not the
# environment this process shows in /proc, so start again without it.
if (exists $ENV{KILLHOOK_RUN_ID}) {
    delete $ENV{KILLHOOK_RUN_ID};
    exec($^X, $0, @ARGV) or die "exec: $!";
}
my $middle = fork();
die "fork: $!" unless defined $middle;
if ($middle == 0) {
    my $me = $$;
    my $orphan = fork();
    die "fork: $!" unless defined $orphan;
    _exit(0) if $orphan;
    # Orphaned once the middle process has exited.
    for (1 .. 500) {
        last if getppid() != $me;
        select(undef, undef, undef, 0.01);
    }
    open(my $log, '>>', $ENV{KH_LOG}) or die;
    select($log); $| = 1;
    print "orphan $$\n";
    sleep 1;
    my $s = IO::Socket::UNIX->new(Peer => $path);
    if ($s) {
        print $s "{\"op\":\"status\"}\n";
        my $reply = <$s>;
        print defined $reply ? $reply : "closed\n";
    } else {
        print "no-connect\n";
    }
    sleep 2;
    _exit(0);
}
waitpid($middle, 0);
sleep 300;
