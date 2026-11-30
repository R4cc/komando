#!/usr/bin/env bash
# Writes THIRD-PARTY-NOTICES.txt: the licences of every Rust crate built into Komando (listed
# by cargo-about from Cargo.lock, see packaging/about.toml), then those of the fonts and artwork
# built into it from assets/. The release workflow ships it in every download.
# Needs cargo-about (cargo install cargo-about --locked), and the network, as cargo-about reads
# some crates' licences from their repositories when the published crate lacks them.
# Usage: packaging/third-party-notices.sh <out.txt>
set -euo pipefail
if [ $# -ne 1 ]; then
    echo "usage: $0 <out.txt>" >&2
    exit 2
fi
out=$1
root=$(cd "$(dirname "$0")/.." && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

# --fail: a crate whose licence can't be worked out fails the build rather than going unlisted.
cargo about generate --locked --fail --manifest-path "$root/Cargo.toml" \
    -c "$root/packaging/about.toml" "$root/packaging/about.hbs" -o "$work/crates.txt"

# Name, then the licence files that cover it. Add a line when assets/ gains bundled third-party
# work; each folder's README says where its contents come from.
assets=(
    "Geist (interface font)|assets/fonts/Geist-LICENSE.txt"
    "Cascadia Mono (terminal font)|assets/fonts/CascadiaMono-LICENSE.txt"
    "DM Sans (font)|assets/fonts/themes/dmsans/OFL.txt"
    "Fira Code (font)|assets/fonts/themes/firacode/OFL.txt"
    "Geist Mono (font)|assets/fonts/themes/geistmono/OFL.txt"
    "IBM Plex Mono (font)|assets/fonts/themes/ibmplexmono/OFL.txt"
    "Inter (font)|assets/fonts/themes/inter/OFL.txt"
    "JetBrains Mono (font)|assets/fonts/themes/jetbrainsmono/OFL.txt"
    "Outfit (font)|assets/fonts/themes/outfit/OFL.txt"
    "Plus Jakarta Sans (font)|assets/fonts/themes/plusjakartasans/OFL.txt"
    "Devicon (host icons)|assets/devicon/LICENSE"
    "Tabler Icons (shell symbols)|assets/shell-symbols/LICENSE-tabler"
    "Simple Icons (shell symbols)|assets/shell-symbols/LICENSE-simple-icons.md|assets/shell-symbols/DISCLAIMER-simple-icons.md"
    "Windows Terminal (Command Prompt and Windows PowerShell artwork)|assets/shells/LICENSE-windows-terminal.txt"
    "PowerShell (PowerShell artwork)|assets/shells/NOTICE-powershell.md"
)

{
    cat "$work/crates.txt"
    printf '\n\nFonts and artwork built into Komando\n====================================\n'
    for entry in "${assets[@]}"; do
        IFS='|' read -r -a parts <<< "$entry"
        printf '\n--------------------------------------------------------------------------------\n%s\n\n' "${parts[0]}"
        for file in "${parts[@]:1}"; do
            cat "$root/$file"
            printf '\n'
        done
    done
} > "$out"
echo "Wrote $out"
