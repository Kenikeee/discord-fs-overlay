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

## Screen shares (optional Vencord plugin)

Discord's local RPC doesn't say who is screen sharing or who is watching you,
so that comes from a small Vencord plugin in [`vencord/discordFsOverlay`](vencord/discordFsOverlay).
With it, the overlay shows a red **LIVE** badge next to anyone sharing their
screen, and an **eye** next to everyone watching your stream.

The plugin only reads Discord's stream store (it patches no Discord code), and
sends the user IDs to `127.0.0.1:47822` from Discord's main process. Without
the plugin the overlay works as before, just without these icons.

Vencord user plugins need a Vencord built from source (Node.js and pnpm):

```sh
git clone https://github.com/Vendicated/Vencord ~/.local/share/Vencord-src
cp -r vencord/discordFsOverlay ~/.local/share/Vencord-src/src/userplugins/
cd ~/.local/share/Vencord-src
pnpm install --frozen-lockfile
pnpm build
pnpm inject          # points Discord at this build
```

Restart Discord and turn on **DiscordFsOverlay** in Vencord's plugin settings.

- **Vencord updates** (Settings → Vencord → Updater) pull and rebuild the source;
  `src/userplugins` is git-ignored, so the plugin survives.
- **Discord updates** install a fresh, unpatched copy of Discord. The overlay
  watches for that and re-injects your Vencord build by itself, the same way
  Vencord's installer does. If Discord already started unpatched, the overlay
  restarts it when it started under two minutes ago and you're not in a voice
  channel; otherwise it sends a notification asking you to restart Discord.
  It also re-points Discord at your build if the official installer put the
  prebuilt Vencord back. Use `--vencord <dir>` if your Vencord source lives
  elsewhere, or `--no-vencord-reinject` to turn this off. Nothing happens if
  the folder has no built `dist/patcher.js`.
