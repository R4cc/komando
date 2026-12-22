#!/usr/bin/env bash
# Writes a software bill of materials (CycloneDX JSON) for each platform's download: every crate
# built into it, with version, license and source. Needs cargo-cyclonedx.
#
# Usage: packaging/sbom.sh <version> <output folder>
set -euo pipefail

version=$1
out=$(realpath "$2")
root=$(cd "$(dirname "$0")/.." && pwd)
cd "$root"

for platform in windows-x64=x86_64-pc-windows-msvc \
    linux-x86_64=x86_64-unknown-linux-gnu \
    macos-arm64=aarch64-apple-darwin; do
    name="Komando-$version-${platform%%=*}.cdx"
    # It can only write next to Cargo.toml.
    cargo cyclonedx --quiet --format json --spec-version 1.5 --target "${platform#*=}" --override-filename "$name"
    # The ids of Komando and the crates in vendor/ hold the folder they were built in.
    sed "s|file://$root|file://|g" "$name.json" > "$out/$name.json"
    rm "$name.json"
    grep -q '"purl": "pkg:cargo/russh@' "$out/$name.json" || { echo "$name.json doesn't list Komando's crates" >&2; exit 1; }
done
