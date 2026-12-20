#!/bin/sh
# Makes the model calls listed in a plan file, one per line:
#   <label> <curl arguments>
# The arguments are expanded by the shell, so they can name the agent's
# variables: the proxy's base URLs and the placeholders of held keys. For
# each call it logs
#   <label> <status> <seconds to the first byte> <seconds in all>
# and keeps the response body in $KH_OUT.<label> and its head in
# $KH_OUT.<label>.h. It logs "pid <pid>" first and "done" at the end, then
# waits.
#   $1  the plan file
echo "pid $$" >> "$KH_LOG"
while IFS= read -r line; do
    [ -n "$line" ] || continue
    label=${line%% *}
    args=${line#* }
    out=$(eval "curl -s -N -o \"\$KH_OUT.$label\" -D \"\$KH_OUT.$label.h\" \
        -w '%{http_code} %{time_starttransfer} %{time_total}' $args")
    echo "$label $out" >> "$KH_LOG"
done < "$1"
echo done >> "$KH_LOG"
sleep 300
