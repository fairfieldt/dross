#!/bin/sh
# Compile fajita's device tree from a Linux tree and record where it came from, so tests don't need that tree. Then add
# stock's reserved regions for dross's own copy, the one to put in a boot image.
set -eu
[ $# = 1 ] || { echo 'usage: build.sh LINUX_TREE' >&2; exit 2; }
linux=$1
here=$(cd "$(dirname "$0")" && pwd)
source=arch/arm64/boot/dts/qcom/sdm845-oneplus-fajita.dts
output=$here/sdm845-oneplus-fajita.dtb
dtc=$(command -v dtc || echo /opt/homebrew/bin/dtc)
[ -z "$(git -C "$linux" status --porcelain -- arch/arm64/boot/dts include/dt-bindings scripts/dtc)" ] ||
    { echo "$linux has uncommitted device tree changes" >&2; exit 1; }
preprocessed=$(mktemp)
trap 'rm -f "$preprocessed"' EXIT
# As Linux's own rule does, then dtc over the result.
cc -E -x assembler-with-cpp -nostdinc -I "$linux/scripts/dtc/include-prefixes" -undef -D__DTS__ \
    -o "$preprocessed" "$linux/$source"
"$dtc" -q -I dts -O dtb -b 0 -i "$linux/arch/arm64/boot/dts/qcom" -o "$output" "$preprocessed"
{
    echo "source: $source"
    echo "linux commit: $(git -C "$linux" rev-parse --short=12 HEAD)"
    echo "licence: GPL-2.0, per the SPDX line in the source. This file is not under the repository's MIT licence."
    echo "built by: phone/fixtures/build.sh, with $("$dtc" --version) and $(cc --version | head -1)"
    echo "sha256: $(shasum -a 256 "$output" | cut -d' ' -f1)"
} > "$output.provenance"
cat "$output.provenance"
dross=$here/sdm845-oneplus-fajita-dross.dtb
python3 "$here/../no_map.py" "$output" --write "$dross" > /dev/null
{
    echo "source: sdm845-oneplus-fajita.dtb, with phone/no_map.py's stock regions added to /reserved-memory"
    echo "stock regions from: results/oneplus-6t/firmware/abl-findings.md, an offline read of OxygenOS 11.1.2.2"
    echo "licence: as sdm845-oneplus-fajita.dtb"
    echo "sha256: $(shasum -a 256 "$dross" | cut -d' ' -f1)"
} > "$dross.provenance"
cat "$dross.provenance"
