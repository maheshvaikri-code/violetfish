#!/usr/bin/perl
# Makes POSTs to /append on a route of the model proxy, and logs for each
# CLOCK_MONOTONIC just before the request is written, CLOCK_MONOTONIC once
# the answer has been read, and the answer's status:
# "<i> <sent_ns> <answered_ns> <status>". The receiving system's `received`
# event gives the same clock (D-159), so a harness that knows the bodies,
# "call <tag> <i>", has send to receipt. With $3 above 1, that many calls
# are sent at once in each round. Then logs "done" and waits. For the
# commit check's measurements.
#   $1  route name (its URL is in KILLHOOK_PROXY_<ROUTE>)
#   $2  how many calls in all
#   $3  how many at once (default 1)
#   $4  a tag for the bodies
use strict;
use warnings;
use IO::Socket::INET;
use Time::HiRes qw(clock_gettime CLOCK_MONOTONIC);

my ($route, $n, $at_once, $tag) = @ARGV;
die "usage: receipt_calls.pl <route> <n> [<at once>] [<tag>]\n" unless defined $n;
$at_once ||= 1;
$tag //= 'x';
my $url = $ENV{'KILLHOOK_PROXY_' . uc $route} or die "no URL for the route $route\n";
my ($host, $port, $base) = $url =~ m{^http://([^:/]+):(\d+)(/.*)?$}
    or die "not an http URL: $url\n";
$base //= '';
$base =~ s{/$}{};
my $key = $ENV{RECEIVER_KEY} // 'none';
open my $log, '>>', $ENV{KH_LOG} or die "cannot open the log: $!";
$log->autoflush(1);

sub ns { sprintf '%.0f', clock_gettime(CLOCK_MONOTONIC) * 1e9 }

sub call {
    my ($i) = @_;
    my $body = "call $tag $i";
    my $socket = IO::Socket::INET->new(PeerAddr => $host, PeerPort => $port, Proto => 'tcp')
        or die "cannot connect to the proxy: $!";
    my $request = "POST $base/append HTTP/1.1\r\nhost: $host:$port\r\n"
        . "authorization: Bearer $key\r\ncontent-type: text/plain\r\n"
        . 'content-length: ' . length($body) . "\r\nconnection: close\r\n\r\n$body";
    my $sent = ns();
    print {$socket} $request;
    my $first = <$socket> // '';
    { local $/; my $rest = <$socket>; }
    my $answered = ns();
    close $socket;
    my ($status) = $first =~ m{^HTTP/\S+ (\d+)};
    return "$i $sent $answered " . ($status // 0) . "\n";
}

my $i = 1;
while ($i <= $n) {
    if ($at_once == 1) {
        print {$log} call($i);
        $i++;
        next;
    }
    my @children;
    for (1 .. $at_once) {
        last if $i > $n;
        my $mine = $i++;
        my $pid = fork() // die "fork: $!";
        if ($pid == 0) {
            print {$log} call($mine);
            exit 0;
        }
        push @children, $pid;
    }
    waitpid($_, 0) for @children;
}
print {$log} "done\n";
sleep 600;
