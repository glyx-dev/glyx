#!/usr/bin/env bash
# Make a copy of the prebuilt V8 library without ICU data, for the runners we ship.
#
# The `v8` crate's prebuilt library carries the full ICU data (10 MB: every locale, time zone and collation), and the linker puts all
# of it into the runner. Apps never need it: `glyx dev` and `glyx build` give them an `icudtl.dat` trimmed to their own locales, which
# the runtime loads before V8 starts (crates/glyx-runtime/src/icu.rs). The data is one object file in the library, so it is replaced
# by an empty ICU package here; V8 itself is not rebuilt.
#
#   slim_v8.sh <target triple> <output library>
#
# Prints nothing but progress; the caller points RUSTY_V8_ARCHIVE at the output. Needs curl, rustc for the target, and llvm-ar and
# llvm-nm, taken from rustup's `llvm-tools` component or from $LLVM_BIN.
set -euo pipefail
target="${1:?target triple}"
out="${2:?output library}"
root="$(cd "$(dirname "$0")/../.." && pwd)"

# awk reads to the end instead of exiting at the match: an early exit breaks tr's pipe, and pipefail fails the step (it did on macOS).
version="$(tr -d '\r' < "$root/Cargo.lock" | awk '/^name = "v8"$/ && !v { getline; gsub(/[^0-9.]/, ""); v = $0 } END { print v }')"
[ -n "$version" ] || { echo "::error::no v8 crate in Cargo.lock"; exit 1; }
case "$target" in
  *windows*) lib="rusty_v8_release_$target.lib"; obj=icudtl_dat.obj ;;
  *)         lib="librusty_v8_release_$target.a"; obj=icudtl_dat.o ;;
esac

if [ -z "${LLVM_BIN:-}" ]; then
  sysroot="$(rustc --print sysroot)"
  command -v cygpath > /dev/null && sysroot="$(cygpath -u "$sysroot")"
  LLVM_BIN="$sysroot/lib/rustlib/$(rustc -vV | sed -n 's/^host: //p' | tr -d '\r')/bin"
fi
[ -x "$LLVM_BIN/llvm-ar" ] || [ -x "$LLVM_BIN/llvm-ar.exe" ] || { echo "::error::no llvm-ar in $LLVM_BIN (rustup component add llvm-tools)"; exit 1; }

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
echo "V8 $version for $target"
# The same file the crate's build script downloads.
curl -fsSL --retry 5 --retry-all-errors -o "$work/v8.gz" \
  "${RUSTY_V8_MIRROR:-https://github.com/denoland/rusty_v8/releases/download}/v$version/$lib.gz"
gzip -dc "$work/v8.gz" > "$work/$lib"
cd "$work"
before="$(wc -c < "$lib" | tr -d ' ')"

# <member>: <address> <type> <symbol>. The symbol carries ICU's version (icudt77_dat), and a leading underscore on macOS.
definitions() { "$LLVM_BIN/llvm-nm" --defined-only "$1" 2> /dev/null | tr -d '\r' | grep -E ' _?icudt[0-9]+_dat$' || true; }
found="$(definitions "$lib")"
[ "$(grep -c . <<< "$found")" = 1 ] || { echo "::error::expected one ICU data symbol in $lib, found: ${found:-none}"; exit 1; }
symbol="$(grep -oE 'icudt[0-9]+_dat' <<< "$found")"
# Its name in the library: a bare file name, or a path (Windows).
member="$("$LLVM_BIN/llvm-ar" t "$lib" | tr -d '\r' | grep -E "(^|/)${obj//./\\.}\$" || true)"
[ "$(grep -c . <<< "$member")" = 1 ] || { echo "::error::expected one $obj in $lib, found: ${member:-none}"; exit 1; }

# ICU's own "no data" package (icu4c/source/stubdata): a valid header and an empty table of contents.
cat > stub.rs <<EOF
#![no_std]
#[repr(C, align(16))]
pub struct Package(pub [u8; 48]);
#[no_mangle]
#[allow(non_upper_case_globals)]
pub static $symbol: Package = Package([
    32, 0, 0xda, 0x27,                      // header size, magic
    20, 0, 0, 0, 0, 0, 2, 0,                // UDataInfo: size, reserved, little-endian, ASCII, 2-byte UChar
    b'T', b'o', b'C', b'P', 1, 0, 0, 0,     // format "ToCP", format version
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,     // data version, padding to 32 bytes
    0, 0, 0, 0, 0, 0, 0, 0,                 // number of entries, reserved
    0, 0, 0, 0, 0, 0, 0, 0,
]);
EOF
rustc --edition 2021 --crate-type lib --emit "obj=$obj" -C panic=abort -C opt-level=2 --target "$target" stub.rs

# `P`: match the whole member name, not only its last part.
"$LLVM_BIN/llvm-ar" dP "$lib" "$member"
"$LLVM_BIN/llvm-ar" qs "$lib" "$obj"

[ "$(definitions "$lib" | grep -c .)" = 1 ] || { echo "::error::the library must define $symbol exactly once after the swap"; exit 1; }
after="$(wc -c < "$lib" | tr -d ' ')"
[ $((before - after)) -gt 5000000 ] || { echo "::error::the library shrank by only $((before - after)) bytes"; exit 1; }
cd - > /dev/null
mkdir -p "$(dirname "$out")"
mv "$work/$lib" "$out"
echo "$out: $((before / 1048576)) MB -> $((after / 1048576)) MB (ICU data removed)"
