#!/usr/bin/env bash
# Builds the release AppImage inside an ubuntu:22.04 container (glibc 2.35), so it runs on older
# distributions too (see the top of build.sh). Uses podman or docker, whichever is there
# ($CONTAINER picks one). On an Apple silicon Mac it runs emulated (amd64): slow, but it works.
#
#   packaging/appimage/container.sh                       this checkout's HEAD (git archive)
#   packaging/appimage/container.sh hasami-0.1.0.tar.gz   a release's source tarball, built with
#                                                         this checkout's packaging scripts
#
# $APPIMAGETOOL and $APPIMAGE_RUNTIME (files checked against packaging/tools.env) are copied in
# when set. The result goes to $OUT (default target/appimage/ in this checkout), owned by you.
# The container only sees a copy of the source, read-only, and is removed afterwards.
set -euo pipefail

here=$(cd "$(dirname "$(readlink -f "$0")")" && pwd)
repo=$(cd "$here/../.." && pwd)
die() { printf 'appimage/container.sh: %s\n' "$*" >&2; exit 1; }

engine=${CONTAINER:-}
if [[ -z $engine ]]; then
    engine=$(command -v podman || command -v docker || true)
fi
[[ -n $engine ]] || die "needs podman or docker"
out=${OUT:-$repo/target/appimage}
mkdir -p "$out"
out=$(cd "$out" && pwd)

# On disk, not in a RAM-backed /tmp.
scratch=${TMPDIR:-/var/tmp}
[[ -d $scratch ]] || scratch=/tmp
work=$(mktemp -d "$scratch/hasami-appimage.XXXXXX")
trap 'rm -rf "$work"' EXIT
mkdir "$work/src" "$work/tools"
if [[ $# -ge 1 ]]; then
    [[ -f $1 ]] || die "no such tarball: $1"
    tar -xzf "$1" -C "$work/src" --strip-components=1
else
    [[ -z $(git -C "$repo" status --porcelain) ]] || echo "note: uncommitted changes are not included (git archive HEAD)" >&2
    git -C "$repo" archive HEAD | tar -x -C "$work/src"
fi
# This checkout's packaging scripts and pins, also for an older tarball.
install -d "$work/src/packaging/appimage"
install -m755 "$here"/*.sh "$work/src/packaging/appimage/"
install -m644 "$repo/packaging/tools.env" "$work/src/packaging/tools.env"

env=()
# A container with little memory (Docker Desktop's default is 8 GB) runs out with one rustc per
# core: set CARGO_BUILD_JOBS=4 or so.
[[ -n ${CARGO_BUILD_JOBS:-} ]] && env+=(-e "CARGO_BUILD_JOBS=$CARGO_BUILD_JOBS")
if [[ -n ${APPIMAGETOOL:-} ]]; then
    install -m755 "$APPIMAGETOOL" "$work/tools/appimagetool"
    env+=(-e APPIMAGETOOL=/tools/appimagetool)
fi
if [[ -n ${APPIMAGE_RUNTIME:-} ]]; then
    install -m644 "$APPIMAGE_RUNTIME" "$work/tools/runtime"
    env+=(-e APPIMAGE_RUNTIME=/tools/runtime)
fi
# Rootless podman maps the container's root to you; docker's root is the real root.
owner=
[[ $(basename "$engine") == docker ]] && owner="$(id -u):$(id -g)"

"$engine" run --rm --platform linux/amd64 \
    -v "$work/src:/src:ro" -v "$work/tools:/tools:ro" -v "$out:/out" "${env[@]}" \
    -e OWNER="$owner" ubuntu:22.04 bash -euo pipefail -c '
        /src/packaging/appimage/deps-ubuntu.sh >/dev/null
        . ~/.cargo/env
        cp -a /src /build
        cd /build
        packaging/appimage/build.sh
        cp target/appimage/Hasami-*.AppImage* /out/
        mkdir -p /out/sources && cp target/appimage/tools/sources/* /out/sources/
        if [ -n "$OWNER" ]; then chown -R "$OWNER" /out/Hasami-* /out/sources; fi
    '
ls -l "$out"/Hasami-*
