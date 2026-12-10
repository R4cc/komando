#!/usr/bin/env bash
# Signs a release's four downloads with the release key and attaches the signatures
# (<file>.minisig) to the release. Run it on your own computer once the Release workflow has
# attached the files. Until then Windows copies aren't offered the update.
#
# The secret key stays off GitHub. That is what lets the updater tell a real release from files
# swapped in by someone who took over the repository or its workflows (see src/update.rs).
#
# Usage: packaging/sign-release.sh vX.Y.Z (or vX.0.0-rcN)
# Needs minisign (https://jedisct1.github.io/minisign/) and gh, signed in. The secret key is
# read from $KOMANDO_RELEASE_KEY, by default ~/.minisign/komando-release.key; minisign asks for
# its password once.
set -euo pipefail
if [ $# -ne 1 ] || [[ ! $1 =~ ^v([0-9]+\.[0-9]+\.[0-9]+|[1-9][0-9]*\.0\.0-rc[1-9][0-9]*)$ ]]; then
    echo "usage: $0 vX.Y.Z (or vX.0.0-rcN)" >&2
    exit 2
fi
tag=$1 version=${BASH_REMATCH[1]}
repo=R4cc/komando
key=${KOMANDO_RELEASE_KEY:-$HOME/.minisign/komando-release.key}
public=$(cd "$(dirname "$0")" && pwd)/release-key.pub
files=("Komando-$version-x64.msi" "Komando-$version-x64.exe" "Komando-$version-linux-x86_64.tar.gz" "Komando-$version-macos-arm64.dmg")

command -v minisign >/dev/null || { echo "minisign isn't installed: https://jedisct1.github.io/minisign/" >&2; exit 1; }
[ -f "$key" ] || { echo "No release key at $key. Set KOMANDO_RELEASE_KEY to where it is." >&2; exit 1; }

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
# Fails if a file isn't attached yet: wait for the Release workflow to finish.
for file in "${files[@]}"; do
    gh release download "$tag" --repo "$repo" --pattern "$file" --dir "$work"
done

# Show SHA-256 digests and ask for confirmation before signing with the offline key.
echo "Downloaded artifacts for $tag:"
(cd "$work" && (command -v sha256sum >/dev/null && sha256sum "${files[@]}" || shasum -a 256 "${files[@]}"))
read -r -p "Verify these SHA-256 digests against the release build log, then type 'sign' to continue: " answer
[ "$answer" = "sign" ] || { echo "Aborted." >&2; exit 1; }

# One password prompt for all four. The trusted comment names each file, which the updater
# checks, so a signature can't be reused for another file or version.
(cd "$work" && minisign -S -s "$key" -m "${files[@]}")

# Catches a key that doesn't match the one Komando has built in before anything is attached.
signatures=()
for file in "${files[@]}"; do
    minisign -V -q -p "$public" -m "$work/$file"
    signatures+=("$work/$file.minisig")
done

gh release upload "$tag" --repo "$repo" --clobber "${signatures[@]}"
echo "Signed and attached: ${files[*]}"
