#!/bin/sh
# user-data.sh FROM TO: each file under FROM (the image's copy of the apps' data, desktop_graph.USER_DATA) that the
# user's files at TO lack, copied whole: written beside its name, then renamed, so a reset mid-copy leaves no half
# file. Nothing already at TO is changed or removed.
cd "$1" || exit 0
find . -type f | while read -r file; do
    [ -e "$2/$file" ] && continue
    mkdir -p "$2/$(dirname "$file")" && cp "$file" "$2/$file.new" && mv "$2/$file.new" "$2/$file" &&
        echo "user-data: $file"
done
sync
