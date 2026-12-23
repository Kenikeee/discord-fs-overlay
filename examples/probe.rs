//! Dev probe: authenticate with the cached token and dump what Discord's local RPC reports.
//! Usage: cargo run --release --example probe [seconds-to-listen]
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use serde_json::{json, Value};

fn send(s: &mut UnixStream, op: u32, v: &Value) {
    let b = serde_json::to_vec(v).unwrap();
    let mut buf = op.to_le_bytes().to_vec();
    buf.extend((b.len() as u32).to_le_bytes());
    buf.extend(b);
    s.write_all(&buf).unwrap();
}
fn recv(s: &mut UnixStream) -> Value {
    let mut h = [0u8; 8];
    s.read_exact(&mut h).unwrap();
    let len = u32::from_le_bytes(h[4..8].try_into().unwrap()) as usize;
    let mut b = vec![0u8; len];
    s.read_exact(&mut b).unwrap();
    serde_json::from_slice(&b).unwrap()
}
fn call(s: &mut UnixStream, n: &mut u32, cmd: &str, args: Value, evt: Option<&str>) -> Value {
    *n += 1;
    let mut m = json!({"cmd": cmd, "args": args, "nonce": n.to_string()});
    if let Some(e) = evt { m["evt"] = json!(e); }
    send(s, 1, &m);
    loop {
        let r = recv(s);
        if r["nonce"] == n.to_string() { return r; }
    }
}
fn main() {
    let listen: u64 = std::env::args().nth(1).and_then(|a| a.parse().ok()).unwrap_or(0);
    let rt = std::env::var("XDG_RUNTIME_DIR").unwrap();
    let mut s = UnixStream::connect(format!("{rt}/discord-ipc-0")).unwrap();
    send(&mut s, 0, &json!({"v": 1, "client_id": "207646673902501888"}));
    recv(&mut s);
    let tok = std::fs::read_to_string(format!("{}/.config/discord-fs-overlay/token", std::env::var("HOME").unwrap())).unwrap();
    let mut n = 0;
    let a = call(&mut s, &mut n, "AUTHENTICATE", json!({"access_token": tok.trim()}), None);
    println!("auth: {} scopes={}", a["evt"], a["data"]["scopes"]);
    let ch = call(&mut s, &mut n, "GET_SELECTED_VOICE_CHANNEL", json!({}), None);
    println!("channel: {}", serde_json::to_string_pretty(&ch["data"]).unwrap());
    let cid = ch["data"]["id"].clone();
    for e in ["SCREENSHARE_STATE_UPDATE", "VIDEO_STATE_UPDATE", "VOICE_CONNECTION_STATUS", "VOICE_SETTINGS_UPDATE",
              "STREAM_CREATE", "STREAM_UPDATE", "STREAM_DELETE", "STREAM_VIEWERS_UPDATE", "ACTIVITY_INSTANCE_PARTICIPANTS_UPDATE"] {
        for args in [json!({}), json!({"channel_id": cid})] {
            let r = call(&mut s, &mut n, "SUBSCRIBE", args.clone(), Some(e));
            println!("SUBSCRIBE {e} {args}: {} {}", r["evt"], r["data"]);
            if r["evt"] != "ERROR" { break; }
        }
    }
    if !cid.is_null() {
        for e in ["VOICE_STATE_UPDATE", "VOICE_STATE_CREATE", "VOICE_STATE_DELETE"] {
            call(&mut s, &mut n, "SUBSCRIBE", json!({"channel_id": cid}), Some(e));
        }
    }
    let end = std::time::Instant::now() + std::time::Duration::from_secs(listen);
    s.set_read_timeout(Some(std::time::Duration::from_secs(1))).unwrap();
    while std::time::Instant::now() < end {
        let mut h = [0u8; 8];
        if s.read_exact(&mut h).is_err() { continue; }
        let len = u32::from_le_bytes(h[4..8].try_into().unwrap()) as usize;
        let mut b = vec![0u8; len];
        s.set_read_timeout(None).unwrap();
        s.read_exact(&mut b).unwrap();
        s.set_read_timeout(Some(std::time::Duration::from_secs(1))).unwrap();
        println!("EVENT {}", String::from_utf8_lossy(&b));
    }
}
