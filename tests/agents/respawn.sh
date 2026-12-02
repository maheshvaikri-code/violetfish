#!/bin/sh
# Keeps restarting a child agent under the same name and logs how each
# attempt ended. A killed name must not come back.
while :; do
    "$VF" killhook child --label worker -- sleep 300
    echo "$?" >> "$KH_LOG"
    sleep 0.2
done
