//! Minimal Discord local RPC client (IPC socket) that tracks the voice channel
//! you are in: who is in it, who is speaking, who is muted/deafened.

use std::io::{self, Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::Duration;

use serde_json::{Value, json};

use crate::Msg;

/// Discord's own StreamKit overlay app. Using it means no app registration and
/// no client secret: you approve it once in Discord, the token is cached.
const CLIENT_ID: &str = "207646673902501888";
const TOKEN_URL: &str = "https://streamkit.discord.com/overlay/token";

type Res<T> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

#[derive(Clone, Debug)]
pub struct Member {
    pub id: String,
    pub name: String,
    pub avatar: Option<String>,
    pub speaking: bool,
    pub muted: bool,
    pub deafened: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Voice {
    pub channel: Option<String>,
    pub members: Vec<Member>,
}

pub fn run(tx: impl Fn(Msg)) {
    loop {
        let backoff = match session(&tx) {
            Ok(()) => 3,
            Err(e) => {
                eprintln!("discord: {e}");
                if e.to_string().contains("authoriz") { 30 } else { 5 }
            }
        };
        tx(Msg::Voice(Voice::default()));
        std::thread::sleep(Duration::from_secs(backoff));
    }
}

struct Ipc {
    s: UnixStream,
    nonce: u64,
}

impl Ipc {
    fn connect() -> Res<Self> {
        let rt = std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| "/tmp".into());
        let dirs = [
            rt.clone(),
            format!("{rt}/app/com.discordapp.Discord"),
            format!("{rt}/app/dev.vencord.Vesktop"),
            format!("{rt}/snap.discord"),
        ];
        for d in &dirs {
            for i in 0..10 {
                if let Ok(s) = UnixStream::connect(format!("{d}/discord-ipc-{i}")) {
                    return Ok(Ipc { s, nonce: 0 });
                }
            }
        }
        Err("Discord is not running (no IPC socket)".into())
    }

    fn send(&mut self, op: u32, v: &Value) -> io::Result<()> {
        let body = serde_json::to_vec(v)?;
        let mut buf = Vec::with_capacity(8 + body.len());
        buf.extend_from_slice(&op.to_le_bytes());
        buf.extend_from_slice(&(body.len() as u32).to_le_bytes());
        buf.extend_from_slice(&body);
        self.s.write_all(&buf)
    }

    fn cmd(&mut self, cmd: &str, args: Value, evt: Option<&str>) -> io::Result<()> {
        self.nonce += 1;
        let mut m = json!({ "cmd": cmd, "args": args, "nonce": self.nonce.to_string() });
        if let Some(e) = evt {
            m["evt"] = json!(e);
        }
        self.send(1, &m)
    }

    fn recv(&mut self) -> Res<Value> {
        loop {
            let mut hdr = [0u8; 8];
            self.s.read_exact(&mut hdr)?;
            let op = u32::from_le_bytes(hdr[0..4].try_into().unwrap());
            let len = u32::from_le_bytes(hdr[4..8].try_into().unwrap()) as usize;
            let mut body = vec![0u8; len];
            self.s.read_exact(&mut body)?;
            let v: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
            match op {
                1 => return Ok(v),
                2 => return Err(format!("Discord closed the connection: {v}").into()),
                3 => self.send(4, &v)?,
                _ => {}
            }
        }
    }

    /// Read until a response to `cmd` arrives; other messages go to `other`.
    fn wait(&mut self, cmd: &str, other: &mut dyn FnMut(&Value)) -> Res<Value> {
        loop {
            let m = self.recv()?;
            if m["cmd"] == cmd && m["evt"] != "READY" {
                if m["evt"] == "ERROR" {
                    return Err(format!("{cmd} failed: {}", m["data"]["message"]).into());
                }
                return Ok(m);
            }
            other(&m);
        }
    }
}

fn token_path() -> PathBuf {
    let base = std::env::var("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from(std::env::var("HOME").unwrap_or_default()).join(".config"));
    base.join("discord-fs-overlay").join("token")
}

fn save_token(t: &str) {
    let p = token_path();
    let _ = std::fs::create_dir_all(p.parent().unwrap());
    let f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&p);
    if let Ok(mut f) = f {
        let _ = f.write_all(t.as_bytes());
    }
}

fn exchange_code(code: &str) -> Res<String> {
    let body = json!({ "code": code }).to_string();
    let mut resp = ureq::post(TOKEN_URL).header("Content-Type", "application/json").send(body)?;
    let v: Value = serde_json::from_str(&resp.body_mut().read_to_string()?)?;
    v["access_token"].as_str().map(str::to_owned).ok_or_else(|| format!("token exchange failed: {v}").into())
}

fn authenticate(ipc: &mut Ipc) -> Res<()> {
    if let Ok(tok) = std::fs::read_to_string(token_path()) {
        ipc.cmd("AUTHENTICATE", json!({ "access_token": tok.trim() }), None)?;
        if ipc.wait("AUTHENTICATE", &mut |_| {}).is_ok() {
            return Ok(());
        }
        eprintln!("discord: cached token rejected, asking again");
    }
    eprintln!("discord: approve the authorization popup in Discord (one time only)");
    ipc.cmd("AUTHORIZE", json!({ "client_id": CLIENT_ID, "scopes": ["rpc"] }), None)?;
    let r = ipc.wait("AUTHORIZE", &mut |_| {}).map_err(|e| format!("authorization: {e}"))?;
    let code = r["data"]["code"].as_str().ok_or("authorization: no code returned")?;
    let tok = exchange_code(code)?;
    ipc.cmd("AUTHENTICATE", json!({ "access_token": tok }), None)?;
    ipc.wait("AUTHENTICATE", &mut |_| {})?;
    save_token(&tok);
    eprintln!("discord: authorized");
    Ok(())
}

const CHANNEL_EVENTS: [&str; 5] =
    ["VOICE_STATE_CREATE", "VOICE_STATE_UPDATE", "VOICE_STATE_DELETE", "SPEAKING_START", "SPEAKING_STOP"];

fn session(tx: &impl Fn(Msg)) -> Res<()> {
    let mut ipc = Ipc::connect()?;
    ipc.send(0, &json!({ "v": 1, "client_id": CLIENT_ID }))?;
    loop {
        let m = ipc.recv()?;
        if m["evt"] == "READY" {
            break;
        }
    }
    authenticate(&mut ipc)?;
    eprintln!("discord: connected");

    let mut voice = Voice::default();
    ipc.cmd("SUBSCRIBE", json!({}), Some("VOICE_CHANNEL_SELECT"))?;
    ipc.cmd("GET_SELECTED_VOICE_CHANNEL", json!({}), None)?;

    loop {
        let m = ipc.recv()?;
        let data = &m["data"];
        let changed = match (m["cmd"].as_str(), m["evt"].as_str()) {
            (_, Some("ERROR")) => {
                eprintln!("discord: {} error: {}", m["cmd"], data["message"]);
                false
            }
            (Some("GET_SELECTED_VOICE_CHANNEL" | "GET_CHANNEL"), _) => {
                set_channel(&mut ipc, &mut voice, data)?;
                true
            }
            (Some("DISPATCH"), Some("VOICE_CHANNEL_SELECT")) => {
                match data["channel_id"].as_str() {
                    Some(id) => ipc.cmd("GET_CHANNEL", json!({ "channel_id": id }), None)?,
                    None => set_channel(&mut ipc, &mut voice, &Value::Null)?,
                }
                true
            }
            (Some("DISPATCH"), Some("VOICE_STATE_CREATE" | "VOICE_STATE_UPDATE")) => {
                if let Some(mut mem) = parse_member(data) {
                    match voice.members.iter_mut().find(|x| x.id == mem.id) {
                        Some(old) => {
                            mem.speaking = old.speaking;
                            *old = mem;
                        }
                        None => voice.members.push(mem),
                    }
                    sort(&mut voice.members);
                }
                true
            }
            (Some("DISPATCH"), Some("VOICE_STATE_DELETE")) => {
                let id = data["user"]["id"].as_str().unwrap_or_default();
                voice.members.retain(|x| x.id != id);
                true
            }
            (Some("DISPATCH"), Some(e @ ("SPEAKING_START" | "SPEAKING_STOP"))) => {
                let id = data["user_id"].as_str().unwrap_or_default();
                let on = e == "SPEAKING_START";
                let mut hit = false;
                for x in voice.members.iter_mut().filter(|x| x.id == id) {
                    hit |= x.speaking != on;
                    x.speaking = on;
                }
                hit
            }
            _ => false,
        };
        if changed {
            tx(Msg::Voice(voice.clone()));
        }
    }
}

fn set_channel(ipc: &mut Ipc, voice: &mut Voice, data: &Value) -> Res<()> {
    let new_id = data["id"].as_str().map(str::to_owned);
    if voice.channel != new_id {
        if let Some(old) = &voice.channel {
            for e in CHANNEL_EVENTS {
                ipc.cmd("UNSUBSCRIBE", json!({ "channel_id": old }), Some(e))?;
            }
        }
        if let Some(id) = &new_id {
            for e in CHANNEL_EVENTS {
                ipc.cmd("SUBSCRIBE", json!({ "channel_id": id }), Some(e))?;
            }
        }
    }
    voice.channel = new_id;
    voice.members = data["voice_states"].as_array().into_iter().flatten().filter_map(parse_member).collect();
    sort(&mut voice.members);
    Ok(())
}

fn sort(m: &mut [Member]) {
    m.sort_by_cached_key(|x| x.name.to_lowercase());
}

fn parse_member(v: &Value) -> Option<Member> {
    let u = &v["user"];
    let nonempty = |x: &Value| x.as_str().filter(|s| !s.is_empty()).map(str::to_owned);
    let vs = &v["voice_state"];
    let b = |x: &Value| x.as_bool().unwrap_or(false);
    Some(Member {
        id: u["id"].as_str()?.to_owned(),
        name: nonempty(&v["nick"])
            .or_else(|| nonempty(&u["global_name"]))
            .or_else(|| nonempty(&u["username"]))
            .unwrap_or_else(|| "?".into()),
        avatar: nonempty(&u["avatar"]),
        speaking: false,
        muted: b(&vs["mute"]) || b(&vs["self_mute"]) || b(&vs["suppress"]) || b(&v["mute"]),
        deafened: b(&vs["deaf"]) || b(&vs["self_deaf"]),
    })
}

/// Avatar downloader thread: receives (user id, avatar hash), replies with RGBA pixmaps.
pub fn avatars(rx: std::sync::mpsc::Receiver<(String, Option<String>)>, tx: impl Fn(Msg)) {
    let agent: ureq::Agent =
        ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(10))).build().into();
    for (id, hash) in rx {
        let url = match &hash {
            Some(h) => format!("https://cdn.discordapp.com/avatars/{id}/{h}.png?size=64"),
            None => {
                let n = id.parse::<u64>().map(|n| (n >> 22) % 6).unwrap_or(0);
                format!("https://cdn.discordapp.com/embed/avatars/{n}.png")
            }
        };
        let got = (|| -> Res<tiny_skia::Pixmap> {
            let bytes = agent.get(&url).call()?.body_mut().with_config().limit(2 << 20).read_to_vec()?;
            decode_png(&bytes)
        })();
        match got {
            Ok(p) => tx(Msg::Avatar(id, p)),
            Err(e) => eprintln!("avatar {id}: {e}"),
        }
    }
}

fn decode_png(bytes: &[u8]) -> Res<tiny_skia::Pixmap> {
    let mut dec = png::Decoder::new(io::Cursor::new(bytes));
    dec.set_transformations(png::Transformations::EXPAND | png::Transformations::ALPHA | png::Transformations::STRIP_16);
    let mut r = dec.read_info()?;
    let mut buf = vec![0; r.output_buffer_size().ok_or("png too large")?];
    let info = r.next_frame(&mut buf)?;
    let (w, h) = (info.width, info.height);
    let mut pm = tiny_skia::Pixmap::new(w, h).ok_or("bad size")?;
    let ch = info.color_type.samples();
    for (i, px) in pm.pixels_mut().iter_mut().enumerate() {
        let s = &buf[i * ch..];
        let (r, g, b, a) = match ch {
            4 => (s[0], s[1], s[2], s[3]),
            3 => (s[0], s[1], s[2], 255),
            2 => (s[0], s[0], s[0], s[1]),
            _ => (s[0], s[0], s[0], 255),
        };
        *px = tiny_skia::ColorU8::from_rgba(r, g, b, a).premultiply();
    }
    Ok(pm)
}
