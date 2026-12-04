#!/usr/bin/env bash
#
# Regenerate THIRD-PARTY-LICENSES.txt: the license texts of every crate
# compiled into the app, which the deploy scripts ship in each package.
# Run it after adding, removing or updating a dependency (Cargo.lock
# changed); --check only says whether the file is out of date.
#
# Needs cargo-about: cargo install cargo-about --locked --features cli
# Its settings are tools/about.toml, the file's layout tools/about.hbs.

set -euo pipefail

PROJECT_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
OUT="$PROJECT_ROOT/THIRD-PARTY-LICENSES.txt"
CHECK=0
[ "${1:-}" = "--check" ] && CHECK=1

command -v cargo-about >/dev/null || {
    echo "cargo-about is missing: cargo install cargo-about --locked --features cli" >&2
    exit 1
}

TMP="$(mktemp)"
trap 'rm -f "$TMP"' EXIT

cargo about generate --locked \
    -c "$PROJECT_ROOT/tools/about.toml" \
    -m "$PROJECT_ROOT/crates/app/Cargo.toml" \
    "$PROJECT_ROOT/tools/about.hbs" -o "$TMP"

# egui's default fonts carry notices of their own beyond the crate's
# license expression: Hack's (MIT + Bitstream Vera) and the MIT license of
# the emoji icon font
FONTS="$(cargo metadata --format-version 1 --locked --manifest-path "$PROJECT_ROOT/Cargo.toml" |
    grep -o '"manifest_path":"[^"]*/epaint_default_fonts-[^"]*/Cargo.toml"' |
    head -1 | sed 's/^"manifest_path":"//; s/Cargo.toml"$/fonts/')"
[ -d "$FONTS" ] || { echo "egui's fonts not found" >&2; exit 1; }
for notice in Hack-Regular.txt emoji-icon-font-mit-license.txt; do
    {
        echo
        echo "--------------------------------------------------------------------------------"
        echo "Font notice: $notice (epaint_default_fonts, egui's default fonts)"
        echo
        cat "$FONTS/$notice"
    } >>"$TMP"
done

if [ "$CHECK" -eq 1 ]; then
    if cmp -s "$TMP" "$OUT"; then
        echo "THIRD-PARTY-LICENSES.txt is up to date."
    else
        echo "THIRD-PARTY-LICENSES.txt is out of date: run tools/third-party-licenses.sh" >&2
        exit 1
    fi
else
    cp "$TMP" "$OUT"
    echo "Wrote $OUT"
fi
