#!/usr/bin/env bash
# Builds the programs Hasami.app carries besides Hasami, for this Mac's architecture, into $OUT
# (default target/macos.noindex/tools):
#
#   ffmpeg/        FFmpeg 9.1 from its release tarball (checked against packaging/tools.env), GPL
#                  build with libass (burned-in text subtitles), x264, x265, libvpx, SVT-AV1, dav1d,
#                  Opus, LAME and VideoToolbox; shared libraries (they serve libmpv too). Nothing
#                  is autodetected: only what is named here, plus macOS's own zlib, bzip2, iconv
#                  and Secure Transport (https for yt-dlp's HLS downloads)
#   mpv/lib/       libmpv built from source (MPV_TAG) against that FFmpeg, libplacebo (static)
#                  inside, Core Audio for sound; no Cocoa, GL or Vulkan (Hasami draws the frames)
#   gifski/bin/    gifski from crates.io (GIFSKI_VERSION, --locked), without its video feature
#   sources/       the FFmpeg, mpv and libplacebo sources used, and gifski's crate (source offer)
#
# Build-time needs: Xcode's command line tools, Rust, and Homebrew's codec libraries
# (`brew install x264 x265 libvpx svt-av1 aom dav1d opus lame libass zimg`). meson, ninja and pkgconf come
# from PyPI into a private virtualenv in $OUT (nothing is installed system-wide). The libraries
# from Homebrew are copied into the app and relinked by packaging/macos/build.sh: the finished app
# needs no Homebrew.
#
# Already built parts are kept; delete $OUT to start again.
set -euo pipefail

cd "$(dirname "$0")/../.."
# shellcheck source=../tools.env
. packaging/tools.env
say() { printf '\033[1;35m==>\033[0m %s\n' "$*"; }
die() { printf 'macos/build-tools.sh: %s\n' "$*" >&2; exit 1; }

[[ $(uname -s) == Darwin ]] || die "run this on a Mac"
brew=${HOMEBREW_PREFIX:-$(brew --prefix 2>/dev/null || echo /opt/homebrew)}
for f in x264 x265 vpx SvtAv1Enc aom dav1d opus mp3lame ass zimg; do
    ls "$brew"/lib/lib"$f".*dylib >/dev/null 2>&1 || die "Homebrew's lib$f is missing (brew install x264 x265 libvpx svt-av1 aom dav1d opus lame libass zimg)"
done
out=${OUT:-${CARGO_TARGET_DIR:-target}/macos.noindex/tools}
mkdir -p "$out/sources"
out=$(cd "$out" && pwd)
jobs=$(sysctl -n hw.ncpu)
# Same oldest macOS as the app (Info.plist LSMinimumSystemVersion).
export MACOSX_DEPLOYMENT_TARGET=13.0

# --- Build tools (private) ----------------------------------------------------------------------
venv=$out/venv
if [[ ! -x $venv/bin/meson ]]; then
    say "meson, ninja and pkgconf into $venv"
    python3 -m venv "$venv"
    "$venv/bin/pip" install --quiet 'meson==1.6.1' 'ninja==1.13.0' 'pkgconf==2.4.3.post2'
fi
export PATH=$venv/bin:$PATH
command -v pkg-config >/dev/null || ln -sf "$venv/bin/pkgconf" "$venv/bin/pkg-config"
# The libraries macOS itself has (Homebrew's .pc files ask for them).
sdk=$(xcrun --show-sdk-path)
mkdir -p "$out/pc"
for p in zlib:z:1.2.12 bzip2:bz2:1.0.8 expat:expat:2.5.0; do
    IFS=: read -r name lib ver <<<"$p"
    printf 'Name: %s\nDescription: macOS %s\nVersion: %s\nLibs: -L%s/usr/lib -l%s\nCflags: -I%s/usr/include\n' \
        "$name" "$name" "$ver" "$sdk" "$lib" "$sdk" >"$out/pc/$name.pc"
done
export PKG_CONFIG_PATH=$brew/lib/pkgconfig:$out/pc

# --- FFmpeg -------------------------------------------------------------------------------------
ff=$out/ffmpeg
if [[ ! -x $ff/bin/ffmpeg ]]; then
    tarball=$out/sources/ffmpeg-$FFMPEG_VERSION.tar.xz
    [[ -f $tarball ]] || curl -fL --retry 3 -o "$tarball" "$FFMPEG_SRC_URL"
    echo "$FFMPEG_SRC_SHA256  $tarball" | shasum -a 256 -c - >/dev/null || die "$tarball: wrong sha256"
    rm -rf "$out/src/ffmpeg" && mkdir -p "$out/src/ffmpeg"
    tar -xJf "$tarball" -C "$out/src/ffmpeg" --strip-components=1
    say "FFmpeg $FFMPEG_VERSION (configure, then make -j$jobs)"
    (cd "$out/src/ffmpeg" && ./configure --prefix="$ff" --enable-gpl --enable-version3 --enable-shared --disable-static \
        --disable-doc --disable-ffplay --disable-debug --enable-pthreads \
        --enable-libx264 --enable-libx265 --enable-libvpx --enable-libsvtav1 --enable-libdav1d \
        --enable-libaom --enable-libopus --enable-libmp3lame --enable-libass --enable-libfreetype --enable-libharfbuzz \
        --enable-libfribidi --disable-autodetect --enable-videotoolbox --enable-audiotoolbox \
        --enable-securetransport --enable-zlib --enable-bzlib --enable-iconv \
        --extra-cflags="-I$brew/include" --extra-ldflags="-L$brew/lib" --extra-libs=-liconv \
        --install-name-dir=@rpath >"$out/ffmpeg-configure.log" 2>&1 || { tail -30 "$out/ffmpeg-configure.log"; die "FFmpeg configure failed"; })
    make -C "$out/src/ffmpeg" -j"$jobs" >"$out/ffmpeg-make.log" 2>&1 || { tail -30 "$out/ffmpeg-make.log"; die "FFmpeg make failed"; }
    make -C "$out/src/ffmpeg" install >/dev/null
    cp "$out/src/ffmpeg/COPYING.GPLv3" "$ff/LICENSE.txt"
fi
export PKG_CONFIG_PATH=$ff/lib/pkgconfig:$PKG_CONFIG_PATH

# --- libplacebo + mpv ---------------------------------------------------------------------------
fetch_git() { # name url tag commit
    local dir=$out/src/$1
    if [[ ! -d $dir ]]; then
        git -c advice.detachedHead=false clone -q --depth 1 --recurse-submodules --shallow-submodules -b "$3" "$2" "$dir"
    fi
    [[ $(git -C "$dir" rev-parse HEAD) == "$4" ]] || die "$1 $3 is not commit $4"
}
if [[ ! -f $out/mpv/lib/libmpv.2.dylib ]]; then
    fetch_git libplacebo https://code.videolan.org/videolan/libplacebo.git "$LIBPLACEBO_TAG" "$LIBPLACEBO_COMMIT"
    fetch_git mpv https://github.com/mpv-player/mpv.git "$MPV_TAG" "$MPV_COMMIT"
    stage=$out/stage
    rm -rf "$stage"
    say "libplacebo $LIBPLACEBO_TAG (static, CPU parts only)"
    (cd "$out/src/libplacebo" && meson setup --wipe build --prefix "$stage" --libdir lib --buildtype release \
        --default-library static -Dvulkan=disabled -Dopengl=disabled -Dd3d11=disabled -Dglslang=disabled \
        -Dshaderc=disabled -Dlcms=disabled -Dlibdovi=disabled -Ddemos=false -Dtests=false \
        -Dxxhash=disabled -Dunwind=disabled >"$out/libplacebo-configure.log" 2>&1 || { tail -30 "$out/libplacebo-configure.log"; die "libplacebo configure failed"; }
        ninja -C build -j "$jobs" install >/dev/null)
    say "mpv $MPV_TAG (libmpv only)"
    export PKG_CONFIG_PATH=$stage/lib/pkgconfig:$PKG_CONFIG_PATH
    (cd "$out/src/mpv" && meson setup --wipe build --prefix "$stage" --libdir lib --buildtype release \
        -Dlibmpv=true -Dcplayer=false -Dtests=false -Dfuzzers=false -Dmanpage-build=disabled -Dhtml-build=disabled \
        -Dlua=disabled -Djavascript=disabled -Dlibarchive=disabled -Dlibbluray=disabled -Ddvdnav=disabled \
        -Dcdda=disabled -Duchardet=disabled -Drubberband=disabled -Dlcms2=disabled -Dvapoursynth=disabled \
        -Dzimg=enabled -Djpeg=disabled -Dsdl2-audio=disabled -Dsdl2-video=disabled -Dsdl2-gamepad=disabled \
        -Dgl=disabled -Dvulkan=disabled -Dcocoa=disabled -Dswift-build=disabled -Dmacos-cocoa-cb=disabled \
        -Dmacos-media-player=disabled -Dmacos-touchbar=disabled -Dvideotoolbox-gl=disabled -Davfoundation=disabled \
        -Djack=disabled -Dopenal=disabled -Dcoreaudio=enabled -Daudiounit=disabled -Diconv=enabled -Dzlib=enabled \
        -Dlibavdevice=disabled -Dc_link_args="-lc++ -Wl,-headerpad_max_install_names" \
        >"$out/mpv-configure.log" 2>&1 || { tail -40 "$out/mpv-configure.log"; die "mpv configure failed"; })
    ninja -C "$out/src/mpv/build" -j "$jobs" install >/dev/null
    mkdir -p "$out/mpv/lib"
    cp "$stage/lib/libmpv.2.dylib" "$out/mpv/lib/libmpv.2.dylib"
    for p in libplacebo:"$LIBPLACEBO_TAG" mpv:"$MPV_TAG"; do
        name=${p%%:*}
        tar --exclude=.git --exclude=build -C "$out/src" -cJf "$out/sources/$name-${p#*:}.tar.xz" "$name"
    done
fi

# --- gifski -------------------------------------------------------------------------------------
if [[ ! -x $out/gifski/bin/gifski ]]; then
    say "gifski $GIFSKI_VERSION"
    cargo install --quiet --locked --root "$out/gifski" "gifski@$GIFSKI_VERSION"
    crate=$(find "${CARGO_HOME:-$HOME/.cargo}/registry/cache" -name "gifski-$GIFSKI_VERSION.crate" | head -1)
    [[ -n $crate ]] && cp "$crate" "$out/sources/"
fi

say "Tools ready in $out"
DYLD_LIBRARY_PATH=$ff/lib "$ff/bin/ffmpeg" -hide_banner -version | head -1
"$out/gifski/bin/gifski" --version
