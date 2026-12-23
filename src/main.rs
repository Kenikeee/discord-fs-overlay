//! discord-fs-overlay: a small click-through Discord voice overlay for KDE Plasma
//! (Wayland) that only appears while a fullscreen app is focused.

mod discord;
mod inject;
mod kwin;
mod render;
mod streams;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use smithay_client_toolkit::{
    compositor::{CompositorHandler, CompositorState, Region},
    delegate_registry,
    output::{OutputHandler, OutputState},
    reexports::{
        calloop::{EventLoop, channel},
        calloop_wayland_source::WaylandSource,
        client::{
            Connection, QueueHandle,
            globals::registry_queue_init,
            protocol::{wl_output, wl_shm, wl_surface},
        },
    },
    registry::{ProvidesRegistryState, RegistryState},
    registry_handlers,
    shell::{
        WaylandSurface,
        wlr_layer::{
            Anchor, KeyboardInteractivity, Layer, LayerShell, LayerShellHandler, LayerSurface,
            LayerSurfaceConfigure,
        },
    },
    shm::{Shm, ShmHandler, slot::SlotPool},
};
use tiny_skia::Pixmap;

use discord::{Member, Voice};
use streams::Streams;

pub enum Msg {
    Voice(Voice),
    Fullscreen(bool, String),
    Avatar(String, Pixmap),
    /// From the Vencord plugin, with the time it arrived.
    Streams(Streams, Instant),
    /// Periodic check that the plugin's data isn't stale.
    Tick,
}

const HELP: &str = "\
discord-fs-overlay - Discord voice overlay that only shows over fullscreen apps

USAGE: discord-fs-overlay [OPTIONS]

  --corner <tl|tr|bl|br|ml|mr>  screen corner, or ml/mr = middle of the left/right edge (default: tl)
  --margin <px>           distance from the screen edges (default: 24)
  --offset-y <px>         with ml/mr: move up (positive) or down (negative) from centre
  --only-speaking         list only people who are talking right now
  --always                show even when no fullscreen app is focused
  --vencord <dir>         Vencord source folder to keep injected into Discord after
                          Discord updates (default: ~/.local/share/Vencord-src;
                          does nothing if it has no dist/patcher.js)
  --no-vencord-reinject   never touch Discord's files
  --demo                  fake voice channel, no Discord needed (for testing the look)
  --snapshot <file.png>   render the demo list to a PNG and exit
  -h, --help              this text
";

struct Opts {
    anchor: Anchor,
    margin: i32,
    only_speaking: bool,
    always: bool,
    demo: bool,
    snapshot: Option<String>,
    offset_y: i32,
    vencord: Option<PathBuf>,
}

fn parse_args() -> Opts {
    let mut o = Opts {
        anchor: Anchor::TOP | Anchor::LEFT,
        margin: 24,
        only_speaking: false,
        always: false,
        demo: false,
        snapshot: None,
        offset_y: 0,
        vencord: Some(inject::default_vencord_dir()),
    };
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--corner" => {
                o.anchor = match args.next().as_deref() {
                    Some("tl") => Anchor::TOP | Anchor::LEFT,
                    Some("tr") => Anchor::TOP | Anchor::RIGHT,
                    Some("bl") => Anchor::BOTTOM | Anchor::LEFT,
                    Some("br") => Anchor::BOTTOM | Anchor::RIGHT,
                    Some("ml") => Anchor::LEFT, // vertically centred
                    Some("mr") => Anchor::RIGHT,
                    _ => die("--corner takes tl, tr, bl, br, ml or mr"),
                }
            }
            "--margin" => o.margin = args.next().and_then(|v| v.parse().ok()).unwrap_or_else(|| die("--margin takes a number")),
            "--offset-y" => o.offset_y = args.next().and_then(|v| v.parse().ok()).unwrap_or_else(|| die("--offset-y takes a number")),
            "--vencord" => o.vencord = Some(args.next().unwrap_or_else(|| die("--vencord takes a folder")).into()),
            "--no-vencord-reinject" => o.vencord = None,
            "--only-speaking" => o.only_speaking = true,
            "--always" => o.always = true,
            "--demo" => o.demo = true,
            "--snapshot" => o.snapshot = Some(args.next().unwrap_or_else(|| die("--snapshot takes a file"))),
            "-h" | "--help" => {
                print!("{HELP}");
                std::process::exit(0)
            }
            _ => die(&format!("unknown option {a}\n\n{HELP}")),
        }
    }
    o
}

fn die(msg: &str) -> ! {
    eprintln!("{msg}");
    std::process::exit(2)
}

fn demo_voice() -> Voice {
    let m = |id: &str, name: &str, speaking, muted, deafened| Member {
        id: id.into(),
        name: name.into(),
        avatar: None,
        speaking,
        muted,
        deafened,
    };
    Voice {
        channel: Some("demo".into()),
        members: vec![
            m("80351110224678912", "Claudia", true, false, false),
            m("80351110224678913", "sam", false, false, false),
            m("80351110224678914", "SomebodyWithAReallyLongDisplayName", false, true, false),
            m("80351110224678915", "afk_guy", false, true, true),
        ],
    }
}

/// In the demo, "Claudia" is sharing her screen and "sam" is watching it.
fn demo_streams() -> Streams {
    Streams {
        live: ["80351110224678912".to_owned()].into(),
        viewers: ["80351110224678913".to_owned()].into(),
    }
}

struct Overlay {
    surface: LayerSurface,
    output: String,
    configured: bool,
    size: (u32, u32),
    scale: i32,
}

struct App {
    registry_state: RegistryState,
    output_state: OutputState,
    compositor: CompositorState,
    layer_shell: LayerShell,
    shm: Shm,
    pool: SlotPool,
    overlay: Option<Overlay>,
    fullscreen: bool,
    fs_output: String,
    voice: Voice,
    streams: Streams,
    streams_at: Option<Instant>,
    in_voice: Arc<AtomicBool>,
    avatars: HashMap<String, Pixmap>,
    requested: HashSet<String>,
    avatar_tx: mpsc::Sender<(String, Option<String>)>,
    renderer: render::Renderer,
    opts: Opts,
    qh: QueueHandle<App>,
}

fn visible_members<'a>(voice: &'a Voice, only_speaking: bool) -> Vec<&'a Member> {
    voice.members.iter().filter(|m| !only_speaking || m.speaking).take(render::MAX_ROWS).collect()
}

impl App {
    fn handle(&mut self, msg: Msg, qh: &QueueHandle<Self>) {
        match msg {
            Msg::Voice(v) => {
                for m in &v.members {
                    if self.requested.insert(m.id.clone()) {
                        let _ = self.avatar_tx.send((m.id.clone(), m.avatar.clone()));
                    }
                }
                if v.channel != self.voice.channel {
                    match &v.channel {
                        Some(_) => eprintln!("voice: joined a call ({} people)", v.members.len()),
                        None => eprintln!("voice: left the call"),
                    }
                }
                self.in_voice.store(v.channel.is_some(), Ordering::Relaxed);
                self.voice = v;
            }
            Msg::Fullscreen(fs, out) => {
                eprintln!("fullscreen app focused: {}", if fs { format!("yes ({out})") } else { "no".into() });
                self.fullscreen = fs;
                self.fs_output = out;
            }
            Msg::Avatar(id, pm) => {
                self.avatars.insert(id, pm);
            }
            Msg::Streams(st, at) => {
                if st.live != self.streams.live || st.viewers != self.streams.viewers {
                    eprintln!("screen shares: {} live, {} watching you", st.live.len(), st.viewers.len());
                }
                self.streams = st;
                self.streams_at = Some(at);
            }
            Msg::Tick => {
                if self.streams_at.is_none_or(|t| t.elapsed() < streams::STALE) {
                    return;
                }
                eprintln!("vencord plugin: no data for {}s, clearing screen shares", streams::STALE.as_secs());
                self.streams = Streams::default();
                self.streams_at = None;
            }
        }
        self.update(qh);
    }

    /// Show, move, resize or hide the overlay to match the current state.
    fn update(&mut self, qh: &QueueHandle<Self>) {
        let members = visible_members(&self.voice, self.opts.only_speaking);
        let show = (self.fullscreen || self.opts.always) && self.voice.channel.is_some() && !members.is_empty();
        let want_output = if self.fullscreen { self.fs_output.clone() } else { String::new() };
        let (w, h) = self.renderer.measure(&members, &self.streams);
        let (pt, pb) = self.pad();
        let size = (w, h + pt + pb);

        if !show || self.overlay.as_ref().is_some_and(|o| o.output != want_output) {
            self.overlay = None; // dropping destroys the layer surface
        }
        if !show {
            return;
        }
        match &mut self.overlay {
            None => {
                let (wl_out, scale) = self
                    .output_state
                    .outputs()
                    .find_map(|o| {
                        let info = self.output_state.info(&o)?;
                        (info.name.as_deref() == Some(want_output.as_str())).then_some((o, info.scale_factor))
                    })
                    .map_or((None, 1), |(o, s)| (Some(o), s));
                let wl = self.compositor.create_surface(qh);
                let surface = self.layer_shell.create_layer_surface(
                    qh,
                    wl,
                    Layer::Overlay,
                    Some("discord-fs-overlay"),
                    wl_out.as_ref(),
                );
                surface.set_anchor(self.opts.anchor);
                let m = self.opts.margin;
                surface.set_margin(m, m, m, m);
                surface.set_exclusive_zone(-1);
                surface.set_keyboard_interactivity(KeyboardInteractivity::None);
                if let Ok(r) = Region::new(&self.compositor) {
                    surface.set_input_region(Some(r.wl_region())); // empty: fully click-through
                }
                surface.set_size(size.0, size.1);
                surface.commit();
                self.overlay = Some(Overlay { surface, output: want_output, configured: false, size, scale });
            }
            Some(o) if o.size != size => {
                o.size = size;
                o.surface.set_size(size.0, size.1);
                o.surface.commit(); // redraw happens on the configure that follows
            }
            Some(_) => self.draw(),
        }
    }

    /// (top, bottom) padding in logical px that moves a vertically centred list.
    fn pad(&self) -> (u32, u32) {
        let centred = !self.opts.anchor.intersects(Anchor::TOP | Anchor::BOTTOM);
        let d = 2 * self.opts.offset_y.unsigned_abs();
        match self.opts.offset_y {
            o if !centred || o == 0 => (0, 0),
            o if o > 0 => (0, d),
            _ => (d, 0),
        }
    }

    fn draw(&mut self) {
        let Some(o) = &self.overlay else { return };
        if !o.configured {
            return;
        }
        let s = o.scale.max(1);
        let (w, h) = (o.size.0 as i32 * s, o.size.1 as i32 * s);
        // Transparent padding above/below the list shifts a centred surface's content.
        let (pt, pb) = self.pad();
        let (pt, pb) = (pt as i32 * s, pb as i32 * s);
        let Some(mut pm) = Pixmap::new(w as u32, (h - pt - pb).max(1) as u32) else { return };
        let members = visible_members(&self.voice, self.opts.only_speaking);
        self.renderer.draw(&mut pm, &members, &self.streams, &self.avatars, s as f32);

        let Ok((buffer, canvas)) = self.pool.create_buffer(w, h, w * 4, wl_shm::Format::Argb8888) else {
            return;
        };
        canvas.fill(0);
        let start = ((pt * w * 4) as usize).min(canvas.len());
        let body = &mut canvas[start..];
        for (d, p) in body.chunks_exact_mut(4).zip(pm.data().chunks_exact(4)) {
            d.copy_from_slice(&[p[2], p[1], p[0], p[3]]); // RGBA -> little-endian ARGB
        }
        let wl = o.surface.wl_surface();
        let _ = o.surface.set_buffer_scale(s as u32);
        wl.damage_buffer(0, 0, w, h);
        if buffer.attach_to(wl).is_ok() {
            o.surface.commit();
        }
    }
}

impl CompositorHandler for App {
    fn scale_factor_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, f: i32) {
        if let Some(o) = &mut self.overlay {
            if o.scale != f {
                o.scale = f;
                self.draw();
            }
        }
    }
    fn transform_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: wl_output::Transform) {}
    fn frame(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: u32) {}
    fn surface_enter(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: &wl_output::WlOutput) {}
    fn surface_leave(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: &wl_output::WlOutput) {}
}

impl OutputHandler for App {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.output_state
    }
    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
}

impl LayerShellHandler for App {
    fn closed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &LayerSurface) {
        // e.g. its output was unplugged; recreated on the next state change.
        self.overlay = None;
    }
    fn configure(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &LayerSurface, c: LayerSurfaceConfigure, _: u32) {
        if let Some(o) = &mut self.overlay {
            o.configured = true;
            if c.new_size.0 > 0 && c.new_size.1 > 0 {
                o.size = c.new_size;
            }
        }
        self.draw();
    }
}

impl ShmHandler for App {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

delegate_registry!(App);
impl ProvidesRegistryState for App {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry_state
    }
    registry_handlers![OutputState];
}
smithay_client_toolkit::delegate_dispatch2!(App);

fn snapshot(path: &str) {
    let mut r = render::Renderer::new();
    let voice = demo_voice();
    let members: Vec<&Member> = voice.members.iter().collect();
    let st = demo_streams();
    let (w, h) = r.measure(&members, &st);
    let mut pm = Pixmap::new(w, h).unwrap();
    r.draw(&mut pm, &members, &st, &HashMap::new(), 1.0);
    pm.save_png(path).expect("write png");
    println!("wrote {path} ({w}x{h})");
}

fn main() {
    let opts = parse_args();
    if let Some(p) = &opts.snapshot {
        return snapshot(p);
    }

    let conn = Connection::connect_to_env().unwrap_or_else(|e| die(&format!("no Wayland session: {e}")));
    let (globals, queue) = registry_queue_init(&conn).expect("wayland registry");
    let qh = queue.handle();
    let compositor = CompositorState::bind(&globals, &qh).expect("wl_compositor missing");
    let layer_shell = LayerShell::bind(&globals, &qh).unwrap_or_else(|_| die("compositor lacks wlr-layer-shell"));
    let shm = Shm::bind(&globals, &qh).expect("wl_shm missing");
    let pool = SlotPool::new(64 * 1024, &shm).expect("shm pool");

    let mut event_loop: EventLoop<App> = EventLoop::try_new().expect("event loop");
    let lh = event_loop.handle();
    WaylandSource::new(conn.clone(), queue).insert(lh.clone()).expect("wayland source");

    let (tx, rx) = channel::channel::<Msg>();
    lh.insert_source(rx, |ev, _, app: &mut App| {
        if let channel::Event::Msg(m) = ev {
            let qh = app.qh.clone();
            app.handle(m, &qh);
        }
    })
    .expect("channel source");

    // Fullscreen watcher (KWin script -> D-Bus -> us).
    let bus = match kwin::start(tx.clone()) {
        Ok(c) => Some(c),
        Err(e) => {
            eprintln!("fullscreen detection unavailable ({e}); use --always");
            None
        }
    };
    {
        let bus = bus.clone();
        let mut sigs = signal_hook::iterator::Signals::new([signal_hook::consts::SIGINT, signal_hook::consts::SIGTERM])
            .expect("signals");
        std::thread::spawn(move || {
            if sigs.forever().next().is_some() {
                if let Some(b) = &bus {
                    kwin::stop(b);
                }
                std::process::exit(0);
            }
        });
    }

    // Avatars + Discord.
    let (avatar_tx, avatar_rx) = mpsc::channel();
    {
        let tx = tx.clone();
        std::thread::spawn(move || discord::avatars(avatar_rx, move |m| { let _ = tx.send(m); }));
    }
    let in_voice = Arc::new(AtomicBool::new(false));
    if let (Some(dir), false) = (opts.vencord.clone(), opts.demo) {
        let iv = in_voice.clone();
        std::thread::spawn(move || inject::watch(dir, iv));
    }
    if opts.demo {
        let _ = tx.send(Msg::Voice(demo_voice()));
        // Far-future timestamp so the demo data never goes stale.
        let _ = tx.send(Msg::Streams(demo_streams(), Instant::now() + Duration::from_secs(1 << 30)));
    } else {
        // Screen shares from the Vencord plugin, plus a staleness check.
        let t = tx.clone();
        std::thread::spawn(move || streams::serve(move |m| { let _ = t.send(m); }));
        let t = tx.clone();
        std::thread::spawn(move || loop {
            std::thread::sleep(Duration::from_secs(5));
            if t.send(Msg::Tick).is_err() {
                break;
            }
        });
        let tx = tx.clone();
        std::thread::spawn(move || discord::run(move |m| { let _ = tx.send(m); }));
    }

    let mut app = App {
        registry_state: RegistryState::new(&globals),
        output_state: OutputState::new(&globals, &qh),
        compositor,
        layer_shell,
        shm,
        pool,
        overlay: None,
        fullscreen: false,
        fs_output: String::new(),
        voice: Voice::default(),
        streams: Streams::default(),
        streams_at: None,
        in_voice,
        avatars: HashMap::new(),
        requested: HashSet::new(),
        avatar_tx,
        renderer: render::Renderer::new(),
        opts,
        qh,
    };
    loop {
        event_loop.dispatch(None, &mut app).expect("event loop");
    }
}
