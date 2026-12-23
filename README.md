# discord-fs-overlay

A small Discord voice overlay for KDE Plasma (Wayland). It shows who is in your voice channel, who is talking (green ring), and who is muted or deafened. It only appears while a fullscreen app is focused, on the screen that app is on. Clicks pass through it.

## How it works

- **Discord**: talks to the desktop client over its local IPC socket (`$XDG_RUNTIME_DIR/discord-ipc-0`). It uses Discord's own StreamKit app ID, so you don't need to register an app. The first run shows an authorization popup in Discord. The token is then saved in `~/.config/discord-fs-overlay/token` (mode 600).
- **Fullscreen detection**: loads a tiny KWin script that calls back over D-Bus whenever the focused window enters or leaves fullscreen (borderless windows that cover the whole screen count too). It is event-driven, with no polling. The script is unloaded on Ctrl+C or SIGTERM.
- **Overlay**: a `wlr-layer-shell` surface on the overlay layer, drawn on the CPU (tiny-skia + fontdue) into shared memory. It is only redrawn when something changes, and the surface is destroyed while hidden.

## Usage

```
cargo build --release
./target/release/discord-fs-overlay              # normal
./target/release/discord-fs-overlay --demo --always   # test the look without Discord
```

Options: `--corner tl|tr|bl|br|ml|mr` (ml/mr = middle of the left/right edge), `--margin <px>`, `--offset-y <px>` (with ml/mr: up is positive), `--only-speaking`, `--always`, `--demo`, `--snapshot <file.png>`.
