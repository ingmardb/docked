# Steam Link Addon (Reference Template)

This directory is a reference template for building community addons for **Docked**.

## Installing an Addon

1. Publish your addon folder to a GitHub repository (with `addon.toml` at the repository root).
2. In Docked, open **Settings → Addons** (or press **`[Share]`** / **`[View]`** / **`F2`**).
3. Select **`+ Install from GitHub`**, enter `owner/repo` or `https://github.com/owner/repo` using the On-Screen Keyboard, and confirm.
4. Docked clones the repository into `~/.local/share/docked/addons/<id>/`, validates `addon.toml`, and runs `install_cmd`.

## `addon.toml` Schema Reference

| Field | Required | Default | Description |
| --- | --- | --- | --- |
| `schema_version` | No | `1` | Manifest schema version (currently `1`). |
| `id` | **Yes** | — | Unique lowercase slug (`[a-z0-9][a-z0-9_-]{0,63}`). Used as the install folder name; path separators and `..` are rejected. |
| `name` | **Yes** | — | Display title shown on the Library tile. |
| `version` | **Yes** | — | Version string (e.g. `"1.0.0"`). When `git pull` updates this version, `install_cmd` is re-run automatically. |
| `description` | No | `""` | Short description shown in the Addons sidebar. |
| `author` | No | `""` | Author or maintainer name. |
| `icon` | No | `None` | Relative path to a `.png`, `.jpg`, or `.jpeg` inside the repo (must stay inside the addon directory). |
| `install_cmd` | No | `None` | Shell command run in the addon directory after cloning or when `version` changes on update. |
| `launch_cmd` | **Yes** | — | Shell command run in the addon directory when the tile is selected. Launcher gamepad input and rendering pause until this process exits. |
| `uninstall_cmd` | No | `None` | Cleanup command run before deleting the addon directory. |
| `platforms` | No | `[]` (all) | Optional list of supported `os-arch` targets (e.g. `["linux-x86_64", "linux-aarch64"]`). |

## Example `addon.toml`

```toml
schema_version = 1
id = "steam-link"
name = "Steam Link"
version = "1.0.0"
description = "Stream your Steam library via Valve's Steam Link client"
author = "Docked Community"
# icon = "icon.png"
install_cmd = "sh ./install.sh"
launch_cmd = "sh ./launch.sh"
uninstall_cmd = "sh ./uninstall.sh"
platforms = ["linux-x86_64", "linux-aarch64"]
```
