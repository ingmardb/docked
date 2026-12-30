#!/usr/bin/env sh
set -eu

if command -v flatpak >/dev/null 2>&1 && flatpak info com.valvesoftware.SteamLink >/dev/null 2>&1; then
    echo "Removing Steam Link Flatpak..."
    flatpak uninstall -y com.valvesoftware.SteamLink
fi

if command -v apt-get >/dev/null 2>&1 && dpkg -s steamlink >/dev/null 2>&1; then
    echo "Removing steamlink apt package..."
    sudo apt-get remove -y steamlink
fi
