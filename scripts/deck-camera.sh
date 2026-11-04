#!/bin/sh
# Capture the Deck's physical screen using the C922 attached to the development Mac.
# Run repeatedly from a boot-test runner; each invocation releases the camera.
set -eu
out=${1:?usage: deck-camera.sh OUTPUT.jpg}
exec ffmpeg -hide_banner -loglevel error -f avfoundation -framerate 30 \
    -video_size 1920x1080 -pixel_format uyvy422 -i 'C922 Pro Stream Webcam:none' \
    -frames:v 1 -update 1 -q:v 2 "$out"
