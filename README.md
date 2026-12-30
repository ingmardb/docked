# Docked

**Docked** is a lightweight, controller-first Linux TV shell and Moonlight streaming launcher. It turns a spare laptop, Chromebook, or mini PC into a dedicated living-room streaming console that boots straight into a 10-foot interface without a desktop environment.

## Installation

Install on **Debian 13** (`x86_64` or `ARM64`) with a single command:

```bash
curl -fsSL https://raw.githubusercontent.com/ingmardb/docked/main/scripts/install.sh | sudo bash -s -- --user <your-username>
```

**Prerequisites:**
- **Debian 13** (minimal or standard installation) with an existing non-root user account.
- A streaming host PC running [Sunshine](https://github.com/LizardByte/Sunshine), [Apollo](https://github.com/ClassicOldSong/Apollo), or GeForce Experience.

After installation finishes, reboot (`sudo reboot`) to boot directly into **Docked**. You can reach a login shell anytime using `Ctrl+Alt+F2` or **Power → Exit to Terminal**.

## Features

- **Controller-first TV interface** with automatic PlayStation, Xbox, and keyboard button prompts, HDMI-CEC TV remote support, and per-controller button mappings & DualSense/DualShock RGB lightbar profiles.
- **Full Moonlight integration** with 4-digit PIN pairing, automatic Wake-on-LAN, remote host shutdown commands, and in-app video, audio, and input streaming settings.
- **Seamless Bluetooth controller management** featuring live discovery, automatic reconnect, background controller auto-pairing, and a built-in interactive Controller Tester.
- **Built-in system settings** for Wi-Fi (with radio toggle and network diagnostics), Wayland display resolution/refresh rate & brightness, PipeWire audio outputs/volume & test tone, power/sleep policies, and a controller-driven On-Screen Keyboard.
- **Automatic over-the-air updates** with SHA-256 checksum verification right from the couch, plus community GitHub addons under **Settings → Addons**.

## Controls

| Action | PlayStation | Xbox | Keyboard |
| --- | --- | --- | --- |
| Navigate | D-Pad / Left Stick | D-Pad / Left Stick | Arrow Keys |
| Scroll Menus | Right Stick | Right Stick | Mouse Wheel / Arrows |
| Confirm / Select | `×` | `A` | `Enter` |
| Back / Cancel | `○` | `B` | `Esc` |
| Context / PC Settings | `□` | `X` | `X` |
| Open Settings | `Options` | `Menu` | `Esc` (at home) / `F1` |
| Open Addons | `Share` / `Create` | `View` | `F2` |
| Switch Settings Category | `L1` / `R1` | `LB` / `RB` | `[` / `]` |
| OSK: Space / Backspace | `△` / `□` | `Y` / `X` | `Space` / `Backspace` |
| OSK: Shift / Layer / Submit | `L2` / `Share` / `R2` | `LT` / `View` / `RT` | `Shift` / `Tab` / `Enter` |

*(Primary buttons and additional multi-button combos or keyboard hotkeys can be customized globally or per controller under **Settings → Controllers & Bluetooth → Hotkeys & Button Remapping**.)*

## Updating, Exiting & Uninstalling

- **Updating:** Docked checks GitHub Releases automatically on startup (or manually via **Settings → System → Check for Updates**), verifies the release SHA-256 checksum, installs the update, and prompts to restart.
- **Exiting to Terminal:** Select **Power → Exit to Terminal** from the top bar (or press `Ctrl+Alt+F2` for another TTY).
- **Disabling Kiosk Mode / Uninstalling:**
  - Temporarily revert to a standard terminal login:
    ```bash
    sudo systemctl disable --now cage@tty1.service
    sudo systemctl enable --now getty@tty1.service
    ```
  - Or remove all installed system files cleanly (preserving `~/.config/docked` and `~/.local/share/docked`):
    ```bash
    curl -fsSL https://raw.githubusercontent.com/ingmardb/docked/main/scripts/install.sh | sudo bash -s -- --uninstall
    ```

## Building from Source

Requires Rust (`1.95+`) and Linux development headers (`libudev-dev`, `pkg-config`):

```bash
git clone https://github.com/ingmardb/docked.git
cd docked
cargo build --release --no-default-features
sudo ./scripts/install.sh --user <your-username> --binary ./target/release/docked
```
