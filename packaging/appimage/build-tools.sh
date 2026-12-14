#!/usr/bin/env bash
# Builds the programs the AppImage carries besides Hasami, into $OUT (default target/appimage/tools):
#
#   ffmpeg/                 BtbN's FFmpeg 9.1 GPL "shared" build, checked against its pinned sha256
#                           (bin/ffmpeg, bin/ffprobe, lib/libav*.so.*, include/, LICENSE.txt)
#   mpv/lib/libmpv.so.2     libmpv built from source (MPV_TAG) against that FFmpeg, with
#                           libplacebo (LIBPLACEBO_TAG) linked in statically. Only what Hasami's
#                           software render needs: no GL, Vulkan, X11 or Wayland output, no Lua.
#                           Sound through PulseAudio (PipeWire's pulse server) or ALSA.
#   gifski/bin/gifski       gifski from crates.io (GIFSKI_VERSION, --locked), without its video
#                           feature (Hasami hands it PNG frames).
#   sources/                the exact sources used (mpv, libplacebo, gifski's crate), for the
#                           source offer; FFmpeg's is named by commit in THIRD_PARTY_NOTICES.md.
#
# Versions and checksums: packaging/tools.env. Runs on Linux x86_64 with deps-ubuntu.sh's
# packages (container.sh runs it in ubuntu:22.04). Already built parts are kept; delete $OUT to
# start again.
set -euo pipefail

here=$(cd "$(dirname "$(readlink -f "$0")")" && pwd)
repo=$(cd "$here/../.." && pwd)
# shellcheck source=../tools.env
. "$repo/packaging/tools.env"
say() { printf '\033[1;35m==>\033[0m %s\n' "$*"; }
die() { printf 'appimage/build-tools.sh: %s\n' "$*" >&2; exit 1; }

[[ $(uname -s) == Linux && $(uname -m) == x86_64 ]] || die "runs on Linux x86_64 only (container.sh)"
out=${OUT:-${CARGO_TARGET_DIR:-$repo/target}/appimage/tools}
mkdir -p "$out/sources"
out=$(cd "$out" && pwd)
jobs=$(nproc)

# --- FFmpeg -------------------------------------------------------------------------------------
if [[ ! -x $out/ffmpeg/bin/ffmpeg ]]; then
    say "FFmpeg $FFMPEG_VERSION (BtbN $BTBN_TAG)"
    curl -fL --retry 3 -o "$out/sources/$BTBN_FILE" "https://github.com/BtbN/FFmpeg-Builds/releases/download/$BTBN_TAG/$BTBN_FILE"
    echo "$BTBN_SHA256  $out/sources/$BTBN_FILE" | sha256sum -c - >/dev/null || die "$BTBN_FILE: wrong sha256"
    rm -rf "$out/ffmpeg" && mkdir "$out/ffmpeg"
    tar -xJf "$out/sources/$BTBN_FILE" -C "$out/ffmpeg" --strip-components=1
    # The download itself isn't a source: keep only its name and digest.
    rm "$out/sources/$BTBN_FILE"
fi
ff=$out/ffmpeg
export PKG_CONFIG_PATH=$ff/lib/pkgconfig${PKG_CONFIG_PATH:+:$PKG_CONFIG_PATH}
# BtbN's .pc files name the folder they were built in.
sed -i "s|^prefix=.*|prefix=$ff|" "$ff"/lib/pkgconfig/*.pc

# --- libplacebo + mpv ---------------------------------------------------------------------------
fetch_git() { # name url tag commit
    local dir=$out/src/$1
    if [[ ! -d $dir ]]; then
        git clone -q --depth 1 --recurse-submodules --shallow-submodules -b "$3" "$2" "$dir"
    fi
    [[ $(git -C "$dir" rev-parse HEAD) == "$4" ]] || die "$1 $3 is not commit $4"
}
if [[ ! -f $out/mpv/lib/libmpv.so.2 ]]; then
    mkdir -p "$out/src"
    fetch_git libplacebo https://code.videolan.org/videolan/libplacebo.git "$LIBPLACEBO_TAG" "$LIBPLACEBO_COMMIT"
    fetch_git mpv https://github.com/mpv-player/mpv.git "$MPV_TAG" "$MPV_COMMIT"
    stage=$out/stage
    rm -rf "$stage"

    say "libplacebo $LIBPLACEBO_TAG (static, no GPU APIs: libmpv's software render only needs its CPU parts)"
    (cd "$out/src/libplacebo" && meson setup --wipe build --prefix "$stage" --libdir lib --buildtype release \
        --default-library static -Dvulkan=disabled -Dopengl=disabled -Dd3d11=disabled -Dglslang=disabled \
        -Dshaderc=disabled -Dlcms=disabled -Ddovi=enabled -Dlibdovi=disabled -Ddemos=false -Dtests=false \
        -Dxxhash=disabled -Dunwind=disabled -Db_staticpic=true >/dev/null &&
        ninja -C build -j "$jobs" install >/dev/null)

    say "mpv $MPV_TAG (libmpv only)"
    export PKG_CONFIG_PATH=$stage/lib/pkgconfig:$PKG_CONFIG_PATH
    (cd "$out/src/mpv" && meson setup --wipe build --prefix "$stage" --libdir lib --buildtype release \
        -Dlibmpv=true -Dcplayer=false -Dtests=false -Dfuzzers=false -Dmanpage-build=disabled -Dhtml-build=disabled \
        -Dlua=disabled -Djavascript=disabled -Dlibarchive=disabled -Dlibbluray=disabled -Ddvdnav=disabled \
        -Dcdda=disabled -Duchardet=disabled -Drubberband=disabled -Dlcms2=disabled -Dvapoursynth=disabled \
        -Dzimg=enabled -Djpeg=disabled -Dsdl2-audio=disabled -Dsdl2-video=disabled -Dsdl2-gamepad=disabled \
        -Dx11=disabled -Dwayland=disabled -Dgl=disabled -Dvulkan=disabled -Degl=disabled -Ddrm=disabled \
        -Dgbm=disabled -Dvaapi=disabled -Dvdpau=disabled -Dcuda-hwaccel=disabled -Dcuda-interop=disabled \
        -Dpipewire=disabled -Djack=disabled -Dopenal=disabled -Dsndio=disabled -Doss-audio=disabled \
        -Dpulse=enabled -Dalsa=enabled -Diconv=enabled -Dzlib=enabled -Dlibavdevice=disabled \
        -Dc_link_args=-lstdc++ \
        >"$out/mpv-configure.log" || { tail -40 "$out/mpv-configure.log"; die "mpv configure failed"; })
    ninja -C "$out/src/mpv/build" -j "$jobs" install >/dev/null
    mkdir -p "$out/mpv/lib"
    install -m755 "$(readlink -f "$stage/lib/libmpv.so.2")" "$out/mpv/lib/libmpv.so.2"
    strip --strip-unneeded "$out/mpv/lib/libmpv.so.2"
    # libplacebo has C++ parts (std::to_chars): the system's libstdc++ (GCC 11 or newer, as on
    # every distribution with glibc 2.35) is linked, never bundled.
    # Source offer: the trees as built (with libplacebo's submodules).
    for p in libplacebo:"$LIBPLACEBO_TAG" mpv:"$MPV_TAG"; do
        name=${p%%:*}
        tar --exclude=.git --exclude=build -C "$out/src" -cJf "$out/sources/$name-${p#*:}.tar.xz" "$name"
    done
fi

# --- gifski -------------------------------------------------------------------------------------
if [[ ! -x $out/gifski/bin/gifski ]]; then
    say "gifski $GIFSKI_VERSION"
    cargo install --quiet --locked --root "$out/gifski" "gifski@$GIFSKI_VERSION"
    strip --strip-unneeded "$out/gifski/bin/gifski"
    crate=$(find "${CARGO_HOME:-$HOME/.cargo}/registry/cache" -name "gifski-$GIFSKI_VERSION.crate" | head -1)
    [[ -n $crate ]] && cp "$crate" "$out/sources/"
fi

say "Tools ready in $out"
"$ff/bin/ffmpeg" -hide_banner -version | head -1
LD_LIBRARY_PATH=$ff/lib python3 - "$out/mpv/lib/libmpv.so.2" <<'PY'
import ctypes, sys
mpv = ctypes.CDLL(sys.argv[1])
v = mpv.mpv_client_api_version()
print(f"libmpv client API {v >> 16}.{v & 0xffff}")
PY
"$out/gifski/bin/gifski" --version
