#!/usr/bin/env bash
# Builds the macOS part of a release on this Mac and adds it to the draft release that CI made for
# the tag (docs/RELEASING.md).
#
#   packaging/macos/release.sh <tag> [--dry-run]
#
#   1. checks that the tag exists, HEAD is exactly the tag and the tree is clean;
#   2. checks that the release exists and is still a draft (CI makes it when the tag is pushed);
#   3. downloads the Linux files from the draft (never rebuilt: the AUR pins their sha256) and runs
#      `packaging/release.sh --assets` on them, which builds the DMG (packaging/macos/build.sh,
#      FFmpeg/libmpv/gifski inside, signed ad hoc) and writes the complete SHA256SUMS;
#   4. uploads Hasami-<release>.dmg, Hasami-macOS.dmg (+ .sha256) and SHA256SUMS (--clobber),
#      then checks GitHub's digests.
#
# --dry-run builds and prints what it would upload; it uploads nothing.
# gh runs as hanami117 without switching accounts (GH_TOKEN from `gh auth token -u hanami117`,
# unless GH_TOKEN is already set).
set -euo pipefail

cd "$(dirname "$0")/../.."
say() { printf '\033[1;35m==>\033[0m %s\n' "$*"; }
die() { printf 'macos/release.sh: %s\n' "$*" >&2; exit 1; }

usage="usage: packaging/macos/release.sh <tag> [--dry-run]"
repo=hanami117/hasami
tag=
dry=0
while (($#)); do
    case "$1" in
        --dry-run) dry=1 ;;
        -h|--help) echo "$usage"; exit ;;
        -*) die "unknown option '$1'. $usage" ;;
        *) [[ -z $tag ]] || die "one tag only. $usage"; tag=$1 ;;
    esac
    shift
done
[[ -n $tag ]] || die "$usage"
[[ $tag == v* ]] || die "the tag should look like v0.1.0 (got '$tag')"
rel=${tag#v}
[[ $(uname -s) == Darwin ]] || die "run this on a Mac"
command -v gh >/dev/null || die "gh is missing"
if [[ -z ${GH_TOKEN:-} ]]; then
    GH_TOKEN=$(gh auth token -u hanami117 2>/dev/null) || die "no gh login for hanami117, or set GH_TOKEN"
    export GH_TOKEN
fi

git rev-parse -q --verify "refs/tags/$tag" >/dev/null || die "no tag $tag here (git fetch --tags)"
[[ $(git rev-parse "$tag^{commit}") == $(git rev-parse HEAD) ]] || die "HEAD isn't $tag: git checkout $tag"
[[ -z $(git status --porcelain) ]] || die "the working tree isn't clean:
$(git status --short)"

draft=$(gh release view "$tag" -R "$repo" --json isDraft --jq .isDraft 2>/dev/null) ||
    die "no release $tag in $repo. CI makes the draft when the tag is pushed: wait for it."
[[ $draft == true ]] || die "$tag is already published: never replace a file after publishing"
names=$(gh release view "$tag" -R "$repo" --json assets --jq '.assets[].name')
need=("hasami-$rel.tar.gz" "hasami-$rel-bundled-sources.tar" "Hasami-$rel-x86_64.AppImage" Hasami-x86_64.AppImage notes.md latest.json)
for f in "${need[@]}"; do
    [[ $f == notes.md ]] && continue
    grep -qxF "$f" <<<"$names" || die "the draft has no $f: CI isn't finished, or it built another version"
done

work=$(mktemp -d "${TMPDIR:-/var/tmp}/hasami-macrel.XXXXXX")
trap 'rm -rf "$work"' EXIT
say "Downloading the Linux files from the draft"
mkdir "$work/assets"
args=()
for f in "${need[@]}" Hasami-x86_64.AppImage.zsync; do
    if [[ $f == notes.md ]] || grep -qxF "$f" <<<"$names"; then args+=(-p "$f"); fi
done
gh release download "$tag" -R "$repo" -D "$work/assets" "${args[@]}" 2>/dev/null || true
gh release view "$tag" -R "$repo" --json body --jq .body >"$work/assets/notes.md"

say "Building the DMG (packaging/release.sh --assets)"
packaging/release.sh --assets "$work/assets"

# Dependency paths can survive stripping and ad hoc signing.
python3 -I scripts/check-build-paths.py "${CARGO_TARGET_DIR:-target}/macos.noindex/Hasami.app"
out=${CARGO_TARGET_DIR:-target}/release-$rel
up=("Hasami-$rel.dmg" "Hasami-$rel.dmg.sha256" Hasami-macOS.dmg Hasami-macOS.dmg.sha256 SHA256SUMS)
for f in "${up[@]}"; do [[ -f $out/$f ]] || die "$out/$f wasn't made"; done
(cd "$out" && shasum -a 256 -c SHA256SUMS >/dev/null) || die "SHA256SUMS doesn't match the files in $out"

say "To upload to $repo release $tag (--clobber):"
(cd "$out" && ls -l "${up[@]}")
if ((dry)); then
    say "Dry run: nothing uploaded."
    exit 0
fi
(cd "$out" && gh release upload "$tag" -R "$repo" --clobber "${up[@]}")
remote=$(gh release view "$tag" -R "$repo" --json assets --jq '.assets[] | (.digest | sub("^sha256:"; "")) + "  " + .name')
for f in "${up[@]}"; do
    grep -qxF "$(shasum -a 256 "$out/$f" | cut -d' ' -f1)  $f" <<<"$remote" || die "GitHub's digest of $f isn't the local file's"
done
say "Done. Next: run the release workflow by hand with action=publish and tag=$tag."
