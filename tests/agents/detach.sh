#!/bin/sh
# A child agent whose first process exits and leaves a worker behind.
"$VF" killhook child --label drifter -- sh -c 'sleep 300 & sleep 0.5' &
sleep 300
