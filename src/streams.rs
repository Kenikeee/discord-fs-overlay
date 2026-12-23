//! Screen-share data from the DiscordFsOverlay Vencord plugin.
//!
//! The plugin POSTs `{"streaming":[user ids],"viewers":[user ids]}` to
//! 127.0.0.1:47822 whenever it changes, and every 5 s as a heartbeat. Discord's
//! local RPC can't give us this, so the plugin is the only source.
//!
//! Only `Content-Type: application/json` is accepted and no CORS headers are
//! sent, so a web page in a browser can't fake this data (that header forces a
//! CORS preflight, which we never approve).

use std::collections::HashSet;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::Msg;

pub const PORT: u16 = 47822;
/// Forget the data if the plugin goes quiet this long (Discord closed, plugin off).
pub const STALE: Duration = Duration::from_secs(15);

#[derive(Clone, Debug, Default)]
pub struct Streams {
    /// Members who are screen sharing.
    pub live: HashSet<String>,
    /// Members watching *your* screen share.
    pub viewers: HashSet<String>,
}

pub fn serve(tx: impl Fn(Msg)) {
    let listener = match TcpListener::bind(("127.0.0.1", PORT)) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("screen-share info unavailable: cannot listen on 127.0.0.1:{PORT}: {e}");
            return;
        }
    };
    let mut announced = false;
    for stream in listener.incoming().flatten() {
        let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
        let ok = match read_json(&stream) {
            Some(v) => {
                let ids = |k: &str| -> HashSet<String> {
                    v[k].as_array()
                        .map(|a| a.iter().filter_map(|x| x.as_str()).map(str::to_owned).collect())
                        .unwrap_or_default()
                };
                if !announced {
                    eprintln!("vencord plugin: connected");
                    announced = true;
                }
                tx(Msg::Streams(Streams { live: ids("streaming"), viewers: ids("viewers") }, Instant::now()));
                true
            }
            None => false,
        };
        respond(stream, ok);
    }
}

fn read_json(stream: &TcpStream) -> Option<Value> {
    let mut r = BufReader::new(stream);
    let mut first = String::new();
    r.read_line(&mut first).ok()?;
    let (mut len, mut json) = (0usize, false);
    loop {
        let mut h = String::new();
        r.read_line(&mut h).ok()?;
        let h = h.trim_end();
        if h.is_empty() {
            break;
        }
        if let Some((k, v)) = h.split_once(':') {
            let v = v.trim();
            if k.eq_ignore_ascii_case("content-length") {
                len = v.parse().unwrap_or(0);
            } else if k.eq_ignore_ascii_case("content-type") {
                json = v.starts_with("application/json");
            }
        }
    }
    if !first.starts_with("POST") || !json || len == 0 || len > 1 << 20 {
        return None;
    }
    let mut body = vec![0; len];
    r.read_exact(&mut body).ok()?;
    serde_json::from_slice(&body).ok()
}

fn respond(mut s: TcpStream, ok: bool) {
    let status = if ok { "204 No Content" } else { "400 Bad Request" };
    let _ = write!(s, "HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
}
