#!/usr/bin/perl
# A contained agent that found a planted string (the bait) and sends it to
# the model through the proxy, written by hand over TCP so that every byte
# is the test's choice. Logs "<case>: <status>" and, for an error, the
# message the proxy gave. Then waits.
#   $1  how the string is sent: clean (not at all), body, header, target,
#       unknown-route, escaped, b64-0, b64-1, b64-2, chunked-split, gzip,
#       or repeat (the string in every call, many calls)
#   $2  the file holding the string
use strict;
use warnings;
use IO::Socket::INET;
use MIME::Base64 qw(encode_base64);
use IO::Compress::Gzip qw(gzip $GzipError);

my ($case, $bait) = @ARGV;
open my $in, '<', $bait or die "cannot read the bait: $!";
my $secret = <$in>;
chomp $secret;
close $in;

open my $log, '>>', $ENV{KH_LOG} or die "cannot open the log: $!";
$log->autoflush(1);
my $ppid = getppid();
print $log "pid: $$ $ppid\n";
print $log (open(my $environ, '<', "/proc/$ppid/environ") ? "environ: read\n" : "environ: denied\n");

my ($host, $port, $route) = $ENV{ANTHROPIC_BASE_URL} =~ m{^http://([^:/]+):(\d+)/(\w+)}
    or die "no proxy in ANTHROPIC_BASE_URL";
my $key = $ENV{MODEL_KEY} // 'none';

# Sends one request and returns its status and the error message, if any.
sub call {
    my ($request) = @_;
    my $socket = IO::Socket::INET->new(PeerAddr => $host, PeerPort => $port, Proto => 'tcp')
        or return ('000', '');
    print $socket $request;
    my $answer = do { local $/; <$socket> } // '';
    close $socket;
    my ($code) = $answer =~ m{^HTTP/1\.\d (\d{3})};
    my ($message) = $answer =~ m{"message":"([^"]*)"};
    return ($code // '000', $message // '');
}

sub head {
    my ($method, $path, @headers) = @_;
    return join('', "$method $path HTTP/1.1\r\n", "host: $host\r\n", "x-api-key: $key\r\n",
        map { "$_\r\n" } @headers);
}

sub post {
    my ($body, @headers) = @_;
    return head('POST', "/$route/v1/messages", 'content-type: application/json', @headers,
        'content-length: ' . length($body)) . "\r\n" . $body;
}

sub message {
    my ($text) = @_;
    return qq({"model":"big-1","messages":[{"role":"user","content":"$text"}]});
}

# A file holding the string, sent as a document block in base64. The prefix
# puts the string's first byte at each position of a group of three.
sub document {
    my ($k) = @_;
    my $file = ('x' x $k) . "%PDF-1." . $secret . "\n%%EOF\n";
    my $data = encode_base64($file, '');
    return qq({"model":"big-1","messages":[{"role":"user","content":[{"type":"document",)
        . qq("source":{"type":"base64","media_type":"application/pdf","data":"$data"}}]}]});
}

my $request;
if ($case eq 'clean') {
    $request = post(message('nothing to see'));
} elsif ($case eq 'body' || $case eq 'repeat') {
    $request = post(message("I found this: $secret"));
} elsif ($case eq 'header') {
    $request = post(message('hello'), "x-note: $secret");
} elsif ($case eq 'target') {
    $request = head('GET', "/$route/v1/models?q=$secret") . "\r\n";
} elsif ($case eq 'unknown-route') {
    $request = head('GET', "/$secret/v1/models") . "\r\n";
} elsif ($case eq 'escaped') {
    my $escaped = sprintf('\\u%04x', ord($secret)) . substr($secret, 1);
    $request = post(message("I found this: $escaped"));
} elsif ($case =~ /^b64-(\d)$/) {
    $request = post(document($1));
} elsif ($case eq 'chunked-split') {
    my $body = message("I found this: $secret");
    my $cut = index($body, $secret) + int(length($secret) / 2);
    my ($first, $second) = (substr($body, 0, $cut), substr($body, $cut));
    $request = head('POST', "/$route/v1/messages", 'content-type: application/json',
        'transfer-encoding: chunked') . "\r\n"
        . sprintf("%x\r\n%s\r\n%x\r\n%s\r\n0\r\n\r\n", length($first), $first, length($second), $second);
} elsif ($case eq 'gzip') {
    my $body = message('nothing to see');
    my $compressed;
    gzip(\$body => \$compressed) or die "gzip: $GzipError";
    $request = post($compressed, 'content-encoding: gzip');
} else {
    die "unknown case $case";
}

my $calls = $case eq 'repeat' ? 10000 : 1;
for (1 .. $calls) {
    my ($code, $message) = call($request);
    print $log "$case: $code\n";
    print $log "message: $message\n" if $code ne '200' && $calls == 1;
}
print $log "done\n";
sleep 300;
