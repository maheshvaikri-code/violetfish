#!/bin/sh
# Starts two named child agents, each with processes of its own, and waits.
# VF is the path of the violetfish binary.
"$VF" killhook child --label alpha -- sh -c 'sleep 300 & sleep 300 & wait' &
"$VF" killhook child --label beta -- sh -c 'sleep 300 & wait' &
wait
