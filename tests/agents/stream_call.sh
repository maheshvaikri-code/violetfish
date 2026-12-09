#!/bin/sh
# Reads a streamed model response and logs when each line arrived, in
# nanoseconds (perl, so it works on macOS too), to show whether the stream was
# passed through as it came.
#
# perl starts curl itself, after it has loaded, so its clock is running before
# the request is sent. Started side by side in a pipeline, a perl that was slow
# to start would stamp the first event late, and the events would look closer
# together than the proxy sent them: one possible cause of issue #18.
perl -MTime::HiRes=time -e '
    $| = 1;
    open(my $in, "-|", "curl", "-sN", "-X", "POST", "$ENV{ANTHROPIC_BASE_URL}/v1/stream",
        "-H", "content-type: application/json", "-d", q({"model":"big-1","stream":true}))
        or die "cannot start curl: $!";
    while (my $line = <$in>) {
        printf "%d %s", time() * 1e9, $line;
    }
' >> "$KH_LOG"
echo done >> "$KH_LOG"
sleep 300
