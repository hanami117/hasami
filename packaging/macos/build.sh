#!/usr/bin/env bash
# Builds Hasami.app and its disk image for this Mac, with FFmpeg, libmpv and gifski inside: the
# app needs no Homebrew. Signed ad hoc (free; no Developer ID, not notarised): an app built on the
# Mac it runs on can be tested locally. Check the origin of downloaded builds before opening.
#
#   packaging/macos/build.sh              → target/macos.noindex/Hasami.app and
#                                           Hasami-<release>.dmg there (+ Hasami-macOS.dmg, the
#                                           same bytes under the stable name, and .sha256 files)
#   packaging/macos/build.sh --no-build   from the release build already in target/
#   packaging/macos/build.sh --no-dmg     the app only
#
# The tools come from packaging/macos/build-tools.sh (run first when $TOOLS isn't set; it needs
# Homebrew's codec libraries at build time only). Inside the app:
#   Contents/MacOS/hasami, hsm                 the binaries
#   Contents/MacOS/tools/ffmpeg, ffprobe,      found before PATH (core/src/tools.rs, bundled_dir)
#                        gifski
#   Contents/Frameworks/libmpv.2.dylib, …      libmpv (media/src/mpv/ffi.rs looks here first),
#                                              FFmpeg's libraries and every library they need
#                                              that macOS doesn't have, relinked to @rpath
#   Contents/Resources/                        the icon, LICENSE, THIRD_PARTY_NOTICES.md,
#                                              BUNDLED.txt
# Every reference to a library outside the app and /usr/lib or /System stops the build.
#
# The build folder ends in .noindex, so Spotlight and Launchpad don't show this copy.
set -euo pipefail

cd "$(dirname "$0")/../.."
say() { printf '\033[1;33m==>\033[0m %s\n' "$*"; }
die() { printf 'macos/build.sh: %s\n' "$*" >&2; exit 1; }

build_it=1
dmg_it=1
while (($#)); do
    case "$1" in
        --no-build) build_it=0 ;;
        --no-dmg) dmg_it=0 ;;
        -h|--help) sed -n '2,26p' "$0" | sed 's/^# \{0,1\}//'; exit ;;
        *) die "unknown option '$1' (try --help)" ;;
    esac
    shift
done
[[ $(uname -s) == Darwin ]] || die "run this on a Mac"

# The one version: [workspace.package] in Cargo.toml. BUILD is the build number (CFBundleVersion).
version=$(sed -n '/^\[workspace\.package\]/,/^\[/s/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
[[ -n $version ]] || die "no version in Cargo.toml's [workspace.package]"
build=$(tr -d '[:space:]' <BUILD)
[[ $build =~ ^[1-9][0-9]*$ ]] || die "BUILD must hold a whole number above 0 (got '$build')"
if ((build == 1)); then release=$version; else release=$version-$build; fi

target=${CARGO_TARGET_DIR:-target}
bin=$target/release
out=$target/macos.noindex
app=$out/Hasami.app
lsregister=/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister
unregister() { [[ -x $lsregister ]] && "$lsregister" -u "$1" >/dev/null 2>&1 || true; }

if ((build_it)); then
    say "Building Hasami $version (build $build, release)"
    cargo build --release --locked -p hasami -p hasami-ctl
fi
[[ -x $bin/hasami && -x $bin/hsm ]] || die "no release build in $bin (run without --no-build)"

tools=${TOOLS:-$out/tools}
if [[ -z ${TOOLS:-} ]]; then
    OUT=$tools packaging/macos/build-tools.sh
fi
tools=$(cd "$tools" && pwd)
for f in "$tools/ffmpeg/bin/ffmpeg" "$tools/ffmpeg/bin/ffprobe" "$tools/mpv/lib/libmpv.2.dylib" "$tools/gifski/bin/gifski"; do
    [[ -f $f ]] || die "$f is missing (packaging/macos/build-tools.sh)"
done

# --- Assemble -----------------------------------------------------------------------------------
say "Assembling $app"
mkdir -p "$out"
touch "$out/.metadata_never_index"
unregister "$app"
rm -rf "$app"
macos=$app/Contents/MacOS
fw=$app/Contents/Frameworks
res=$app/Contents/Resources
mkdir -p "$macos/tools" "$fw" "$res"
cp "$bin/hasami" "$bin/hsm" "$macos/"
# Local symbols out (about 4 MB): the release profile keeps them.
strip -x "$macos/hasami" "$macos/hsm"
cp "$tools/ffmpeg/bin/ffmpeg" "$tools/ffmpeg/bin/ffprobe" "$tools/gifski/bin/gifski" "$macos/tools/"
cp "$tools/mpv/lib/libmpv.2.dylib" "$fw/"
chmod u+w "$macos"/* "$macos/tools"/* "$fw"/*
cp packaging/macos/Hasami.icns "$res/Hasami.icns"
cp LICENSE THIRD_PARTY_NOTICES.md "$res/"
cp "$tools/ffmpeg/LICENSE.txt" "$res/FFMPEG_LICENSE.txt"

# --- Libraries: copy what the tools and libmpv need, relink everything to @rpath ----------------
# A dependency is either one of ours (@rpath/…: FFmpeg's and libmpv's own build) or an absolute
# path (Homebrew's codec libraries). macOS's own (/usr/lib, /System) stay as they are.
brew=${HOMEBREW_PREFIX:-/opt/homebrew}
deps_of() { otool -L "$1" | tail -n +2 | awk '{print $1}' | grep -vE '^(/usr/lib/|/System/)' || true; }
own_id() { otool -D "$1" | tail -n +2; }
source_of() { # a dependency → the file to copy
    case "$1" in
        @rpath/*|@loader_path/*|@executable_path/*)
            local name=${1##*/} d
            # Ours first; then Homebrew's (its libraries also point at each other with @rpath).
            for d in "$tools/ffmpeg/lib" "$tools/mpv/lib" "$brew/lib"; do
                [[ -e $d/$name ]] && { python3 -c 'import os,sys; print(os.path.realpath(sys.argv[1]))' "$d/$name"; return; }
            done
            return 1 ;;
        *) python3 -c 'import os,sys; print(os.path.realpath(sys.argv[1]))' "$1" ;;
    esac
}
delete_rpaths() {
    local r
    for r in $(otool -l "$1" | awk '/cmd LC_RPATH/ { getline; getline; print $2 }'); do
        install_name_tool -delete_rpath "$r" "$1" 2>/dev/null
    done
}
queue=("$macos/tools/ffmpeg" "$macos/tools/ffprobe" "$macos/tools/gifski" "$fw/libmpv.2.dylib")
done_list=" "
while ((${#queue[@]})); do
    f=${queue[0]}
    queue=("${queue[@]:1}")
    case "$done_list" in *" $f "*) continue ;; esac
    done_list="$done_list$f "
    self=$(own_id "$f")
    for dep in $(deps_of "$f"); do
        [[ $dep == "$self" ]] && continue
        name=${dep##*/}
        if [[ ! -e $fw/$name ]]; then
            src=$(source_of "$dep") || die "$(basename "$f") needs $dep, which isn't in the build"
            cp "$src" "$fw/$name"
            chmod u+w "$fw/$name"
            queue+=("$fw/$name")
        fi
        install_name_tool -change "$dep" "@rpath/$name" "$f" 2>/dev/null
    done
done
for f in "$fw"/*.dylib; do
    install_name_tool -id "@rpath/$(basename "$f")" "$f" 2>/dev/null
    delete_rpaths "$f"
    install_name_tool -add_rpath @loader_path "$f" 2>/dev/null
done
for f in "$macos/tools"/*; do
    delete_rpaths "$f"
    install_name_tool -add_rpath @executable_path/../../Frameworks "$f" 2>/dev/null
done

# Nothing may point outside the app any more (Homebrew, the build folder).
bad=$(for f in "$macos"/hasami "$macos"/hsm "$macos/tools"/* "$fw"/*; do
    otool -L "$f" | tail -n +2 | awk '{print $1}' | grep -vE '^(/usr/lib/|/System/|@rpath/|@loader_path/|@executable_path/)' | sed "s|^|$(basename "$f"): |"
    otool -l "$f" | awk '/cmd LC_RPATH/ { getline; getline; print $2 }' | grep -vE '^@(loader|executable)_path' | sed "s|^|$(basename "$f") rpath: |"
done || true)
[[ -z $bad ]] || die "references outside the app:
$bad"

{
    echo "Programs and libraries in Hasami.app (see THIRD_PARTY_NOTICES.md for licences and sources)"
    echo
    echo "ffmpeg, ffprobe: $(DYLD_LIBRARY_PATH=$tools/ffmpeg/lib "$tools/ffmpeg/bin/ffmpeg" -hide_banner -version | head -1)"
    . packaging/tools.env
    echo "libmpv.2.dylib: mpv $MPV_TAG ($MPV_COMMIT), libplacebo $LIBPLACEBO_TAG ($LIBPLACEBO_COMMIT) linked in"
    echo "gifski: $("$tools/gifski/bin/gifski" --version)"
    echo
    echo "Libraries copied from Homebrew at build time (Contents/Frameworks):"
    for f in "$fw"/*.dylib; do
        n=$(basename "$f")
        case "$n" in libav*|libsw*|libpostproc*|libmpv*) continue ;; esac
        cellar=$(find "${HOMEBREW_PREFIX:-/opt/homebrew}/Cellar" -name "$n" -maxdepth 4 2>/dev/null | head -1 | sed -E 's|.*/Cellar/([^/]+)/([^/]+)/.*|\1 \2|')
        echo "  $n: ${cellar:-?} (source: https://formulae.brew.sh/formula/${cellar%% *})"
    done
} >"$res/BUNDLED.txt"

# What the Finder offers Hasami for ("Open With", the Dock icon). Projects are its own; for videos
# and sound it is an alternate, so it never becomes the app a double-click opens by itself.
# Imported: the video types macOS has no name for unless another app brings one.
imported() { # identifier, description, extensions…
    local id=$1 name=$2 ext
    shift 2
    printf '        <dict>\n            <key>UTTypeIdentifier</key><string>%s</string>\n' "$id"
    printf '            <key>UTTypeDescription</key><string>%s</string>\n' "$name"
    printf '            <key>UTTypeConformsTo</key><array><string>public.movie</string></array>\n'
    printf '            <key>UTTypeTagSpecification</key><dict><key>public.filename-extension</key><array>'
    for ext in "$@"; do printf '<string>%s</string>' "$ext"; done
    printf '</array></dict>\n        </dict>'
}
cat >"$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleDevelopmentRegion</key><string>en</string>
    <key>CFBundleDisplayName</key><string>Hasami</string>
    <key>CFBundleExecutable</key><string>hasami</string>
    <key>CFBundleIconFile</key><string>Hasami</string>
    <key>CFBundleIdentifier</key><string>io.github.hanami117.hasami</string>
    <key>CFBundleInfoDictionaryVersion</key><string>6.0</string>
    <key>CFBundleName</key><string>Hasami</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleShortVersionString</key><string>$version</string>
    <key>CFBundleVersion</key><string>$build</string>
    <key>CFBundleDocumentTypes</key>
    <array>
        <dict>
            <key>CFBundleTypeName</key><string>Hasami project</string>
            <key>CFBundleTypeRole</key><string>Editor</string>
            <key>CFBundleTypeIconFile</key><string>Hasami</string>
            <key>LSHandlerRank</key><string>Owner</string>
            <key>LSItemContentTypes</key><array><string>io.github.hanami117.hasami.project</string></array>
        </dict>
        <dict>
            <key>CFBundleTypeName</key><string>Video or sound</string>
            <key>CFBundleTypeRole</key><string>Viewer</string>
            <key>LSHandlerRank</key><string>Alternate</string>
            <key>LSItemContentTypes</key>
            <array>
                <string>public.movie</string>
                <string>public.audio</string>
                <string>com.compuserve.gif</string>
            </array>
        </dict>
    </array>
    <key>UTExportedTypeDeclarations</key>
    <array>
        <dict>
            <key>UTTypeIdentifier</key><string>io.github.hanami117.hasami.project</string>
            <key>UTTypeDescription</key><string>Hasami project</string>
            <key>UTTypeConformsTo</key><array><string>public.json</string></array>
            <key>UTTypeTagSpecification</key>
            <dict>
                <key>public.filename-extension</key><array><string>hasami</string></array>
                <key>public.mime-type</key><array><string>application/x-hasami-project</string></array>
            </dict>
        </dict>
    </array>
    <key>UTImportedTypeDeclarations</key>
    <array>
$(imported org.matroska.mkv "Matroska video" mkv)
$(imported org.xiph.ogv "Ogg video" ogv)
$(imported public.avchd-mpeg-2-transport-stream "AVCHD video" m2ts mts)
    </array>
    <key>LSApplicationCategoryType</key><string>public.app-category.video</string>
    <key>LSMinimumSystemVersion</key><string>13.0</string>
    <key>NSHighResolutionCapable</key><true/>
    <key>NSHumanReadableCopyright</key><string>© 2026 hanami117. Free software under the GNU GPL, version 3 or later.</string>
</dict>
</plist>
PLIST
printf 'APPL????' >"$app/Contents/PkgInfo"
plutil -lint "$app/Contents/Info.plist" >/dev/null || die "Info.plist doesn't parse"

# --- Sign ---------------------------------------------------------------------------------------
# Ad hoc, inside out, no --deep: the libraries, the tools, hsm, then the bundle.
say "Signing (ad hoc)"
for f in "$fw"/*.dylib "$macos/tools"/* "$macos/hsm"; do
    codesign --force --sign - "$f" 2>/dev/null
done
codesign --force --sign - "$app"
codesign --verify --strict --deep "$app" || die "the bundle's signature doesn't verify"

# The copies inside the app run (headless; no window, no sound).
"$macos/tools/ffmpeg" -hide_banner -version | head -1
grep -q ' subtitles ' < <("$macos/tools/ffmpeg" -hide_banner -filters) || die "the bundled ffmpeg has no libass (subtitles filter)"
"$macos/hasami" --version
PATH=/usr/bin:/bin "$macos/hsm" doctor | grep -E 'ffmpeg|ffprobe|gifski|libmpv|libass' || true
unregister "$app"
say "App: $(du -sh "$app" | cut -f1) $app"

((dmg_it)) || exit 0

# --- Disk image ---------------------------------------------------------------------------------
dmg=$out/Hasami-$release.dmg
stable=$out/Hasami-macOS.dmg
say "Making $dmg"
work=$(mktemp -d "${TMPDIR:-/var/tmp}/hasami-dmg.XXXXXX")
trap 'unregister "$work/dmg/Hasami.app"; rm -rf "$work"' EXIT
mkdir "$work/dmg"
ditto "$app" "$work/dmg/Hasami.app"
ln -s /Applications "$work/dmg/Applications"
rm -f "$dmg" "$stable" "$dmg.sha256" "$stable.sha256"
hdiutil create -quiet -volname Hasami -srcfolder "$work/dmg" -format UDZO -ov "$dmg"
cp "$dmg" "$stable"
for f in "$dmg" "$stable"; do
    (cd "$out" && shasum -a 256 "$(basename "$f")" >"$(basename "$f").sha256")
done
say "Done: $(du -sh "$dmg" | cut -f1) $dmg"
cat "$dmg.sha256"
say "Open it and drag Hasami to Applications. Quit any running Hasami first."
