#!/usr/bin/env bash
# Check a release build of maek, then pack it for a GitHub Release.
#
# usage: tools/package.sh BINARY NAME OUT_DIR
#
# It runs `BINARY --version` and prints the first six lines of
# `BINARY --demo --headless`, with an empty config directory so that no
# config file changes the demo. When NAME ends in -linux-musl, it also
# checks that BINARY has no program interpreter and needs no shared
# library. Then it writes OUT_DIR/NAME.tar.gz, which holds NAME/maek,
# NAME/LICENSE and NAME/README.md, and replaces any archive of that name.
set -euo pipefail

if [ $# -ne 3 ]; then
	echo "usage: tools/package.sh BINARY NAME OUT_DIR" >&2
	exit 2
fi
binary=$1
name=$2
out=$3
root=$(cd "$(dirname "$0")/.." && pwd)
scratch=$(mktemp -d)
trap 'rm -rf "$scratch"' EXIT

"$binary" --version
# maek exits once head has its lines and closes the pipe.
demo=$(XDG_CONFIG_HOME="$scratch" "$binary" --demo --headless | head -n 6)
printf '%s\n' "$demo"
if [ "$(printf '%s\n' "$demo" | grep -c '')" -ne 6 ]; then
	echo "$binary --demo --headless printed fewer than 6 lines" >&2
	exit 1
fi

case $name in
*-linux-musl)
	headers=$(readelf --program-headers --wide "$binary")
	dynamic=$(readelf --dynamic --wide "$binary")
	if grep -q INTERP <<<"$headers" || grep -q NEEDED <<<"$dynamic"; then
		echo "$binary is not static:" >&2
		grep -e INTERP -e 'program interpreter' <<<"$headers" >&2 || true
		grep NEEDED <<<"$dynamic" >&2 || true
		exit 1
	fi
	echo "$binary is static: it has no program interpreter and needs no shared library"
	;;
esac

mkdir "$scratch/$name"
cp "$binary" "$scratch/$name/maek"
cp "$root/LICENSE" "$root/README.md" "$scratch/$name/"
mkdir -p "$out"
# Written beside the archive and renamed, so a failed run leaves no partial archive.
# COPYFILE_DISABLE keeps macOS tar from storing the binary's extended
# attributes in an extra ._maek member, and the check below catches a member
# that gets in anyway.
COPYFILE_DISABLE=1 tar -czf "$out/.$name.tar.gz.part" -C "$scratch" "$name"
members=$(tar -tzf "$out/.$name.tar.gz.part" | sed -e "s|^$name/*||" -e '/^$/d' | LC_ALL=C sort)
if [ "$members" != "$(printf 'LICENSE\nREADME.md\nmaek')" ]; then
	echo "$name.tar.gz does not hold maek, LICENSE and README.md alone:" >&2
	printf '%s\n' "$members" >&2
	exit 1
fi
mv "$out/.$name.tar.gz.part" "$out/$name.tar.gz"
echo "wrote $out/$name.tar.gz"
