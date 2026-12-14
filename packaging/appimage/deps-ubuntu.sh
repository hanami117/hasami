#!/usr/bin/env bash
# Installs what packaging/appimage/build.sh needs on a fresh Ubuntu 22.04 (as root; container.sh
# runs it): the build tools, meson (pip: Ubuntu's is too old for mpv), the libraries libmpv is
# built against and the AppImage bundles (libass, libpulse), the two libraries winit dlopens that
# some desktops lack (libxkbcommon-x11, libxcb-xkb), zsync (update information), and Rust.
set -euo pipefail
export DEBIAN_FRONTEND=noninteractive
apt-get update -q
apt-get install -yq --no-install-recommends ca-certificates curl git xz-utils file patchelf \
    build-essential pkg-config nasm python3 python3-pip python3-jinja2 ninja-build \
    libass-dev libzimg-dev libpulse-dev libasound2-dev zlib1g-dev \
    libxkbcommon-dev libxkbcommon-x11-0 libxcb-xkb1 libwayland-dev libvulkan-dev \
    desktop-file-utils appstream zsync squashfs-tools
pip3 install --quiet 'meson==1.6.1'
if ! command -v cargo >/dev/null; then
    curl -fsSL https://sh.rustup.rs | sh -s -- -y --profile minimal --default-toolchain stable
fi
