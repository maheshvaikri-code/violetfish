#!/bin/sh
# A child agent that registers a child of its own. The run outlives both.
"$VF" killhook child --label alpha -- sh -c '"$VF" killhook child --label inner -- sleep 300 & sleep 300 & wait' &
wait
sleep 300
