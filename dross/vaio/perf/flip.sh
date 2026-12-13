# The camera check's marker (vaio/perf/camera.py), run in the VAIO's Terminal: each key flips the Terminal between
# dark (b: nothing but the cursor) and bright (w: every line full of #), each in one write, so the Terminal presents
# the flip in one frame. q ends it. BusyBox ash.
row=''
i=0
while [ $i -lt 100 ]; do row="$row#"; i=$((i+1)); done
bright=''
i=0
while [ $i -lt 40 ]; do bright="$bright$row
"; i=$((i+1)); done
stty -echo -icanon 2>/dev/null
while read -rn1 key; do
    case $key in
        w) printf '\033[H\033[2J%s' "$bright" ;;
        b) printf '\033[H\033[2J' ;;
        q) break ;;
    esac
done
stty echo icanon 2>/dev/null
printf '\033[H\033[2J'
