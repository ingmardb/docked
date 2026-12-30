#!/usr/bin/env sh
set -eu

if command -v steamlink >/dev/null 2>&1; then
    exec steamlink
fi

if command -v flatpak >/dev/null 2>&1 && flatpak info com.valvesoftware.SteamLink >/dev/null 2>&1; then
    exec flatpak run com.valvesoftware.SteamLink
fi

echo "Steam Link is not installed. Run the addon installer or update first." >&2
exit 1
