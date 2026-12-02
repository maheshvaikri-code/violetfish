# NOT an agent. A helper that runs OUTSIDE the sandbox and does what it is
# asked over UNIX sockets, standing in for services such as the systemd user
# manager. Used to test that a contained agent cannot reach such a service.
#   $ARGV[0]  path for a stream socket: reads a file path, replies with its contents
#   $ARGV[1]  path for a datagram socket: on any datagram, creates "$ARGV[1].got"
use IO::Socket::UNIX;
use IO::Select;
my ($stream_path, $dgram_path) = @ARGV;
my $stream = IO::Socket::UNIX->new(Local => $stream_path, Listen => 16) or die "stream: $!";
my $dgram = IO::Socket::UNIX->new(Local => $dgram_path, Type => SOCK_DGRAM) or die "dgram: $!";
my $select = IO::Select->new($stream, $dgram);
while (1) {
    for my $ready ($select->can_read) {
        if ($ready == $stream) {
            my $client = $stream->accept or next;
            my $path = <$client>;
            if (defined $path) {
                chomp $path;
                if (open(my $file, '<', $path)) { print $client scalar <$file>; }
                else { print $client "butler-cannot-read\n"; }
            }
            close $client;
        } else {
            $dgram->recv(my $message, 4096);
            open(my $mark, '>', "$dgram_path.got"); close $mark;
        }
    }
}
