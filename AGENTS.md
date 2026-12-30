# Repository Instructions for Agents

## Releases & Release Notes

- **Always include a clear description of what changed on every release.**
- When tagging a new release (`vX.Y.Z`), **always create an annotated tag whose message contains a concise, user-facing summary of the changes** (e.g., via `git tag -a vX.Y.Z -F <notes-file>` with bullet points grouped by Added / Fixed / Changed).
- `.github/workflows/release.yml` extracts the annotated tag message into `release_body.md` and passes it as `body_path` to `softprops/action-gh-release@v2` alongside `generate_release_notes: true`, so the description is automatically published on the GitHub Release page.
- Do **not** push lightweight tags or bare one-line messages like `"Docked vX.Y.Z"` for releases. If a release is published or updated without a proper description, update it with `gh release edit vX.Y.Z --notes-file <notes-file>`.

## Privacy & Verification

- Never commit personal/private details, machine-specific aliases (e.g., SSH host aliases), LAN IP addresses, MAC addresses, Wi-Fi SSIDs, or tokens. Use generic RFC/example placeholders (`user`, `192.0.2.10`, `00:11:22:33:44:55`) in tests and docs.
- Keep `scripts/install.sh` using pure LF line endings and validate syntax with `bash -n scripts/install.sh`.
- Before committing or tagging, run:
  - `cargo fmt --check`
  - `cargo clippy --all-targets --all-features --locked -- -D warnings`
  - `cargo test --locked`
