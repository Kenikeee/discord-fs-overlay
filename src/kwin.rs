//! Fullscreen detection on KDE Plasma (Wayland and XWayland windows alike):
//! a tiny KWin script watches the active window and calls us over D-Bus
//! whenever "is a fullscreen app focused, and on which screen" changes.
//! Push-based, so nothing polls.

use std::sync::Mutex;

use smithay_client_toolkit::reexports::calloop::channel::Sender;
use zbus::blocking::{Connection, Proxy};

use crate::Msg;

const BUS_NAME: &str = "io.github.DiscordFsOverlay";
const SCRIPT_NAME: &str = "discord-fs-overlay";

const SCRIPT: &str = r#"
const SVC = "io.github.DiscordFsOverlay";
function isFs(w) {
    if (!w || w.desktopWindow || w.dock || !w.normalWindow) return false;
    if (w.fullScreen) return true;
    // Borderless window covering its whole screen ("borderless fullscreen" games).
    const a = workspace.clientArea(KWin.FullScreenArea, w);
    const g = w.frameGeometry;
    return w.noBorder && g.x <= a.x && g.y <= a.y && g.width >= a.width && g.height >= a.height;
}
let last = "";
function report() {
    const w = workspace.activeWindow;
    const fs = isFs(w);
    const out = (fs && w.output) ? w.output.name : "";
    const key = fs + "|" + out;
    if (key === last) return;
    last = key;
    callDBus(SVC, "/", SVC, "Update", fs, out);
}
function hook(w) {
    if (!w) return;
    w.fullScreenChanged.connect(report);
    w.frameGeometryChanged.connect(report);
    w.outputChanged.connect(report);
}
workspace.windowList().forEach(hook);
workspace.windowAdded.connect(hook);
workspace.windowActivated.connect(report);
workspace.windowRemoved.connect(report);
report();
"#;

struct Watcher {
    tx: Mutex<Sender<Msg>>,
}

#[zbus::interface(name = "io.github.DiscordFsOverlay")]
impl Watcher {
    fn update(&self, fullscreen: bool, output: String) {
        let _ = self.tx.lock().unwrap().send(Msg::Fullscreen(fullscreen, output));
    }
}

/// Registers our D-Bus service, then installs and starts the KWin script.
/// Keep the returned connection alive for as long as the overlay runs.
pub fn start(tx: Sender<Msg>) -> zbus::Result<Connection> {
    let conn = zbus::blocking::connection::Builder::session()?
        .name(BUS_NAME)?
        .serve_at("/", Watcher { tx: Mutex::new(tx) })?
        .build()?;

    let dir = std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| "/tmp".into());
    let path = format!("{dir}/{SCRIPT_NAME}-kwin.js");
    std::fs::write(&path, SCRIPT).map_err(|e| zbus::Error::Failure(e.to_string()))?;

    let scripting = Proxy::new(&conn, "org.kde.KWin", "/Scripting", "org.kde.kwin.Scripting")?;
    let _: bool = scripting.call("unloadScript", &(SCRIPT_NAME,))?;
    let id: i32 = scripting.call("loadScript", &(path.as_str(), SCRIPT_NAME))?;
    if id < 0 {
        return Err(zbus::Error::Failure("KWin refused to load the script".into()));
    }
    // Start it with Scripting.start() (runs every loaded-but-idle script), not
    // /Scripting/Script<id>.run(): KWin reuses ids, and after a restart that
    // path can still belong to the unloaded old script, so run() did nothing.
    let _: () = scripting.call("start", &())?;
    Ok(conn)
}

pub fn stop(conn: &Connection) {
    if let Ok(p) = Proxy::new(conn, "org.kde.KWin", "/Scripting", "org.kde.kwin.Scripting") {
        let _: zbus::Result<bool> = p.call("unloadScript", &(SCRIPT_NAME,));
    }
}
