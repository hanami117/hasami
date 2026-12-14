#!/usr/bin/env bash
# Builds Hasami from this checkout and installs it for the current user.
#
#   ./install.sh               build and install (or update, after a `git pull`)
#   ./install.sh --no-build    install the release build that is already in target/
#   ./install.sh --uninstall   remove it again (keeps your settings and projects)
#
# Installs into $PREFIX (default ~/.local):
#   bin/hasami                                               the app (release build)
#   bin/hsm                                                  the control command line
#   share/applications/io.github.hanami117.hasami.desktop    the menu entry
#   share/mime/packages/io.github.hanami117.hasami.xml       the .hasami project file type
#   share/metainfo/io.github.hanami117.hasami.metainfo.xml   the AppStream description
#   share/icons/hicolor/<size>/apps/io.github.hanami117.hasami.png  and  scalable/…svg
#   share/licenses/hasami/                                    licence and third-party notices
#
# The menu entry is what gives the window its icon on Wayland (KDE, GNOME): the compositor
# looks the icon up by the app id, so a copy run straight from target/ shows a generic one.
#
# Your settings live in ~/.config/hasami, the autosave and the log in ~/.local/state/hasami,
# caches in ~/.cache/hasami. Hasami needs ffmpeg and mpv (libmpv) at run time; yt-dlp and
# gifski are optional.
set -euo pipefail

if [[ $(uname -s) == Darwin ]]; then
    echo "install.sh is for Linux. On a Mac: packaging/macos/build.sh (see docs/MACOS.md), or a locally built disk image." >&2
    exit 1
fi

APP_ID=io.github.hanami117.hasami
PREFIX="${PREFIX:-$HOME/.local}"
BIN="$PREFIX/bin/hasami"
HSM="$PREFIX/bin/hsm"
DESKTOP="$PREFIX/share/applications/$APP_ID.desktop"
MIME="$PREFIX/share/mime/packages/$APP_ID.xml"
METAINFO="$PREFIX/share/metainfo/$APP_ID.metainfo.xml"
LICENSES="$PREFIX/share/licenses/hasami"
ICONS="$PREFIX/share/icons/hicolor"
EXEC_LINE="Exec=$BIN %F"
[[ $BIN == *" "* ]] && EXEC_LINE="Exec=\"$BIN\" %F"

cd "$(dirname "$(readlink -f "$0")")"

say() { printf '\033[1;38;2;255;112;67m==>\033[0m %s\n' "$*"; }
die() { printf '\033[1;31merror:\033[0m %s\n' "$*" >&2; exit 1; }

refresh_menus() {
    if [[ -d $PREFIX/share/mime ]] && command -v update-mime-database >/dev/null; then
        update-mime-database "$PREFIX/share/mime" >/dev/null 2>&1 || true
    fi
    if command -v update-desktop-database >/dev/null; then
        update-desktop-database -q "$PREFIX/share/applications" 2>/dev/null || true
    fi
    # Only refresh an icon cache that exists: a new one goes stale when other apps add icons.
    if [[ -f $ICONS/icon-theme.cache ]] && command -v gtk-update-icon-cache >/dev/null; then
        gtk-update-icon-cache -q -t "$ICONS" 2>/dev/null || true
    fi
    # KDE keeps its own menu cache.
    if command -v kbuildsycoca6 >/dev/null; then
        kbuildsycoca6 >/dev/null 2>&1 || true
    fi
}

# The installed copy is in use if a process runs from its path.
running() { pgrep -f "^$BIN( |\$)" >/dev/null 2>&1; }

uninstall() {
    if running; then die "Hasami is running. Close its window first, then run this again."; fi
    say "Removing Hasami from $PREFIX"
    rm -f "$BIN" "$HSM" "$MIME" "$METAINFO"
    rm -f "$LICENSES/LICENSE" "$LICENSES/THIRD_PARTY_NOTICES.md"
    rmdir "$LICENSES" 2>/dev/null || true
    rm -f "$ICONS"/*/apps/"$APP_ID".png "$ICONS/scalable/apps/$APP_ID.svg"
    # Only remove the menu entry if it is ours (it may start a build in a source checkout).
    if [[ -f $DESKTOP ]] && grep -qxF "$EXEC_LINE" "$DESKTOP"; then
        rm -f "$DESKTOP"
    elif [[ -f $DESKTOP ]]; then
        say "Kept $DESKTOP: it starts $(grep -m1 '^Exec=' "$DESKTOP" | cut -d= -f2-), not this install"
    fi
    refresh_menus
    say "Done. Your settings, projects and clips are untouched (~/.config/hasami,"
    say "~/.local/state/hasami, ~/.cache/hasami and your output folder)."
}

build=1
case "${1:-}" in
    --uninstall) uninstall; exit ;;
    --no-build) build=0 ;;
    -h|--help) sed -n '2,19p' "$0" | sed 's/^# \{0,1\}//'; exit ;;
    "") ;;
    *) die "unknown option '$1' (try --help)" ;;
esac

# --- Requirements -------------------------------------------------------------------------------
if ((build)) && ! command -v cargo >/dev/null; then
    if command -v pacman >/dev/null; then echo "On Arch: sudo pacman -S --needed rust" >&2; fi
    die "cargo (Rust) is needed to build Hasami"
fi
# Run-time tools: warn, don't stop (the app says what is missing, and `hsm doctor` lists it).
missing=()
for tool in ffmpeg ffprobe; do
    command -v "$tool" >/dev/null || missing+=("$tool")
done
# Not a pipe into grep -q: with pipefail that can fail on SIGPIPE.
if ! grep -q 'libmpv\.so' <(ldconfig -p 2>/dev/null); then
    missing+=("libmpv")
fi
if ((${#missing[@]})); then
    say "Warning: not found: ${missing[*]}. Hasami needs ffmpeg and mpv to work."
    if command -v pacman >/dev/null; then say "On Arch: sudo pacman -S --needed ffmpeg mpv"; fi
fi
command -v yt-dlp >/dev/null || say "Note: yt-dlp is not installed, so links can't be downloaded (optional)."
command -v gifski >/dev/null || say "Note: gifski is not installed; GIFs use ffmpeg's palette instead (optional)."
if ! grep -q 'libvulkan\.so\.1' <(ldconfig -p 2>/dev/null); then
    say "Warning: no Vulkan loader found. Hasami draws with Vulkan: install vulkan-icd-loader and"
    say "your GPU's driver (nvidia-utils, vulkan-radeon or vulkan-intel)."
fi
if running; then die "Hasami is running from $PREFIX. Close its window first, then run this again."; fi

# --- Build --------------------------------------------------------------------------------------
target_dir="${CARGO_TARGET_DIR:-target}/release"
if ((build)); then
    say "Building Hasami (release; the first build takes a few minutes)"
    cargo build --release --locked -p hasami -p hasami-ctl
fi
[[ -x $target_dir/hasami ]] || die "$target_dir/hasami is missing (build first, or drop --no-build)"
[[ -x $target_dir/hsm ]] || die "$target_dir/hsm is missing (build first, or drop --no-build)"

# --- Install ------------------------------------------------------------------------------------
say "Installing into $PREFIX"
install -Dm755 "$target_dir/hasami" "$BIN"
install -Dm755 "$target_dir/hsm" "$HSM"
install -Dm644 LICENSE "$LICENSES/LICENSE"
install -Dm644 THIRD_PARTY_NOTICES.md "$LICENSES/THIRD_PARTY_NOTICES.md"

for icon in assets/icons/hicolor/*/apps/"$APP_ID".png; do
    size=$(basename "$(dirname "$(dirname "$icon")")")
    install -Dm644 "$icon" "$ICONS/$size/apps/$APP_ID.png"
done
install -Dm644 "assets/icons/$APP_ID.svg" "$ICONS/scalable/apps/$APP_ID.svg"
install -Dm644 "packaging/$APP_ID.xml" "$MIME"
install -Dm644 "packaging/$APP_ID.metainfo.xml" "$METAINFO"

if [[ -f $DESKTOP ]] && ! grep -qxF "$EXEC_LINE" "$DESKTOP"; then
    say "Replacing the existing menu entry (it started $(grep -m1 '^Exec=' "$DESKTOP" | cut -d= -f2-))"
fi
mkdir -p "$(dirname "$DESKTOP")"
# Escaped for sed's replacement (a prefix with `&`, `|` or `\` in it).
exec_sed=$(printf '%s' "$EXEC_LINE" | sed 's/[&|\\]/\\&/g')
sed "s|^Exec=.*|$exec_sed|" "packaging/$APP_ID.desktop" > "$DESKTOP"
chmod 644 "$DESKTOP"
refresh_menus

say "Installed. Start Hasami from your app menu, or run: $BIN"
say "From a terminal: hsm status, hsm open FILE, hsm doctor"
case ":$PATH:" in
    *":$PREFIX/bin:"*) ;;
    *) say "Note: $PREFIX/bin is not on your PATH, so plain \`hasami\` won't work in a terminal." ;;
esac
say "To update later: git pull && ./install.sh    To remove: ./install.sh --uninstall"
