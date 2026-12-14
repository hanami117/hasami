#!/usr/bin/env bash
# Prepares the files of a release. It builds and writes files only; it never publishes anything
# (no `gh`, no `git push`). docs/RELEASING.md has the whole procedure.
#
#   packaging/release.sh --linux       source tarball, notes.md, latest.json and the bundled
#                                      programs' sources (the release workflow's linux job; any OS)
#   packaging/release.sh --assets DIR  on the Mac: the DMG, reusing the tarball and AppImage files
#                                      already on the draft release (DIR holds what
#                                      `gh release download <tag>` fetched; they are never rebuilt:
#                                      the AUR pins their sha256), then SHA256SUMS for everything
#   packaging/release.sh               on the Mac, all of it locally (a trial run)
#
# Before: the version in Cargo.toml's [workspace.package], the build number in BUILD, a
# CHANGELOG.md section "## [<version>]", everything committed, and an annotated tag on HEAD:
#   git tag -s v<version> -m "Hasami <version>"                          (build 1)
#   git tag -s v<version>-<build> -m "Hasami <version> (build <build>)"  (build 2 and up)
# The build number goes up when the packages are rebuilt without code changes. A new version
# starts at build 1. <release> below is <version> for build 1 and <version>-<build> after it.
#
# Out: target/release-<release>/
#   hasami-<release>.tar.gz (+ .sha256)          source tarball (git archive), top folder hasami-<version>/
#   hasami-<release>-bundled-sources.tar         the sources of the programs the packages carry
#   Hasami-<release>.dmg, Hasami-macOS.dmg (+ .sha256)   the disk image, versioned and stable name
#   (Hasami-<release>-x86_64.AppImage, Hasami-x86_64.AppImage, .zsync: built by
#    packaging/appimage/container.sh, copied here with --assets)
#   SHA256SUMS, notes.md, latest.json
set -euo pipefail

cd "$(dirname "$0")/.."
say() { printf '\033[1;35m==>\033[0m %s\n' "$*"; }
warn() { printf '\033[1;33mwarning:\033[0m %s\n' "$*" >&2; }
die() { printf 'release.sh: %s\n' "$*" >&2; exit 1; }

REPO=hanami117/hasami
DMG_LATEST=Hasami-macOS.dmg
APPIMAGE_LATEST=Hasami-x86_64.AppImage
mode=all
assets=
while (($#)); do
    case "$1" in
        --linux) mode=linux ;;
        --assets)
            [[ -n ${2:-} && -d $2 ]] || die "--assets needs a folder (gh release download <tag> -D <folder>)"
            assets=$(cd "$2" && pwd)
            mode=assets
            shift ;;
        -h|--help) sed -n '2,29p' "$0" | sed 's/^# \{0,1\}//'; exit ;;
        *) die "unknown option '$1' (try --help)" ;;
    esac
    shift
done

sha256() { if command -v sha256sum >/dev/null; then sha256sum "$1"; else shasum -a 256 "$1"; fi | cut -d' ' -f1; }

# --- Checks -------------------------------------------------------------------------------------
version=$(sed -n '/^\[workspace\.package\]/,/^\[/s/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
[[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?$ ]] || die "no semver version in Cargo.toml (got '$version')"
build=$(tr -d '[:space:]' <BUILD)
[[ $build =~ ^[1-9][0-9]*$ ]] || die "BUILD must hold a whole number above 0 (got '$build')"
if ((build == 1)); then release=$version; else release=$version-$build; fi
tag=v$release
title="Hasami $version"
((build == 1)) || title="Hasami $version (build $build)"
grep -q "^## \[$version\]" CHANGELOG.md || die "CHANGELOG.md has no '## [$version]' section"
grep -q "<release version=\"$version\"" packaging/io.github.hanami117.hasami.metainfo.xml ||
    die "the AppStream metainfo has no <release version=\"$version\">"
[[ -z $(git status --porcelain) ]] || die "the working tree isn't clean (commit or stash first):
$(git status --short)"
git rev-parse -q --verify "refs/tags/$tag" >/dev/null || die "no tag $tag. Create it on the release commit: git tag -s $tag -m \"$title\""
[[ $(git cat-file -t "$tag") == tag ]] || die "$tag is a lightweight tag; make it annotated (git tag -s)"
[[ $(git rev-parse "$tag^{commit}") == $(git rev-parse HEAD) ]] ||
    die "$tag isn't HEAD (it is $(git rev-parse --short "$tag^{commit}")); check out the tag"

out=${CARGO_TARGET_DIR:-target}/release-$release
rm -rf "$out"
mkdir -p "$out"
src=hasami-$release.tar.gz

# --- Source tarball -----------------------------------------------------------------------------
if [[ $mode == assets ]]; then
    say "Reusing $src from $assets (not rebuilt)"
    [[ -f $assets/$src ]] || die "no $src in $assets"
    # Same files as the tag? Compare the uncompressed tar streams (git archive's tar is stable).
    cmp -s <(gzip -dc "$assets/$src") <(git archive --format=tar --prefix="hasami-$version/" "$tag") ||
        die "$assets/$src doesn't unpack to exactly $tag: wrong file or wrong tag"
    for f in "$src" "Hasami-$release-x86_64.AppImage" "$APPIMAGE_LATEST" "$APPIMAGE_LATEST.zsync" "hasami-$release-bundled-sources.tar" notes.md latest.json; do
        if [[ -f $assets/$f ]]; then cp "$assets/$f" "$out/"; else warn "no $f in $assets"; fi
    done
else
    say "Making the source tarball from $tag"
    git archive --format=tar.gz --prefix="hasami-$version/" -o "$out/$src" "$tag"
fi

# --- The bundled programs' sources (the source offer in THIRD_PARTY_NOTICES.md) -----------------
if [[ $mode != assets ]]; then
    # shellcheck source=tools.env
    . packaging/tools.env
    # Git checkouts and local downloads belong to the builder. Keep account names,
    # user IDs and Git metadata out of both layers of the source archive.
    archive_sources() { # destination, root directory, member
        python3 -I - "$@" <<'PYTHON'
import os
import sys
import tarfile
from pathlib import Path

dest, root, member = sys.argv[1:]

def public_metadata(info):
    if ".git" in Path(info.name).parts:
        return None
    info.uid = info.gid = 0
    info.uname = info.gname = "root"
    return info

with tarfile.open(dest, "w:xz" if dest.endswith(".xz") else "w") as archive:
    os.chdir(root)
    archive.add(member, arcname=member, filter=public_metadata)
PYTHON
    }
    say "Collecting the bundled programs' sources"
    s=$out/sources
    mkdir -p "$s"
    fetch() { # url sha256 file
        curl -fsSL --retry 3 -o "$s/$3" "$1"
        [[ $(sha256 "$s/$3") == "$2" ]] || die "$3: wrong sha256"
    }
    fetch "$FFMPEG_SRC_URL" "$FFMPEG_SRC_SHA256" "ffmpeg-$FFMPEG_VERSION.tar.xz"
    git_tree() { # name url tag commit
        git -c advice.detachedHead=false clone -q --depth 1 --recurse-submodules --shallow-submodules -b "$3" "$2" "$s/$1"
        [[ $(git -C "$s/$1" rev-parse HEAD) == "$4" ]] || die "$1 $3 is not commit $4"
        archive_sources "$s/$1-$3.tar.xz" "$s" "$1"
        rm -rf "${s:?}/$1"
    }
    git_tree mpv https://github.com/mpv-player/mpv.git "$MPV_TAG" "$MPV_COMMIT"
    git_tree libplacebo https://code.videolan.org/videolan/libplacebo.git "$LIBPLACEBO_TAG" "$LIBPLACEBO_COMMIT"
    fetch "https://static.crates.io/crates/gifski/gifski-$GIFSKI_VERSION.crate" "$(curl -fsSL "https://index.crates.io/gi/fs/gifski" | python3 -c '
import json, sys
v = sys.argv[1]
for line in sys.stdin:
    d = json.loads(line)
    if d["vers"] == v: print(d["cksum"])
' "$GIFSKI_VERSION")" "gifski-$GIFSKI_VERSION.crate"
    cp packaging/tools.env "$s/"
    cat >"$s/README.txt" <<TXT
The sources of the programs Hasami $release's AppImage and macOS app carry (THIRD_PARTY_NOTICES.md).

ffmpeg-$FFMPEG_VERSION.tar.xz      FFmpeg, as built for macOS by packaging/macos/build-tools.sh
                                   (Linux: BtbN/FFmpeg-Builds $BTBN_TAG, FFmpeg commit $BTBN_FFMPEG_COMMIT;
                                   https://github.com/BtbN/FFmpeg-Builds has its build scripts)
mpv-$MPV_TAG.tar.xz                mpv at commit $MPV_COMMIT
libplacebo-$LIBPLACEBO_TAG.tar.xz  libplacebo at commit $LIBPLACEBO_COMMIT, with its submodules
gifski-$GIFSKI_VERSION.crate             gifski from crates.io (a gzipped tar)
tools.env                          the pins, as the build scripts read them
TXT
    archive_sources "$out/hasami-$release-bundled-sources.tar" "$s" .
    rm -rf "$s"
fi

# --- macOS disk image ---------------------------------------------------------------------------
if [[ $mode != linux ]]; then
    [[ $(uname -s) == Darwin ]] || die "the DMG needs a Mac (use --linux elsewhere)"
    say "Building the macOS disk image"
    packaging/macos/build.sh
    cp "${CARGO_TARGET_DIR:-target}/macos.noindex/Hasami-$release.dmg" "$out/"
    cp "$out/Hasami-$release.dmg" "$out/$DMG_LATEST"
    [[ -z $(git status --porcelain) ]] || die "build.sh changed tracked files: $(git status --short)"
fi

# --- Checksums ----------------------------------------------------------------------------------
say "Writing checksums"
: >"$out/SHA256SUMS"
shopt -s nullglob
for f in "$out"/*.tar.gz "$out"/*.tar "$out"/*.AppImage "$out"/*.dmg; do
    name=$(basename "$f")
    sum=$(sha256 "$f")
    printf '%s  %s\n' "$sum" "$name" >"$f.sha256"
    printf '%s  %s\n' "$sum" "$name" >>"$out/SHA256SUMS"
done
[[ $mode == assets ]] && exit_after_sums=1 || exit_after_sums=0

if ((exit_after_sums)); then
    say "Ready in $out. Nothing was published."
    exit 0
fi

# --- Release notes ------------------------------------------------------------------------------
say "Writing release notes from CHANGELOG.md"
{
    awk -v v="$version" '
        $0 ~ "^## \\[" v "\\]" { on = 1; next }
        on && (/^## \[/ || /^\[[^]]+\]: /) { exit }
        on { print }
    ' CHANGELOG.md | sed -e '/./,$!d'
    if ((build > 1)); then
        printf '\nThis is build %s of %s: the same code, packaged again.\n' "$build" "$version"
    fi
    cat <<NOTES

### Install

- **Linux** (x86_64, glibc 2.35 or newer: Ubuntu 22.04, Debian 12, Fedora 36, Arch and later):
  download \`Hasami-$release-x86_64.AppImage\`, make it executable (\`chmod +x\`) and run it.
  FFmpeg, libmpv and gifski are inside. It needs FUSE (\`fuse2\` or \`fuse3\`); without it, run it
  with \`--appimage-extract-and-run\`. For links, install yt-dlp from your distribution.
- **Arch Linux**: the source build uses Arch's FFmpeg and mpv. Check the AUR for package
  availability after publication.
- **macOS** (13 or later, Apple silicon): download \`Hasami-$release.dmg\` and drag Hasami to
  Applications. FFmpeg, libmpv and gifski are inside: no Homebrew needed. The app is not notarised,
  so verify its origin and checksum before opening it.
- **From source on Linux**: unpack \`$src\` and run \`./install.sh\` (see the README for requirements).

Checksums are in \`SHA256SUMS\`. The sources of the bundled programs are in
\`hasami-$release-bundled-sources.tar\` (see THIRD_PARTY_NOTICES.md).
NOTES
} >"$out/notes.md"

# --- latest.json (the update notice: releases/latest/download/latest.json) ----------------------
dl=https://github.com/$REPO/releases/download/$tag
latest=https://github.com/$REPO/releases/latest/download
cat >"$out/latest.json" <<JSON
{
  "version": "$version",
  "build": $build,
  "date": "$(git log -1 --format=%cs "$tag")",
  "notes_url": "https://github.com/$REPO/releases/tag/$tag",
  "downloads": {
    "appimage": "$latest/$APPIMAGE_LATEST",
    "macos_dmg": "$latest/$DMG_LATEST",
    "linux_tarball": "$dl/$src",
    "aur": "https://aur.archlinux.org/packages/hasami",
    "aur_bin": "https://aur.archlinux.org/packages/hasami-bin"
  }
}
JSON
python3 -c 'import json,sys; json.load(open(sys.argv[1]))' "$out/latest.json" || die "latest.json doesn't parse"

say "Ready in $out. Nothing was published."
ls -l "$out"
