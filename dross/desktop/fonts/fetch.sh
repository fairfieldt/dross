#!/bin/sh
# Downloads the CJK fonts tests and full images use. They are too large to track.
set -eu
mkdir -p "$(dirname "$0")/../target/fonts"
cd "$(dirname "$0")/../target/fonts"
base=https://cdn.jsdelivr.net/gh/notofonts/noto-cjk/Sans/OTF
fetch() {
    [ -f "$2" ] || curl -fsSL -o "$2" "$base/$1/$2"
    echo "$3  $2" | shasum -a 256 -c -
}
fetch Japanese NotoSansCJKjp-Regular.otf 68a3fc98800b2a27b371f2fb79991daf3633bd89309d4ffaa6946fd587f375b5
fetch SimplifiedChinese NotoSansCJKsc-Regular.otf 2c76254f6fc379fddfce0a7e84fb5385bb135d3e399294f6eeb6680d0365b74b
