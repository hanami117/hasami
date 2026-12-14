#!/usr/bin/env bash
# Builds Hasami-<release>-x86_64.AppImage from this checkout. Runs on Linux x86_64.
#
#   packaging/appimage/build.sh
#
# Build it on an OLD distribution: the AppImage runs only where glibc is at least as new as on the
# build machine. container.sh builds it in ubuntu:22.04 (glibc 2.35: Ubuntu 22.04+, Debian 12+,
# Fedora 36+, Arch) from any x86_64 Docker/Podman host, or an Apple silicon Mac (emulated, slow).
#
# Needs deps-ubuntu.sh's packages. Downloads appimagetool and the AppImage runtime (checked against
# packaging/tools.env) unless $APPIMAGETOOL / $APPIMAGE_RUNTIME point at them, and builds the
# bundled tools with build-tools.sh unless $TOOLS points at a folder it made.
#
# <release> is <version> for build 1 and <version>-<build> after it (BUILD, as in release.sh).
# Out: target/appimage/
#   Hasami-<release>-x86_64.AppImage (+ .sha256)   the release file
#   Hasami-x86_64.AppImage (+ .sha256)             the same file under a stable name, for
#                                                   releases/latest/download/ links
#   Hasami-x86_64.AppImage.zsync                   for AppImageUpdate (the embedded update info)
#
# Layout inside:
#   AppRun                                    starts usr/lib/hasami/hasami (or hsm, see AppRun)
#   io.github.hanami117.hasami.desktop, .png, .DirIcon
#   usr/lib/hasami/hasami, hsm                the binaries (RUNPATH $ORIGIN/lib)
#   usr/lib/hasami/lib/                       libmpv, FFmpeg's libraries, libass, and the two
#                                             libraries winit dlopens that some desktops lack
#   usr/lib/hasami/tools/ffmpeg, ffprobe,     found before PATH (core/src/tools.rs, bundled_dir)
#                        gifski
#   usr/share/applications, icons/hicolor, metainfo, mime/packages, licenses/hasami
#
# What is NOT bundled, on purpose: glibc and libstdc++ (a newer system's must win: GPU drivers
# need them), the graphics stack (Vulkan, Mesa, X11, Wayland), fontconfig, freetype and harfbuzz
# (the system's fonts and their configuration), ALSA and PulseAudio's client library (they must
# match the system's sound server; every desktop has them), and yt-dlp (it must update often: a
# copy frozen in the AppImage would break within weeks; Hasami uses the system's).
#
# The runtime mounts itself with FUSE. Without FUSE: ./Hasami-x86_64.AppImage
# --appimage-extract-and-run (or APPIMAGE_EXTRACT_AND_RUN=1).
set -euo pipefail

cd "$(dirname "$(readlink -f "$0")")/../.."
# shellcheck source=../tools.env
. packaging/tools.env
say() { printf '\033[1;35m==>\033[0m %s\n' "$*"; }
die() { printf 'appimage/build.sh: %s\n' "$*" >&2; exit 1; }

[[ $(uname -s) == Linux && $(uname -m) == x86_64 ]] || die "runs on Linux x86_64 only (see container.sh)"
for tool in cargo git pkg-config patchelf curl file strip; do
    command -v "$tool" >/dev/null || die "missing $tool"
done

APP_ID=io.github.hanami117.hasami
version=$(sed -n '/^\[workspace\.package\]/,/^\[/s/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
[[ -n $version ]] || die "no version in Cargo.toml's [workspace.package]"
build=$(tr -d '[:space:]' <BUILD)
[[ $build =~ ^[1-9][0-9]*$ ]] || die "BUILD must hold a whole number above 0 (got '$build')"
if ((build == 1)); then release=$version; else release=$version-$build; fi
target=${CARGO_TARGET_DIR:-target}
out=$target/appimage
mkdir -p "$out"
appdir=$out/Hasami.AppDir
update_info="gh-releases-zsync|hanami117|hasami|latest|Hasami-x86_64.AppImage.zsync"

# --- Build --------------------------------------------------------------------------------------
say "Building Hasami $version (build $build, release profile)"
cargo build --release --locked -p hasami -p hasami-ctl

tools=${TOOLS:-$out/tools}
if [[ -z ${TOOLS:-} ]]; then
    OUT=$tools packaging/appimage/build-tools.sh
fi
tools=$(cd "$tools" && pwd)
ff=$tools/ffmpeg
for f in "$ff/bin/ffmpeg" "$ff/bin/ffprobe" "$tools/mpv/lib/libmpv.so.2" "$tools/gifski/bin/gifski"; do
    [[ -f $f ]] || die "$f is missing (build-tools.sh)"
done

# --- AppDir -------------------------------------------------------------------------------------
say "Assembling $appdir"
rm -rf "$appdir"
app=$appdir/usr/lib/hasami
lib=$app/lib
install -Dm755 "$target/release/hasami" "$app/hasami"
install -Dm755 "$target/release/hsm" "$app/hsm"
strip --strip-unneeded "$app/hasami" "$app/hsm"
install -Dm755 "$ff/bin/ffmpeg" "$app/tools/ffmpeg"
install -Dm755 "$ff/bin/ffprobe" "$app/tools/ffprobe"
install -Dm755 "$tools/gifski/bin/gifski" "$app/tools/gifski"
install -Dm755 "$tools/mpv/lib/libmpv.so.2" "$lib/libmpv.so.2"

# Libraries every desktop has, and that must be the system's own (see the top).
system='^(ld-linux-x86-64\.so\.2|libc\.so\.6|libm\.so\.6|libdl\.so\.2|libpthread\.so\.0|librt\.so\.1|libresolv\.so\.2|libutil\.so\.1|libmvec\.so\.1|libgcc_s\.so\.1|libstdc\+\+\.so\.6|libz\.so\.1|libasound\.so\.2|libpulse\.so\.0|libfontconfig\.so\.1|libfreetype\.so\.6|libharfbuzz\.so\.0|libexpat\.so\.1|libxcb\.so\.1|libX11\.so\.6|libxkbcommon\.so\.0|libwayland-client\.so\.0|libvulkan\.so\.1|libdrm\.so\.2|libdbus-1\.so\.3|libglib-2\.0\.so\.0)$'
# Libraries the AppImage carries; anything else a binary needs stops the build.
bundled='^(libmpv\.so\.2|libav(codec|format|filter|util|device)\.so\.[0-9]+|libsw(scale|resample)\.so\.[0-9]+|libass\.so\.9|libfribidi\.so\.0|libzimg\.so\.2|libxkbcommon-x11\.so\.0|libxcb-xkb\.so\.1)$'
resolve() { # soname → a path on this machine: FFmpeg's folder first, then the system's
    if [[ -e $ff/lib/$1 ]]; then
        readlink -f "$ff/lib/$1"
        return
    fi
    local p
    p=$(awk -v n="$1" '$1 == n && /x86-64/ { print $NF; exit }' <(ldconfig -p))
    [[ -n $p ]] && readlink -f "$p"
}
# winit dlopens these two on X11 (it panics without libxkbcommon-x11): not NEEDED, so named here.
queue=(libxkbcommon-x11.so.0 libxcb-xkb.so.1)
for f in "$app/hasami" "$app/hsm" "$app/tools/ffmpeg" "$app/tools/ffprobe" "$app/tools/gifski" "$lib/libmpv.so.2"; do
    mapfile -t -O "${#queue[@]}" queue < <(patchelf --print-needed "$f")
done
unexpected=()
while ((${#queue[@]})); do
    so=${queue[0]}
    queue=("${queue[@]:1}")
    [[ $so =~ $system || -e $lib/$so ]] && continue
    if [[ ! $so =~ $bundled ]]; then
        unexpected+=("$so")
        continue
    fi
    path=$(resolve "$so") || true
    [[ -n $path ]] || die "$so not found on this machine"
    install -m644 "$path" "$lib/$so"
    mapfile -t -O "${#queue[@]}" queue < <(patchelf --print-needed "$lib/$so")
done
((${#unexpected[@]} == 0)) || die "libraries that are neither bundled nor on every desktop: ${unexpected[*]}"
for so in "$lib"/*.so*; do
    patchelf --set-rpath '$ORIGIN' "$so"
done
patchelf --set-rpath '$ORIGIN/lib' "$app/hasami"
patchelf --set-rpath '$ORIGIN/lib' "$app/hsm"
patchelf --set-rpath '$ORIGIN/../lib' "$app/tools/ffmpeg"
patchelf --set-rpath '$ORIGIN/../lib' "$app/tools/ffprobe"

# The newest glibc symbol anything here asks for: the AppImage's floor.
glibc=$(for f in "$app/hasami" "$app/hsm" "$app"/tools/* "$lib"/*.so*; do strings -a "$f" | grep -oE '^GLIBC_2\.[0-9]+$'; done | sort -uV | tail -1)
say "Needs $glibc or newer"

install -Dm644 "packaging/$APP_ID.desktop" "$appdir/usr/share/applications/$APP_ID.desktop"
cp "packaging/$APP_ID.desktop" "$appdir/$APP_ID.desktop"
install -Dm644 "packaging/$APP_ID.metainfo.xml" "$appdir/usr/share/metainfo/$APP_ID.metainfo.xml"
install -Dm644 "packaging/$APP_ID.xml" "$appdir/usr/share/mime/packages/$APP_ID.xml"
for icon in assets/icons/hicolor/*/apps/"$APP_ID".png; do
    size=$(basename "$(dirname "$(dirname "$icon")")")
    install -Dm644 "$icon" "$appdir/usr/share/icons/hicolor/$size/apps/$APP_ID.png"
done
install -Dm644 "assets/icons/$APP_ID.svg" "$appdir/usr/share/icons/hicolor/scalable/apps/$APP_ID.svg"
cp "assets/icons/hicolor/256x256/apps/$APP_ID.png" "$appdir/$APP_ID.png"
ln -s "$APP_ID.png" "$appdir/.DirIcon"

lic=$appdir/usr/share/licenses/hasami
install -Dm644 LICENSE "$lic/LICENSE"
install -Dm644 THIRD_PARTY_NOTICES.md "$lic/THIRD_PARTY_NOTICES.md"
install -Dm644 "$ff/LICENSE.txt" "$lic/FFMPEG_LICENSE.txt"
{
    echo "Programs and libraries in this AppImage (see THIRD_PARTY_NOTICES.md for licences and sources)"
    echo
    echo "ffmpeg, ffprobe, libav*: FFmpeg $FFMPEG_VERSION, BtbN/FFmpeg-Builds $BTBN_TAG ($BTBN_FILE), GPL-3.0-or-later"
    echo "  $("$app/tools/ffmpeg" -hide_banner -version | head -1)"
    echo "libmpv.so.2: mpv $MPV_TAG ($MPV_COMMIT) with libplacebo $LIBPLACEBO_TAG ($LIBPLACEBO_COMMIT) linked in, GPL-2.0-or-later / LGPL-2.1-or-later"
    echo "gifski: gifski $GIFSKI_VERSION (crates.io), AGPL-3.0-or-later"
    for so in "$lib"/libass* "$lib"/libfribidi* "$lib"/libzimg* "$lib"/libxkbcommon-x11* "$lib"/libxcb-xkb*; do
        pkg=$(dpkg -S "$(basename "$so")" 2>/dev/null | head -1 | cut -d: -f1 || true)
        ver=$( [[ -n $pkg ]] && dpkg-query -W -f '${Version}' "$pkg" 2>/dev/null || true)
        echo "$(basename "$so"): Ubuntu $(. /etc/os-release && echo "$VERSION_ID") package ${pkg:-?} ${ver:-?} (source: https://launchpad.net/ubuntu/+source/${pkg%%[0-9]*})"
    done
} >"$lic/BUNDLED.txt"

cat >"$appdir/AppRun" <<'APPRUN'
#!/bin/sh
# Hasami's AppImage entry point.
#   ./Hasami-x86_64.AppImage [files or options]   the app (--version, --snap ..., as the plain binary)
#   ./Hasami-x86_64.AppImage hsm [args]           the hsm command line
#   a link named hsm to the AppImage              hsm as well
HERE=$(dirname "$(readlink -f "$0")")
LIB="$HERE/usr/lib/hasami"
name=${ARGV0##*/}
case "$name" in
    hsm|hsm.*) exec "$LIB/hsm" "$@" ;;
esac
if [ "${1:-}" = hsm ]; then
    shift
    exec "$LIB/hsm" "$@"
fi
exec "$LIB/hasami" "$@"
APPRUN
chmod 755 "$appdir/AppRun"

# Check the result: the binaries start, the libraries resolve inside the AppDir.
"$app/hasami" --version
"$app/hsm" --version
PATH=/usr/bin:/bin "$app/hsm" doctor | grep -E 'ffmpeg|ffprobe|gifski|libmpv|libass' || true
for f in "$app/hasami" "$app"/tools/* "$lib"/*.so*; do
    if grep -q 'not found' < <(ldd "$f" 2>/dev/null); then
        ldd "$f" | grep 'not found'
        die "$f has unresolved libraries"
    fi
done

# --- AppImage -----------------------------------------------------------------------------------
fetch_checked() { # url sha256 dest
    if [[ ! -f $3 ]] || ! echo "$2  $3" | sha256sum -c - >/dev/null 2>&1; then
        curl -fsSL --retry 3 -o "$3" "$1"
    fi
    echo "$2  $3" | sha256sum -c - >/dev/null || die "$(basename "$3"): wrong sha256 (upstream replaced it? see packaging/tools.env)"
}
tool=${APPIMAGETOOL:-}
if [[ -z $tool ]]; then
    tool=$out/appimagetool-x86_64.AppImage
    fetch_checked "$APPIMAGETOOL_URL" "$APPIMAGETOOL_SHA256" "$tool"
    chmod +x "$tool"
fi
runtime=${APPIMAGE_RUNTIME:-}
if [[ -z $runtime ]]; then
    runtime=$out/runtime-x86_64
    fetch_checked "$APPIMAGE_RUNTIME_URL" "$APPIMAGE_RUNTIME_SHA256" "$runtime"
fi

name=Hasami-$release-x86_64.AppImage
stable=Hasami-x86_64.AppImage
rm -f "$out/$name" "$out/$stable" "$out"/*.sha256 "$out"/*.zsync
# AppStream is checked by appstreamcli on its own (below), not by appimagetool.
opts=(--no-appstream --runtime-file "$(readlink -f "$runtime")")
if command -v zsyncmake >/dev/null; then
    opts+=(-u "$update_info")
else
    say "Warning: no zsyncmake (package zsync): building without update information or .zsync"
fi
if command -v appstreamcli >/dev/null; then
    # Errors only: Ubuntu 22.04's appstreamcli (0.15) warns about tags newer than itself
    # (<developer>, vcs-browser and contribute links). The release workflow's pkg job validates
    # with Arch's current one.
    report=$(appstreamcli validate --no-net "$appdir/usr/share/metainfo/$APP_ID.metainfo.xml" 2>&1 || true)
    if grep -q '^E:' <<<"$report"; then
        printf '%s\n' "$report"
        die "the metainfo doesn't validate"
    fi
fi
if command -v desktop-file-validate >/dev/null; then
    desktop-file-validate "$appdir/$APP_ID.desktop" || die "the desktop entry doesn't validate"
fi
# Extract-and-run: works without FUSE (containers, CI). Absolute paths only (appimagetool resolves
# relative ones in its own temporary folder); it writes the .zsync into the current folder.
tool=$(readlink -f "$tool")
appdir=$(readlink -f "$appdir")
# An AppImage can't start under some emulators (Docker on Apple silicon refuses its ELF header):
# then unpack appimagetool's own squashfs (it starts after the ELF part) and run its AppRun.
if ! APPIMAGE_EXTRACT_AND_RUN=1 "$tool" --version >/dev/null 2>&1; then
    command -v unsquashfs >/dev/null || die "appimagetool doesn't start here and unsquashfs (squashfs-tools) is missing"
    offset=$(python3 -c '
import struct, sys
h = open(sys.argv[1], "rb").read(64)
shoff, = struct.unpack_from("<Q", h, 0x28)
shentsize, shnum = struct.unpack_from("<HH", h, 0x3A)
print(shoff + shentsize * shnum)' "$tool")
    rm -rf "$out/appimagetool.d"
    unsquashfs -q -o "$offset" -d "$out/appimagetool.d" "$tool" >/dev/null
    tool=$(readlink -f "$out/appimagetool.d/AppRun")
fi
(cd "$out" && ARCH=x86_64 APPIMAGE_EXTRACT_AND_RUN=1 "$tool" "${opts[@]}" "$appdir" "$PWD/$name")
if [[ -f $out/$name.zsync ]]; then
    mv "$out/$name.zsync" "$out/$stable.zsync"
fi
cp "$out/$name" "$out/$stable"
for f in "$name" "$stable"; do
    (cd "$out" && sha256sum "$f" >"$f.sha256")
done

say "Done: $out/$name ($(du -h "$out/$name" | cut -f1); the AppDir holds $(du -sh "$appdir" | cut -f1))"
cat "$out/$name.sha256"
