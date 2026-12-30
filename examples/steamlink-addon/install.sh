#!/usr/bin/env sh
set -eu

# Skip installation if Steam Link is already available natively or via Flatpak.
if command -v steamlink >/dev/null 2>&1; then
    echo "steamlink is already installed on PATH."
    exit 0
fi

if command -v flatpak >/dev/null 2>&1 && flatpak info com.valvesoftware.SteamLink >/dev/null 2>&1; then
    echo "Steam Link Flatpak is already installed."
    exit 0
fi

# Prefer native apt package on Raspberry Pi OS / Debian ARM if available.
if command -v apt-get >/dev/null 2>&1 && apt-cache show steamlink >/dev/null 2>&1; then
    echo "Installing steamlink via apt..."
    sudo apt-get update
    sudo apt-get install -y steamlink
    exit 0
fi

# Fallback to Flatpak (x86_64 and aarch64).
if command -v flatpak >/dev/null 2>&1; then
    echo "Installing com.valvesoftware.SteamLink via Flatpak..."
    flatpak remote-add --if-not-exists flathub https://flathub.org/repo/flathub.flatpakrepo
    flatpak install -y flathub com.valvesoftware.SteamLink
    exit 0
fi

echo "Error: neither 'steamlink' apt package nor 'flatpak' is available." >&2
echo "Install flatpak (sudo apt install flatpak) and retry." >&2
exit 1
