#!/usr/bin/env bash
set -euo pipefail

# Docked — Debian 13 Minimal Wayland Kiosk Installer
# Configures Wayland kiosk boot via cage@tty1.service, Moonlight Qt, PipeWire,
# NetworkManager, BlueZ, and least-privilege Polkit/udev permissions.

REPO="${DOCKED_REPO:-ingmardb/docked}"
RELEASE_TAG="${DOCKED_VERSION:-latest}"
BIN_DEST="/usr/local/bin/docked"
CAGE_SERVICE="/etc/systemd/system/cage@.service"
CAGE_PAM="/etc/pam.d/cage"
POLKIT_RULE="/etc/polkit-1/rules.d/50-docked.rules"
UDEV_RULE="/etc/udev/rules.d/90-docked-backlight.rules"
CONTROLLER_UDEV_RULE="/etc/udev/rules.d/90-docked-controllers.rules"
UPDATE_HELPER="/usr/local/libexec/docked-update"
UPDATE_SUDOERS="/etc/sudoers.d/docked-update"
SSH_HELPER="/usr/local/libexec/docked-ssh"
SSH_SUDOERS="/etc/sudoers.d/docked-ssh"
LOGIND_CONF="/etc/systemd/logind.conf.d/90-docked-power.conf"
NM_MANAGED_CONF="/etc/NetworkManager/conf.d/90-docked-managed.conf"
BT_MODPROBE_CONF="/etc/modprobe.d/90-docked-bt.conf"

KIOSK_USER=""
USER_EXPLICIT=0
BINARY_PATH=""
INSTALLED_VERSION=""
DO_UNINSTALL=0
DO_SYSTEM_UPDATE=0
CLEANUP_DIRS=()

cleanup_tmp_dirs() {
    if [[ ${#CLEANUP_DIRS[@]} -gt 0 ]]; then
        local dir
        for dir in "${CLEANUP_DIRS[@]}"; do
            [[ -n "${dir}" ]] && rm -rf "${dir}"
        done
    fi
}
trap cleanup_tmp_dirs EXIT

usage() {
    cat <<'EOF'
Usage: sudo ./scripts/install.sh [OPTIONS]

Options:
  --user <username>      Existing non-root kiosk user (defaults to $SUDO_USER, or creates 'kiosk')
  --binary <path>        Install a prebuilt docked binary instead of building/downloading
  --repo <owner/repo>    Override GitHub repository for release downloads
  --apply-system-update  Non-interactively sync dependencies, udev/Polkit/systemd rules & updater
  --uninstall            Disable kiosk mode, remove systemd/PAM/Polkit/udev files, restore tty1
  -h, --help             Show this help message

Environment variables:
  DOCKED_REPO            GitHub repository (default: ingmardb/docked)
  DOCKED_VERSION         Release tag (e.g. v0.4.2) or 'latest' (default: latest)
EOF
}

log() {
    printf '[docked] %s\n' "$*"
}

die() {
    printf '[docked] ERROR: %s\n' "$*" >&2
    exit 1
}

validate_username() {
    local user="$1"
    [[ -n "${user}" ]] || die "Username cannot be empty."
    [[ "${user}" != "root" ]] || die "Refusing to run Docked kiosk as 'root'. Specify a regular user with --user."
    [[ "${#user}" -le 32 ]] || die "Username '${user}' exceeds 32 characters."
    if [[ ! "${user}" =~ ^[a-z_][a-z0-9_-]*$ ]]; then
        die "Invalid username '${user}' (must match ^[a-z_][a-z0-9_-]*$)."
    fi
}

validate_repo() {
    local repo="$1"
    if [[ ! "${repo}" =~ ^[A-Za-z0-9._-]+/[A-Za-z0-9._-]+$ ]]; then
        die "Invalid GitHub repository '${repo}' (expected owner/repo)."
    fi
}

validate_release_tag() {
    local tag="$1"
    if [[ "${tag}" != "latest" && ! "${tag}" =~ ^v[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
        die "Invalid release tag '${tag}' (expected 'latest' or vMAJOR.MINOR.PATCH)."
    fi
}

parse_args() {
    while [[ $# -gt 0 ]]; do
        case "$1" in
            --user)
                [[ $# -ge 2 ]] || die "--user requires a username"
                KIOSK_USER="$2"
                USER_EXPLICIT=1
                shift 2
                ;;
            --binary)
                [[ $# -ge 2 ]] || die "--binary requires a file path"
                BINARY_PATH="$2"
                shift 2
                ;;
            --repo)
                [[ $# -ge 2 ]] || die "--repo requires owner/repo"
                REPO="$2"
                shift 2
                ;;
            --apply-system-update)
                DO_SYSTEM_UPDATE=1
                shift
                ;;
            --uninstall)
                DO_UNINSTALL=1
                shift
                ;;
            -h|--help)
                usage
                exit 0
                ;;
            *)
                die "Unknown option: $1 (use --help)"
                ;;
        esac
    done

    validate_repo "${REPO}"
    validate_release_tag "${RELEASE_TAG}"
}

require_root() {
    if [[ "${EUID}" -ne 0 ]]; then
        die "This script must be run as root (try: sudo $0 $*)"
    fi
}

resolve_kiosk_user() {
    if [[ "${USER_EXPLICIT}" -eq 1 ]]; then
        validate_username "${KIOSK_USER}"
        if ! id -u "${KIOSK_USER}" >/dev/null 2>&1; then
            die "User '${KIOSK_USER}' does not exist. Create the account first or pass an existing username."
        fi
        return
    fi

    if [[ -n "${SUDO_USER:-}" && "${SUDO_USER}" != "root" ]]; then
        KIOSK_USER="${SUDO_USER}"
        validate_username "${KIOSK_USER}"
        if ! id -u "${KIOSK_USER}" >/dev/null 2>&1; then
            die "SUDO_USER '${KIOSK_USER}' does not exist."
        fi
    else
        KIOSK_USER="kiosk"
        validate_username "${KIOSK_USER}"
        if ! id -u "${KIOSK_USER}" >/dev/null 2>&1; then
            log "Creating dedicated kiosk user '${KIOSK_USER}'..."
            useradd -m -s /bin/bash "${KIOSK_USER}"
        fi
    fi
}

cleanup_legacy_install() {
    # Remove stale files from pre-rename installations cleanly on upgrade or uninstall.
    rm -f \
        /usr/local/bin/game-launcher \
        /usr/local/libexec/game-launcher-update \
        /usr/local/libexec/game-launcher-ssh \
        /etc/sudoers.d/game-launcher-update \
        /etc/sudoers.d/game-launcher-ssh \
        /etc/polkit-1/rules.d/50-game-launcher.rules \
        /etc/udev/rules.d/90-game-launcher-backlight.rules \
        /etc/udev/rules.d/90-game-launcher-controllers.rules \
        /etc/systemd/logind.conf.d/90-game-launcher-power.conf \
        /etc/NetworkManager/conf.d/90-game-launcher-managed.conf \
        /etc/modprobe.d/90-game-launcher-bt.conf
}

uninstall_kiosk() {
    log "Uninstalling Docked kiosk configuration..."

    local had_bt_modprobe=0
    [[ -f "${BT_MODPROBE_CONF}" ]] && had_bt_modprobe=1

    systemctl disable --now cage@tty1.service 2>/dev/null || true
    rm -f "${CAGE_SERVICE}" "${CAGE_PAM}" "${POLKIT_RULE}" "${UDEV_RULE}" \
        "${CONTROLLER_UDEV_RULE}" "${UPDATE_HELPER}" "${UPDATE_SUDOERS}" \
        "${SSH_HELPER}" "${SSH_SUDOERS}" "${LOGIND_CONF}" "${NM_MANAGED_CONF}" \
        "${BT_MODPROBE_CONF}" "${BIN_DEST}"
    cleanup_legacy_install

    if [[ "${had_bt_modprobe}" -eq 1 ]] && command -v update-initramfs >/dev/null 2>&1; then
        update-initramfs -u 2>/dev/null || true
    fi

    systemctl daemon-reload
    udevadm control --reload-rules 2>/dev/null || true
    systemctl enable getty@tty1.service 2>/dev/null || true

    log "Uninstall complete. Standard getty@tty1.service has been restored."
    log "User config (~/.config/docked) and addons (~/.local/share/docked) were preserved."
}

is_pkg_installed() {
    dpkg-query -W -f='${Status}\n' "$1" 2>/dev/null | grep -qx "install ok installed"
}

install_dependencies() {
    export DEBIAN_FRONTEND=noninteractive

    # Remove any stale Moonlight Cloudsmith list on x86_64 before apt-get update (Cloudsmith repo is ARM-only).
    case "$(uname -m)" in
        x86_64|amd64)
            rm -f /etc/apt/sources.list.d/moonlight-game-streaming-moonlight-qt.list
            ;;
    esac

    local required_pkgs=(
        cage
        seatd
        network-manager
        wpasupplicant
        iw
        bluez
        pipewire
        pipewire-pulse
        pipewire-alsa
        wireplumber
        alsa-ucm-conf
        wlr-randr
        brightnessctl
        git
        curl
        ca-certificates
        libgl1-mesa-dri
        libegl1
        libgles2
        libxkbcommon0
        libwayland-client0
        libwayland-egl1
        libwayland-cursor0
        libxfixes3
        libva-x11-2
        libfontconfig1
        libopengl0
        libharfbuzz0b
    )
    local optional_pkgs=(
        alsa-utils
        firmware-sof-signed
        firmware-intel-sound
        mesa-va-drivers
        va-driver-all
        cec-utils
        v4l-utils
        xcursor-themes
    )

    if [[ "${DO_SYSTEM_UPDATE}" -eq 1 ]]; then
        local missing=()
        local pkg
        for pkg in "${required_pkgs[@]}"; do
            if ! is_pkg_installed "${pkg}"; then
                missing+=("${pkg}")
            fi
        done
        if ! is_pkg_installed polkitd && ! is_pkg_installed policykit-1; then
            missing+=(polkitd)
        fi
        for pkg in "${optional_pkgs[@]}"; do
            if ! is_pkg_installed "${pkg}" && apt-cache show "${pkg}" >/dev/null 2>&1; then
                missing+=("${pkg}")
            fi
        done
        if [[ ${#missing[@]} -eq 0 ]]; then
            log "All runtime dependencies are already installed."
            return
        fi
        log "Installing newly required runtime dependencies: ${missing[*]}..."
        apt-get update
        local install_list=()
        for pkg in "${missing[@]}"; do
            if [[ "${pkg}" == "polkitd" ]]; then
                if apt-cache show polkitd >/dev/null 2>&1; then
                    install_list+=(polkitd)
                elif apt-cache show policykit-1 >/dev/null 2>&1; then
                    install_list+=(policykit-1)
                fi
            else
                install_list+=("${pkg}")
            fi
        done
        if [[ ${#install_list[@]} -gt 0 ]]; then
            apt-get install -y --no-install-recommends "${install_list[@]}"
        fi
        return
    fi

    log "Updating apt package index and installing minimal runtime dependencies..."
    apt-get update

    local pkgs=("${required_pkgs[@]}")

    if apt-cache show polkitd >/dev/null 2>&1; then
        pkgs+=(polkitd)
    elif apt-cache show policykit-1 >/dev/null 2>&1; then
        pkgs+=(policykit-1)
    fi

    local opt_pkg
    for opt_pkg in "${optional_pkgs[@]}"; do
        if apt-cache show "${opt_pkg}" >/dev/null 2>&1; then
            pkgs+=("${opt_pkg}")
        fi
    done

    apt-get install -y --no-install-recommends "${pkgs[@]}"
}

install_moonlight() {
    local arch
    arch="$(uname -m)"
    case "${arch}" in
        aarch64|arm64|armv7l)
            install_moonlight_arm
            ;;
        x86_64|amd64)
            install_moonlight_x86_64
            ;;
        *)
            die "Unsupported architecture '${arch}' for automatic Moonlight installation. Install Moonlight Qt manually."
            ;;
    esac
}

install_moonlight_arm() {
    if dpkg -s moonlight-qt >/dev/null 2>&1; then
        log "moonlight-qt is already installed."
        return
    fi

    log "Adding official Moonlight Qt Cloudsmith repository and installing moonlight-qt..."
    curl -1sLf 'https://dl.cloudsmith.io/public/moonlight-game-streaming/moonlight-qt/setup.deb.sh' | bash
    apt-get install -y --no-install-recommends moonlight-qt
}

install_moonlight_x86_64() {
    rm -f /etc/apt/sources.list.d/moonlight-game-streaming-moonlight-qt.list

    if [[ -x /opt/moonlight/AppRun && -L /usr/local/bin/moonlight ]]; then
        log "Moonlight Qt AppImage is already installed in /opt/moonlight."
        return
    fi

    log "Fetching latest Moonlight Qt x86_64 AppImage release URL..."
    local api_url="https://api.github.com/repos/moonlight-stream/moonlight-qt/releases/latest"
    local appimage_url
    appimage_url="$(
        curl -fsSL --retry 3 -H 'Accept: application/vnd.github+json' "${api_url}" \
            | grep -Eo 'https://[^"]+Moonlight-[^"]*-x86_64\.AppImage' \
            | head -n 1 || true
    )"
    [[ -n "${appimage_url}" ]] || die "Could not find Moonlight-*-x86_64.AppImage in GitHub Releases API response."

    local tmp_dir appimage_file
    tmp_dir="$(mktemp -d)"
    CLEANUP_DIRS+=("${tmp_dir}")
    appimage_file="${tmp_dir}/moonlight-x86_64.AppImage"

    log "Downloading ${appimage_url}..."
    curl -fSL --retry 3 -o "${appimage_file}" "${appimage_url}"
    chmod +x "${appimage_file}"

    log "Extracting Moonlight AppImage into /opt/moonlight..."
    (
        cd "${tmp_dir}"
        "${appimage_file}" --appimage-extract >/dev/null
    )
    [[ -d "${tmp_dir}/squashfs-root" && -f "${tmp_dir}/squashfs-root/AppRun" ]] \
        || die "Moonlight AppImage extraction failed (missing squashfs-root/AppRun)."

    rm -rf /opt/moonlight
    mkdir -p /opt
    mv "${tmp_dir}/squashfs-root" /opt/moonlight
    chmod -R a+rX /opt/moonlight
    chmod 0755 /opt/moonlight /opt/moonlight/AppRun
    ln -sfn /opt/moonlight/AppRun /usr/local/bin/moonlight
    rm -rf "${tmp_dir}"

    log "Installed Moonlight Qt to /opt/moonlight and linked /usr/local/bin/moonlight."
}

install_binary() {
    if [[ -n "${BINARY_PATH}" ]]; then
        [[ -f "${BINARY_PATH}" ]] || die "Specified binary not found: ${BINARY_PATH}"
        log "Installing prebuilt binary from ${BINARY_PATH} to ${BIN_DEST}..."
        install -o root -g root -m 0755 "${BINARY_PATH}" "${BIN_DEST}"
        INSTALLED_VERSION="custom (${BINARY_PATH})"
        return
    fi

    local script_dir=""
    if [[ -n "${BASH_SOURCE[0]:-}" && -f "${BASH_SOURCE[0]}" ]]; then
        script_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
    fi

    if [[ -n "${script_dir}" && -f "${script_dir}/../Cargo.toml" ]]; then
        local repo_root
        repo_root="$(cd "${script_dir}/.." && pwd)"
        local user_home
        user_home="$(getent passwd "${KIOSK_USER}" | cut -d: -f6)"
        local cargo_bin=""

        if command -v cargo >/dev/null 2>&1; then
            cargo_bin="$(command -v cargo)"
        elif [[ -x "${user_home}/.cargo/bin/cargo" ]]; then
            cargo_bin="${user_home}/.cargo/bin/cargo"
        fi

        if [[ -n "${cargo_bin}" ]]; then
            log "Building docked from local checkout (${repo_root})..."
            sudo -u "${KIOSK_USER}" env "PATH=$(dirname "${cargo_bin}"):${PATH}" \
                "${cargo_bin}" build --manifest-path "${repo_root}/Cargo.toml" --release --no-default-features
            install -o root -g root -m 0755 "${repo_root}/target/release/docked" "${BIN_DEST}"
            local cargo_ver
            cargo_ver="$(sed -nE 's/^version[[:space:]]*=[[:space:]]*"([^"]+)".*/\1/p' "${repo_root}/Cargo.toml" | head -n 1 || true)"
            INSTALLED_VERSION="${cargo_ver:+v${cargo_ver}}"
            INSTALLED_VERSION="${INSTALLED_VERSION:-local build}"
            return
        fi
    fi

    download_release_binary
}

resolve_latest_release_tag() {
    local effective_url tag
    effective_url="$(curl -fsSLI -o /dev/null -w '%{url_effective}' "https://github.com/${REPO}/releases/latest" 2>/dev/null || true)"
    tag="${effective_url##*/}"
    if [[ "${tag}" =~ ^v[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
        printf '%s' "${tag}"
    else
        printf 'latest'
    fi
}

download_release_binary() {
    local arch asset base_url tmp_dir expected_line
    arch="$(uname -m)"
    case "${arch}" in
        x86_64|amd64)
            asset="docked-x86_64-linux.tar.gz"
            ;;
        aarch64|arm64)
            asset="docked-aarch64-linux.tar.gz"
            ;;
        *)
            die "No prebuilt release asset for architecture '${arch}'. Build with 'cargo build --release' and pass --binary."
            ;;
    esac

    if [[ "${RELEASE_TAG}" == "latest" ]]; then
        INSTALLED_VERSION="$(resolve_latest_release_tag)"
        base_url="https://github.com/${REPO}/releases/latest/download"
    else
        INSTALLED_VERSION="${RELEASE_TAG}"
        base_url="https://github.com/${REPO}/releases/download/${RELEASE_TAG}"
    fi

    tmp_dir="$(mktemp -d)"
    CLEANUP_DIRS+=("${tmp_dir}")

    log "Downloading ${asset} from ${REPO} (${INSTALLED_VERSION})..."
    if ! curl -fSL --retry 3 -o "${tmp_dir}/${asset}" "${base_url}/${asset}"; then
        die "Failed to download ${base_url}/${asset}."
    fi
    if ! curl -fSL --retry 3 -o "${tmp_dir}/SHA256SUMS.txt" "${base_url}/SHA256SUMS.txt"; then
        die "Failed to download ${base_url}/SHA256SUMS.txt for checksum verification."
    fi

    expected_line="$(grep -E "[[:space:]]\*?${asset}\$" "${tmp_dir}/SHA256SUMS.txt" | head -n 1 || true)"
    [[ -n "${expected_line}" ]] || die "Asset ${asset} not found in SHA256SUMS.txt."
    (
        cd "${tmp_dir}"
        printf '%s\n' "${expected_line}" | sha256sum -c - >/dev/null
    ) || die "SHA-256 verification failed for ${asset}."

    tar -xzf "${tmp_dir}/${asset}" -C "${tmp_dir}"
    [[ -f "${tmp_dir}/docked" ]] || die "Archive ${asset} did not contain 'docked'"
    install -o root -g root -m 0755 "${tmp_dir}/docked" "${BIN_DEST}"
    rm -rf "${tmp_dir}"
}

configure_permissions() {
    log "Configuring hardware groups, Polkit rules, and udev rules for '${KIOSK_USER}'..."
    for grp in input video render audio netdev bluetooth seat; do
        if getent group "${grp}" >/dev/null 2>&1; then
            usermod -aG "${grp}" "${KIOSK_USER}"
        fi
    done

    mkdir -p /etc/polkit-1/rules.d
    cat > "${POLKIT_RULE}" <<EOF
// Allow '${KIOSK_USER}' to manage NetworkManager, BlueZ, locale/timezone, and systemd power actions without a password.
polkit.addRule(function(action, subject) {
    if (subject.user !== "${KIOSK_USER}") {
        return;
    }
    var id = action.id;
    if (
        id.indexOf("org.freedesktop.NetworkManager.") === 0 ||
        id.indexOf("org.bluez.") === 0 ||
        id.indexOf("org.freedesktop.login1.power-off") === 0 ||
        id.indexOf("org.freedesktop.login1.reboot") === 0 ||
        id.indexOf("org.freedesktop.login1.suspend") === 0 ||
        id.indexOf("org.freedesktop.login1.inhibit-block-idle") === 0 ||
        id.indexOf("org.freedesktop.login1.inhibit-block-handle-lid-switch") === 0 ||
        id.indexOf("org.freedesktop.timedate1.set-timezone") === 0 ||
        id.indexOf("org.freedesktop.locale1.set-locale") === 0
    ) {
        return polkit.Result.YES;
    }
});
EOF
    chown root:root "${POLKIT_RULE}"
    chmod 0644 "${POLKIT_RULE}"

    mkdir -p /etc/udev/rules.d
    cat > "${UDEV_RULE}" <<'EOF'
# Allow members of the 'video' group to adjust laptop backlight via brightnessctl.
ACTION=="add", SUBSYSTEM=="backlight", RUN+="/bin/chgrp video /sys/class/backlight/%k/brightness", RUN+="/bin/chmod g+w /sys/class/backlight/%k/brightness"
EOF
    chown root:root "${UDEV_RULE}"
    chmod 0644 "${UDEV_RULE}"

    cat > "${CONTROLLER_UDEV_RULE}" <<'EOF'
# Grant 'input' group access to uhid and Sony/Microsoft/Nintendo gamepads (USB & Bluetooth).
KERNEL=="uhid", GROUP="input", MODE="0660"
SUBSYSTEM=="input", ATTRS{idVendor}=="054c", GROUP="input", MODE="0660"
SUBSYSTEM=="input", ATTRS{idVendor}=="045e", GROUP="input", MODE="0660"
SUBSYSTEM=="input", ATTRS{idVendor}=="057e", GROUP="input", MODE="0660"
SUBSYSTEM=="input", KERNELS=="0005:054C:*", GROUP="input", MODE="0660"
SUBSYSTEM=="input", KERNELS=="0003:054C:*", GROUP="input", MODE="0660"
SUBSYSTEM=="input", KERNELS=="0005:045E:*", GROUP="input", MODE="0660"
SUBSYSTEM=="input", KERNELS=="0005:057E:*", GROUP="input", MODE="0660"
SUBSYSTEM=="hidraw", ATTRS{idVendor}=="054c", GROUP="input", MODE="0660"
SUBSYSTEM=="hidraw", ATTRS{idVendor}=="045e", GROUP="input", MODE="0660"
SUBSYSTEM=="hidraw", ATTRS{idVendor}=="057e", GROUP="input", MODE="0660"
SUBSYSTEM=="hidraw", KERNELS=="0005:054C:*", GROUP="input", MODE="0660"
SUBSYSTEM=="hidraw", KERNELS=="0005:045E:*", GROUP="input", MODE="0660"
SUBSYSTEM=="hidraw", KERNELS=="0005:057E:*", GROUP="input", MODE="0660"
# Allow 'video' group members to access HDMI-CEC adapters (/dev/cec*).
KERNEL=="cec[0-9]*", GROUP="video", MODE="0660"
# Allow 'input' group members to set DualSense / DualShock RGB lightbar colors via sysfs.
ACTION=="add|change", SUBSYSTEM=="leds", KERNELS=="0005:054[cC]:*", RUN+="/bin/sh -c 'chgrp input /sys%p/brightness /sys%p/multi_intensity 2>/dev/null; chmod g+w /sys%p/brightness /sys%p/multi_intensity 2>/dev/null; true'"
ACTION=="add|change", SUBSYSTEM=="leds", KERNELS=="0003:054[cC]:*", RUN+="/bin/sh -c 'chgrp input /sys%p/brightness /sys%p/multi_intensity 2>/dev/null; chmod g+w /sys%p/brightness /sys%p/multi_intensity 2>/dev/null; true'"
ACTION=="add|change", SUBSYSTEM=="leds", KERNEL=="*rgb:indicator", RUN+="/bin/sh -c 'chgrp input /sys%p/brightness /sys%p/multi_intensity 2>/dev/null; chmod g+w /sys%p/brightness /sys%p/multi_intensity 2>/dev/null; true'"
ACTION=="add|change", SUBSYSTEM=="leds", ATTRS{idVendor}=="054c", RUN+="/bin/sh -c 'chgrp input /sys%p/brightness /sys%p/multi_intensity 2>/dev/null; chmod g+w /sys%p/brightness /sys%p/multi_intensity 2>/dev/null; true'"
EOF
    chown root:root "${CONTROLLER_UDEV_RULE}"
    chmod 0644 "${CONTROLLER_UDEV_RULE}"

    udevadm control --reload-rules 2>/dev/null || true
    udevadm trigger --subsystem-match=backlight --subsystem-match=input --subsystem-match=hidraw --subsystem-match=cec --subsystem-match=leds 2>/dev/null || true

    # Immediately grant LED write permissions to any already-connected DualSense / DualShock pads.
    local led_dir
    for led_dir in /sys/class/leds/*rgb:indicator /sys/class/leds/*054[cC]*:*; do
        [[ -d "${led_dir}" ]] || continue
        chgrp input "${led_dir}/brightness" "${led_dir}/multi_intensity" 2>/dev/null || true
        chmod g+w "${led_dir}/brightness" "${led_dir}/multi_intensity" 2>/dev/null || true
    done
}

configure_network_manager() {
    log "Ensuring NetworkManager manages Wi-Fi interfaces..."
    mkdir -p /etc/NetworkManager/conf.d /etc/NetworkManager/system-connections

    local nm_changed=0
    local desired_conf
    desired_conf="$(printf '# Allow NetworkManager to manage interfaces configured during Debian installation.\n[ifupdown]\nmanaged=true\n')"
    if [[ ! -f "${NM_MANAGED_CONF}" ]] || [[ "$(cat "${NM_MANAGED_CONF}" 2>/dev/null || true)" != "${desired_conf}" ]]; then
        printf '%s\n' "${desired_conf}" > "${NM_MANAGED_CONF}"
        chown root:root "${NM_MANAGED_CONF}"
        chmod 0644 "${NM_MANAGED_CONF}"
        nm_changed=1
    fi

    # Debian netinst writes Wi-Fi credentials into /etc/network/interfaces (ifupdown), which causes
    # NetworkManager to mark the adapter 'unmanaged' and return empty results from `nmcli dev wifi list`.
    # Migrate any active `iface wl*` stanza safely into a NetworkManager keyfile before handing control over.
    local migrated_ifaces=()
    if [[ -f /etc/network/interfaces ]] && grep -Eq '^[[:space:]]*iface[[:space:]]+wl[a-zA-Z0-9_-]*[[:space:]]+' /etc/network/interfaces; then
        log "Migrating Debian /etc/network/interfaces Wi-Fi configuration to NetworkManager..."
        if [[ ! -f /etc/network/interfaces.pre-docked.bak ]]; then
            cp -a /etc/network/interfaces /etc/network/interfaces.pre-docked.bak
        fi

        local cur_iface="" cur_ssid="" cur_psk="" line trimmed val
        flush_migrated_wifi() {
            if [[ -n "${cur_iface}" ]]; then
                migrated_ifaces+=("${cur_iface}")
            fi
            if [[ -n "${cur_ssid}" ]]; then
                local existing_match=0 conn_file
                for conn_file in /etc/NetworkManager/system-connections/*.nmconnection; do
                    [[ -f "${conn_file}" ]] || continue
                    if grep -Fqx "ssid=${cur_ssid}" "${conn_file}" 2>/dev/null; then
                        existing_match=1
                        break
                    fi
                done
                if [[ "${existing_match}" -eq 0 ]]; then
                    local safe_name
                    safe_name="$(printf '%s' "${cur_ssid}" | tr -cs 'A-Za-z0-9._-' '_')"
                    local dest="/etc/NetworkManager/system-connections/docked-migrated-${safe_name}.nmconnection"
                    {
                        printf '[connection]\n'
                        printf 'id=%s\n' "${cur_ssid}"
                        printf 'type=wifi\n'
                        printf 'autoconnect=true\n\n'
                        printf '[wifi]\n'
                        printf 'mode=infrastructure\n'
                        printf 'ssid=%s\n\n' "${cur_ssid}"
                        if [[ -n "${cur_psk}" ]]; then
                            printf '[wifi-security]\n'
                            printf 'key-mgmt=wpa-psk\n'
                            printf 'psk=%s\n\n' "${cur_psk}"
                        fi
                        printf '[ipv4]\nmethod=auto\n\n[ipv6]\nmethod=auto\n'
                    } > "${dest}"
                    chown root:root "${dest}"
                    chmod 0600 "${dest}"
                fi
            fi
            cur_iface=""
            cur_ssid=""
            cur_psk=""
        }

        local in_wifi_stanza=0
        local tmp_ifaces
        tmp_ifaces="$(mktemp)"
        while IFS= read -r line || [[ -n "${line}" ]]; do
            trimmed="${line#"${line%%[![:space:]]*}"}"
            if [[ "${trimmed}" =~ ^(auto|allow-hotplug)[[:space:]]+(wl[a-zA-Z0-9_-]*)$ ]]; then
                printf '# [migrated to NetworkManager by docked] %s\n' "${line}" >> "${tmp_ifaces}"
                continue
            fi
            if [[ "${trimmed}" =~ ^iface[[:space:]]+(wl[a-zA-Z0-9_-]*)[[:space:]]+ ]]; then
                flush_migrated_wifi
                cur_iface="${BASH_REMATCH[1]}"
                in_wifi_stanza=1
                printf '# [migrated to NetworkManager by docked] %s\n' "${line}" >> "${tmp_ifaces}"
                continue
            fi
            if [[ "${in_wifi_stanza}" -eq 1 ]]; then
                if [[ -z "${trimmed}" || "${trimmed}" == \#* ]]; then
                    printf '%s\n' "${line}" >> "${tmp_ifaces}"
                    continue
                fi
                if [[ "${line}" =~ ^[[:space:]]+ ]]; then
                    if [[ "${trimmed}" =~ ^wpa-ssid[[:space:]]+(.+)$ ]]; then
                        val="${BASH_REMATCH[1]}"
                        val="${val%\"}"; val="${val#\"}"
                        cur_ssid="${val}"
                    elif [[ "${trimmed}" =~ ^wpa-psk[[:space:]]+(.+)$ ]]; then
                        val="${BASH_REMATCH[1]}"
                        val="${val%\"}"; val="${val#\"}"
                        cur_psk="${val}"
                    fi
                    printf '# [migrated to NetworkManager by docked] %s\n' "${line}" >> "${tmp_ifaces}"
                    continue
                else
                    flush_migrated_wifi
                    in_wifi_stanza=0
                fi
            fi
            printf '%s\n' "${line}" >> "${tmp_ifaces}"
        done < /etc/network/interfaces
        flush_migrated_wifi

        mv -f "${tmp_ifaces}" /etc/network/interfaces
        chmod 0644 /etc/network/interfaces
        nm_changed=1

        if [[ ${#migrated_ifaces[@]} -gt 0 ]]; then
            local iface
            for iface in "${migrated_ifaces[@]}"; do
                ifdown "${iface}" 2>/dev/null || true
                pkill -f "wpa_supplicant.*${iface}" 2>/dev/null || true
            done
        fi
    fi

    if [[ "${nm_changed}" -eq 1 ]]; then
        systemctl restart NetworkManager.service 2>/dev/null || true
    fi
}

ensure_ini_key() {
    local file="$1"
    local section="$2"
    local key="$3"
    local value="$4"

    mkdir -p "$(dirname "${file}")"
    if [[ ! -f "${file}" ]]; then
        printf '[%s]\n%s = %s\n' "${section}" "${key}" "${value}" > "${file}"
        return
    fi

    if grep -Eq "^[[:space:]]*#?[[:space:]]*${key}[[:space:]]*=" "${file}"; then
        sed -i -E "s|^[[:space:]]*#?[[:space:]]*${key}[[:space:]]*=.*|${key} = ${value}|" "${file}"
    elif grep -Eq "^[[:space:]]*\\[${section}\\][[:space:]]*$" "${file}"; then
        sed -i -E "/^[[:space:]]*\\[${section}\\][[:space:]]*$/a ${key} = ${value}" "${file}"
    else
        printf '\n[%s]\n%s = %s\n' "${section}" "${key}" "${value}" >> "${file}"
    fi
}

configure_bluetooth_controllers() {
    log "Configuring BlueZ (/etc/bluetooth/input.conf and /etc/bluetooth/main.conf) for gamepads..."
    local before_sig after_sig
    before_sig="$(sha256sum /etc/bluetooth/input.conf /etc/bluetooth/main.conf 2>/dev/null || true)"
    ensure_ini_key "/etc/bluetooth/input.conf" "General" "UserspaceHID" "true"
    ensure_ini_key "/etc/bluetooth/input.conf" "General" "ClassicBondedOnly" "false"
    ensure_ini_key "/etc/bluetooth/main.conf" "General" "FastConnectable" "true"
    ensure_ini_key "/etc/bluetooth/main.conf" "Policy" "AutoEnable" "true"
    after_sig="$(sha256sum /etc/bluetooth/input.conf /etc/bluetooth/main.conf 2>/dev/null || true)"
    if [[ "${before_sig}" != "${after_sig}" ]]; then
        systemctl restart bluetooth.service 2>/dev/null || true
    fi

    # Disable USB Bluetooth autosuspend so internal laptop/Chromebook BT chips do not go to sleep
    # overnight and ignore incoming controller connections.
    mkdir -p /etc/modprobe.d
    local desired_bt_modprobe
    desired_bt_modprobe="$(printf '# Prevent internal USB Bluetooth chips from autosuspending and ignoring incoming controller connections.\noptions btusb enable_autosuspend=0\n')"
    if [[ ! -f "${BT_MODPROBE_CONF}" ]] || [[ "$(cat "${BT_MODPROBE_CONF}" 2>/dev/null || true)" != "${desired_bt_modprobe}" ]]; then
        log "Disabling USB Bluetooth autosuspend (${BT_MODPROBE_CONF})..."
        printf '%s\n' "${desired_bt_modprobe}" > "${BT_MODPROBE_CONF}"
        chown root:root "${BT_MODPROBE_CONF}"
        chmod 0644 "${BT_MODPROBE_CONF}"
        if command -v update-initramfs >/dev/null 2>&1; then
            log "Updating initramfs for btusb autosuspend setting..."
            update-initramfs -u || true
        fi
    fi
    if [[ -w /sys/module/btusb/parameters/enable_autosuspend ]]; then
        printf 'N\n' > /sys/module/btusb/parameters/enable_autosuspend 2>/dev/null || true
    fi
}

configure_self_updater() {
    log "Installing root-safe self-update helper (${UPDATE_HELPER}) and sudoers rule..."
    mkdir -p /usr/local/libexec

    cat > "${UPDATE_HELPER}.new" <<EOF
#!/usr/bin/env bash
set -euo pipefail

# Root-owned self-updater helper for Docked.
# Strictly validates the release tag, verifies SHA-256 checksums before extraction,
# atomically replaces /usr/local/bin/docked, and applies verified system updates.

REPO="${REPO}"
BIN_DEST="${BIN_DEST}"
KIOSK_USER="${KIOSK_USER}"
TMP_DIR=""

cleanup() {
    [[ -n "\${TMP_DIR}" ]] && rm -rf "\${TMP_DIR}"
}
trap cleanup EXIT

TAG="\${1:-}"
if [[ ! "\${TAG}" =~ ^v[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
    echo "Invalid release tag: \${TAG}" >&2
    exit 2
fi

ARCH="\$(uname -m)"
case "\${ARCH}" in
    x86_64|amd64)
        ASSET="docked-x86_64-linux.tar.gz"
        ;;
    aarch64|arm64)
        ASSET="docked-aarch64-linux.tar.gz"
        ;;
    *)
        echo "Unsupported architecture: \${ARCH}" >&2
        exit 3
        ;;
esac

BASE_URL="https://github.com/\${REPO}/releases/download/\${TAG}"
TMP_DIR="\$(mktemp -d)"

echo "STAGE:DOWNLOADING"
curl -fsSL --retry 3 -o "\${TMP_DIR}/\${ASSET}" "\${BASE_URL}/\${ASSET}"
curl -fsSL --retry 3 -o "\${TMP_DIR}/SHA256SUMS.txt" "\${BASE_URL}/SHA256SUMS.txt"

echo "STAGE:VERIFYING"
EXPECTED_LINE="\$(grep -E "[[:space:]]\*?\${ASSET}\$" "\${TMP_DIR}/SHA256SUMS.txt" | head -n 1 || true)"
if [[ -z "\${EXPECTED_LINE}" ]]; then
    echo "Asset \${ASSET} not found in SHA256SUMS.txt" >&2
    exit 4
fi
(
    cd "\${TMP_DIR}"
    printf '%s\n' "\${EXPECTED_LINE}" | sha256sum -c - >/dev/null
)

echo "STAGE:INSTALLING"
tar -xzf "\${TMP_DIR}/\${ASSET}" -C "\${TMP_DIR}"
if [[ ! -f "\${TMP_DIR}/docked" ]]; then
    echo "Archive did not contain docked binary" >&2
    exit 5
fi
install -o root -g root -m 0755 "\${TMP_DIR}/docked" "\${BIN_DEST}.new"
mv -f "\${BIN_DEST}.new" "\${BIN_DEST}"

if [[ -f "\${TMP_DIR}/install.sh" ]]; then
    echo "STAGE:UPDATING_SYSTEM"
    bash "\${TMP_DIR}/install.sh" --apply-system-update --user "\${KIOSK_USER}" --repo "\${REPO}" >/dev/null
fi

echo "STAGE:INSTALLED"
# Do not force-kill or restart the running launcher here; the UI prompts the user to restart.
EOF
    chown root:root "${UPDATE_HELPER}.new"
    chmod 0755 "${UPDATE_HELPER}.new"
    mv -f "${UPDATE_HELPER}.new" "${UPDATE_HELPER}"

    mkdir -p /etc/sudoers.d
    printf '%s ALL=(root) NOPASSWD: %s\n' "${KIOSK_USER}" "${UPDATE_HELPER}" > "${UPDATE_SUDOERS}.new"
    chown root:root "${UPDATE_SUDOERS}.new"
    chmod 0440 "${UPDATE_SUDOERS}.new"
    if command -v visudo >/dev/null 2>&1; then
        visudo -cf "${UPDATE_SUDOERS}.new" >/dev/null
    fi
    mv -f "${UPDATE_SUDOERS}.new" "${UPDATE_SUDOERS}"
}

configure_ssh_helper() {
    log "Installing root-safe SSH toggle/install helper (${SSH_HELPER}) and sudoers rule..."
    mkdir -p /usr/local/libexec

    cat > "${SSH_HELPER}.new" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail

# Root-owned SSH helper for Docked (strictly accepts only 'enable' or 'disable').
ACTION="${1:-}"
case "${ACTION}" in
    enable)
        export DEBIAN_FRONTEND=noninteractive
        if ! command -v sshd >/dev/null 2>&1 && [[ ! -x /usr/sbin/sshd ]]; then
            apt-get update
            apt-get install -y --no-install-recommends openssh-server
        fi
        if systemctl list-unit-files ssh.service 2>/dev/null | grep -q '^ssh\.service'; then
            systemctl enable --now ssh.service
        else
            systemctl enable --now sshd.service
        fi
        ;;
    disable)
        systemctl disable --now ssh.service 2>/dev/null || true
        systemctl disable --now sshd.service 2>/dev/null || true
        ;;
    *)
        echo "Invalid SSH action: ${ACTION}" >&2
        exit 2
        ;;
esac
EOF
    chown root:root "${SSH_HELPER}.new"
    chmod 0755 "${SSH_HELPER}.new"
    mv -f "${SSH_HELPER}.new" "${SSH_HELPER}"

    mkdir -p /etc/sudoers.d
    printf '%s ALL=(root) NOPASSWD: %s\n' "${KIOSK_USER}" "${SSH_HELPER}" > "${SSH_SUDOERS}.new"
    chown root:root "${SSH_SUDOERS}.new"
    chmod 0440 "${SSH_SUDOERS}.new"
    if command -v visudo >/dev/null 2>&1; then
        visudo -cf "${SSH_SUDOERS}.new" >/dev/null
    fi
    mv -f "${SSH_SUDOERS}.new" "${SSH_SUDOERS}"
}

configure_power_policy() {
    log "Configuring logind kiosk power baseline (${LOGIND_CONF}) without masking sleep targets..."
    mkdir -p /etc/systemd/logind.conf.d
    cat > "${LOGIND_CONF}" <<'EOF'
# Docked kiosk baseline: never auto-sleep or sleep on lid close by default.
# Manual Power -> Suspend remains unmasked and runtime systemd-inhibit handles user overrides.
[Login]
IdleAction=ignore
HandleLidSwitch=ignore
HandleLidSwitchExternalPower=ignore
HandleLidSwitchDocked=ignore
EOF
    chown root:root "${LOGIND_CONF}"
    chmod 0644 "${LOGIND_CONF}"
}

configure_services() {
    log "Enabling NetworkManager, Bluetooth, PipeWire, and WirePlumber..."
    systemctl enable --now NetworkManager.service 2>/dev/null || true
    systemctl enable --now bluetooth.service 2>/dev/null || true
    systemctl enable --now seatd.service 2>/dev/null || true

    loginctl enable-linger "${KIOSK_USER}" 2>/dev/null || true
    systemctl --global enable pipewire.socket pipewire-pulse.socket wireplumber.service 2>/dev/null || true

    # Warn if another user with systemd linger enabled is also in the 'audio' group, because
    # competing PipeWire/WirePlumber user sessions can race for ALSA playback hardware at boot.
    if [[ -d /var/lib/systemd/linger ]]; then
        local linger_entry other_user
        for linger_entry in /var/lib/systemd/linger/*; do
            [[ -f "${linger_entry}" ]] || continue
            other_user="$(basename "${linger_entry}")"
            [[ "${other_user}" == "${KIOSK_USER}" ]] && continue
            if id -nG "${other_user}" 2>/dev/null | tr ' ' '\n' | grep -qx 'audio'; then
                log "WARNING: User '${other_user}' also has systemd linger enabled and belongs to the 'audio' group."
                log "WARNING: A second lingering PipeWire/WirePlumber session can compete with '${KIOSK_USER}' for audio hardware."
            fi
        done
    fi
}

configure_kiosk_service() {
    log "Installing PAM profile (${CAGE_PAM}) and systemd kiosk unit (${CAGE_SERVICE})..."

    cat > "${CAGE_PAM}" <<'EOF'
# PAM configuration for cage Wayland kiosk session
auth       required   pam_unix.so nullok
account    required   pam_unix.so
session    required   pam_env.so
session    optional   pam_systemd.so
session    required   pam_limits.so
EOF
    chown root:root "${CAGE_PAM}"
    chmod 0644 "${CAGE_PAM}"

    cat > "${CAGE_SERVICE}" <<EOF
[Unit]
Description=Docked Wayland Kiosk (cage) on %I
After=systemd-user-sessions.service NetworkManager.service bluetooth.service
Conflicts=getty@%i.service
Before=graphical.target
ConditionPathExists=/dev/tty0

[Service]
Type=simple
User=${KIOSK_USER}
PAMName=cage
TTYPath=/dev/%I
TTYReset=yes
TTYVHangup=yes
TTYVTDisallocate=yes
StandardInput=tty-fail
StandardOutput=journal
StandardError=journal
UtmpIdentifier=%I
UtmpMode=user
Environment=XDG_SESSION_TYPE=wayland
Environment=WLR_LIBINPUT_NO_DEVICES=1
Environment=RUST_LOG=warn
ExecStart=/usr/bin/cage -s -- ${BIN_DEST}
Restart=on-failure
RestartSec=2
ExecStopPost=+/bin/sh -c 'if [ "\$\$SERVICE_RESULT" = "success" ] && [ "\$\$EXIT_STATUS" = "0" ]; then systemctl start --no-block getty@%i.service || chvt 2; fi'

[Install]
WantedBy=graphical.target
DefaultInstance=tty1
EOF
    chown root:root "${CAGE_SERVICE}"
    chmod 0644 "${CAGE_SERVICE}"

    systemctl daemon-reload
    systemctl disable getty@tty1.service 2>/dev/null || true
    systemctl enable cage@tty1.service
    systemctl set-default graphical.target
}

main() {
    parse_args "$@"
    require_root "$@"

    if [[ "${DO_UNINSTALL}" -eq 1 ]]; then
        uninstall_kiosk
        exit 0
    fi

    if [[ "${DO_SYSTEM_UPDATE}" -eq 1 ]]; then
        resolve_kiosk_user
        cleanup_legacy_install
        install_dependencies
        install_moonlight
        configure_permissions
        configure_network_manager
        configure_bluetooth_controllers
        configure_power_policy
        configure_self_updater
        configure_ssh_helper
        configure_services
        configure_kiosk_service
        log "System dependencies and configuration synced."
        exit 0
    fi

    resolve_kiosk_user
    cleanup_legacy_install
    install_dependencies
    install_moonlight
    install_binary
    configure_permissions
    configure_network_manager
    configure_bluetooth_controllers
    configure_power_policy
    configure_self_updater
    configure_ssh_helper
    configure_services
    configure_kiosk_service

    log "Installation complete!"
    log "Version:    ${INSTALLED_VERSION:-unknown}"
    log "Kiosk user: ${KIOSK_USER}"
    log "Binary:     ${BIN_DEST}"
    log "Service:    cage@tty1.service (tty2-tty6 remain available via Ctrl+Alt+F2)"
    log "Reboot now to boot directly into Docked: sudo reboot"
}

main "$@"
