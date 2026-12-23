//! Keeps a source-built Vencord injected into Discord across Discord updates.
//!
//! Discord updates itself into a fresh `~/.config/discord/app-<version>/`, whose
//! `resources/app.asar` is plain Discord again. Every few seconds this looks for
//! such a folder and does what Vencord's installer does: renames `app.asar` to
//! `_app.asar` and writes a tiny `app.asar` that loads `<vencord>/dist/patcher.js`.
//!
//! If Discord already started unpatched, it is restarted right away when it
//! started under two minutes ago (it just updated) and you're not in a voice
//! channel; otherwise you get a notification asking you to restart it.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde_json::Value;

const POLL: Duration = Duration::from_secs(3);
const JUST_STARTED_SECS: f64 = 120.0;
/// Larger than any loader stub, far smaller than Discord's real app.asar.
const STUB_MAX: u64 = 4096;
const PACKAGE_JSON: &str = "{\n\t\"name\": \"discord\",\n\t\"main\": \"index.js\"\n}";

pub fn default_vencord_dir() -> PathBuf {
    home().join(".local/share/Vencord-src")
}

fn home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default()
}

pub fn watch(vencord: PathBuf, in_voice: Arc<AtomicBool>) {
    let patcher = vencord.join("dist/patcher.js");
    let discord = home().join(".config/discord");
    let mut reported = std::collections::HashSet::new();
    let mut announced = false;
    loop {
        if patcher.is_file() {
            if !announced {
                eprintln!("vencord: keeping {} injected into Discord", vencord.display());
                announced = true;
            }
            for app in app_dirs(&discord) {
                match ensure(&app.join("resources"), &patcher) {
                    Ok(false) => {}
                    Ok(true) => {
                        eprintln!("vencord: re-injected into {}", app.display());
                        after_patch(&app, &in_voice);
                    }
                    Err(e) => {
                        if reported.insert(app.clone()) {
                            eprintln!("vencord: cannot inject into {}: {e}", app.display());
                        }
                    }
                }
            }
        }
        std::thread::sleep(POLL);
    }
}

fn app_dirs(discord: &Path) -> Vec<PathBuf> {
    let Ok(rd) = fs::read_dir(discord) else { return vec![] };
    rd.flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("app-"))
        .map(|e| e.path())
        .filter(|p| p.join("resources").is_dir())
        .collect()
}

/// Make `res/app.asar` load `patcher`. Returns true if anything changed.
pub fn ensure(res: &Path, patcher: &Path) -> io::Result<bool> {
    let app = res.join("app.asar");
    let Ok(meta) = fs::metadata(&app) else { return Ok(false) };
    let stub = make_stub(patcher);

    if meta.len() <= STUB_MAX {
        let cur = fs::read(&app)?;
        let is_loader = String::from_utf8_lossy(&cur).contains("require(") && res.join("_app.asar").is_file();
        if cur == stub || !is_loader {
            return Ok(false); // ours already, or something we don't recognise: leave it
        }
        // A loader pointing elsewhere (e.g. the prebuilt Vencord): point it at ours.
        write_atomic(&app, &stub)?;
        return Ok(true);
    }

    // Real Discord app.asar. Wait until the updater has finished writing it.
    if !complete_asar(&app)? {
        return Ok(false);
    }
    let tmp = res.join("app.asar.vencord-tmp");
    fs::write(&tmp, &stub)?;
    fs::rename(&app, res.join("_app.asar"))?;
    fs::rename(&tmp, &app)?;
    Ok(true)
}

fn write_atomic(path: &Path, data: &[u8]) -> io::Result<()> {
    let tmp = path.with_extension("asar.vencord-tmp");
    fs::write(&tmp, data)?;
    fs::rename(&tmp, path)
}

/// The same loader archive Vencord's installer writes.
pub fn make_stub(patcher: &Path) -> Vec<u8> {
    let path = serde_json::to_string(&patcher.to_string_lossy()).unwrap();
    let index = format!("require({path})");
    let header = format!(
        r#"{{"files":{{"index.js":{{"size":{},"offset":"0"}},"package.json":{{"size":{},"offset":"{}"}}}}}}"#,
        index.len(),
        PACKAGE_JSON.len(),
        index.len()
    );
    let padded = header.len().div_ceil(4) * 4;
    let mut out = Vec::with_capacity(16 + padded + index.len() + PACKAGE_JSON.len());
    for n in [4, padded + 8, padded + 4, header.len()] {
        out.extend_from_slice(&(n as u32).to_le_bytes());
    }
    out.extend_from_slice(header.as_bytes());
    out.resize(16 + padded, 0);
    out.extend_from_slice(index.as_bytes());
    out.extend_from_slice(PACKAGE_JSON.as_bytes());
    out
}

/// True when the archive's header parses and the file is as long as it says.
fn complete_asar(path: &Path) -> io::Result<bool> {
    use std::io::Read;
    let mut f = fs::File::open(path)?;
    let len = f.metadata()?.len();
    let mut head = [0u8; 16];
    if f.read_exact(&mut head).is_err() {
        return Ok(false);
    }
    let word = |i: usize| u32::from_le_bytes(head[i..i + 4].try_into().unwrap()) as u64;
    let (header_size, json_len) = (word(4), word(12));
    if word(0) != 4 || json_len + 8 > header_size || 16 + json_len > len {
        return Ok(false);
    }
    let mut json = vec![0; json_len as usize];
    f.read_exact(&mut json)?;
    let Ok(tree) = serde_json::from_slice::<Value>(&json) else { return Ok(false) };
    Ok(len >= 8 + header_size + data_end(&tree))
}

/// End of the furthest packed file, relative to the data section.
fn data_end(node: &Value) -> u64 {
    let Some(files) = node["files"].as_object() else { return 0 };
    files
        .values()
        .map(|f| match (f["offset"].as_str().and_then(|o| o.parse::<u64>().ok()), f["size"].as_u64()) {
            (Some(o), Some(s)) => o + s,
            _ => data_end(f),
        })
        .max()
        .unwrap_or(0)
}

fn after_patch(app: &Path, in_voice: &AtomicBool) {
    let Some((pid, age)) = running_discord(app) else { return }; // loads Vencord on next start
    if age < JUST_STARTED_SECS && !in_voice.load(Ordering::Relaxed) {
        eprintln!("vencord: Discord just updated; restarting it to load Vencord");
        let _ = Command::new("kill").args(["-TERM", &pid.to_string()]).status();
        for _ in 0..40 {
            if !Path::new(&format!("/proc/{pid}")).exists() {
                break;
            }
            std::thread::sleep(Duration::from_millis(250));
        }
        let ok = Command::new("discord")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0)
            .spawn()
            .is_ok();
        if ok {
            return;
        }
    }
    let _ = Command::new("notify-send")
        .args(["-a", "discord-fs-overlay", "-i", "discord"])
        .args(["Discord updated", "Vencord has been put back. Restart Discord to load it."])
        .status();
}

use std::os::unix::process::CommandExt;

/// The main Discord process running from `app`, and how many seconds ago it started.
fn running_discord(app: &Path) -> Option<(u32, f64)> {
    let exe = app.join("Discord");
    let uptime: f64 = fs::read_to_string("/proc/uptime").ok()?.split_whitespace().next()?.parse().ok()?;
    for e in fs::read_dir("/proc").ok()?.flatten() {
        let Ok(pid) = e.file_name().to_string_lossy().parse::<u32>() else { continue };
        if fs::read_link(e.path().join("exe")).ok().as_deref() != Some(exe.as_path()) {
            continue;
        }
        let cmdline = fs::read(e.path().join("cmdline")).unwrap_or_default();
        if String::from_utf8_lossy(&cmdline).contains("--type=") {
            continue; // a helper process, not the main one
        }
        let stat = fs::read_to_string(e.path().join("stat")).ok()?;
        // Field 22 (starttime, in clock ticks); count from after the ")" of the name.
        let start: f64 = stat.rsplit_once(')')?.1.split_whitespace().nth(19)?.parse().ok()?;
        return Some((pid, uptime - start / 100.0));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The stub must match what Vencord's own installer wrote, byte for byte.
    #[test]
    fn stub_matches_installer() {
        let installed = home().join(".config/discord/app-1.0.177/resources/app.asar");
        let Ok(real) = fs::read(&installed) else { return };
        assert_eq!(make_stub(&default_vencord_dir().join("dist/patcher.js")), real);
    }

    #[test]
    fn padding_is_valid() {
        for n in 0..8 {
            let p = PathBuf::from(format!("/x{}/patcher.js", "y".repeat(n)));
            let s = make_stub(&p);
            let word = |i: usize| u32::from_le_bytes(s[i..i + 4].try_into().unwrap()) as usize;
            assert_eq!(word(4) % 4, 0);
            assert_eq!(8 + word(4), s.len() - format!("require({:?})", p.to_string_lossy()).len() - PACKAGE_JSON.len());
        }
    }

    /// A fresh Discord update (plain app.asar), a half-written one, and the prebuilt Vencord's loader.
    #[test]
    fn update_scenarios() {
        let real = home().join(".config/discord/app-1.0.177/resources/_app.asar");
        let Ok(discord) = fs::read(&real) else { return };
        let res = std::env::temp_dir().join(format!("inject-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&res);
        fs::create_dir_all(&res).unwrap();
        let patcher = PathBuf::from("/opt/vencord/dist/patcher.js");

        // Half-written update: left alone.
        fs::write(res.join("app.asar"), &discord[..discord.len() / 2]).unwrap();
        assert!(!ensure(&res, &patcher).unwrap());
        assert!(!res.join("_app.asar").exists());

        // Finished update: original moved aside, loader written. Second pass: nothing to do.
        fs::write(res.join("app.asar"), &discord).unwrap();
        assert!(ensure(&res, &patcher).unwrap());
        assert_eq!(fs::read(res.join("_app.asar")).unwrap(), discord);
        assert_eq!(fs::read(res.join("app.asar")).unwrap(), make_stub(&patcher));
        assert!(!ensure(&res, &patcher).unwrap());

        // Loader from the official installer (prebuilt Vencord): repointed, original untouched.
        fs::write(res.join("app.asar"), make_stub(Path::new("/home/x/.config/Vencord/dist/patcher.js"))).unwrap();
        assert!(ensure(&res, &patcher).unwrap());
        assert_eq!(fs::read(res.join("app.asar")).unwrap(), make_stub(&patcher));
        assert_eq!(fs::read(res.join("_app.asar")).unwrap(), discord);
        assert!(fs::read_dir(&res).unwrap().count() == 2, "no temp files left");

        fs::remove_dir_all(&res).unwrap();
    }
}
