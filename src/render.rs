//! CPU drawing of the voice list into a pixmap (tiny-skia + fontdue).

use std::collections::HashMap;

use fontdue::{Font, FontSettings, Metrics};
use tiny_skia::{
    Color, FillRule, FilterQuality, Paint, PathBuilder, Pattern, Pixmap, SpreadMode, Stroke, Transform,
};

use crate::discord::Member;
use crate::streams::Streams;

// Layout, in logical pixels.
const ROW_H: f32 = 34.0;
const AV: f32 = 28.0;
const PILL_X: f32 = AV + 8.0;
const PILL_H: f32 = 24.0;
const FONT_PX: f32 = 14.0;
const ICON: f32 = 14.0;
const LIVE_PX: f32 = 10.0;
const LIVE_H: f32 = 14.0;
const LIVE_PAD: f32 = 5.0;
const MAX_NAME_W: f32 = 200.0;
pub const MAX_ROWS: usize = 12;

const GREEN: (u8, u8, u8) = (0x23, 0xa5, 0x5a);
const RED: (u8, u8, u8) = (0xf2, 0x3f, 0x43);
const LIVE_RED: (u8, u8, u8) = (0xed, 0x42, 0x45);
const EYE: (u8, u8, u8) = (0xdb, 0xde, 0xe1);

pub struct Renderer {
    font: Font,
    glyphs: HashMap<(char, u32), (Metrics, Vec<u8>)>,
}

fn paint(c: (u8, u8, u8), a: f32) -> Paint<'static> {
    let mut p = Paint::default();
    p.set_color(Color::from_rgba8(c.0, c.1, c.2, (a * 255.0) as u8));
    p.anti_alias = true;
    p
}

fn rrect(x: f32, y: f32, w: f32, h: f32, r: f32) -> tiny_skia::Path {
    let mut pb = PathBuilder::new();
    pb.move_to(x + r, y);
    pb.line_to(x + w - r, y);
    pb.quad_to(x + w, y, x + w, y + r);
    pb.line_to(x + w, y + h - r);
    pb.quad_to(x + w, y + h, x + w - r, y + h);
    pb.line_to(x + r, y + h);
    pb.quad_to(x, y + h, x, y + h - r);
    pb.line_to(x, y + r);
    pb.quad_to(x, y, x + r, y);
    pb.close();
    pb.finish().unwrap()
}

fn line(pb: &mut PathBuilder, a: (f32, f32), b: (f32, f32)) {
    pb.move_to(a.0, a.1);
    pb.line_to(b.0, b.1);
}

impl Renderer {
    pub fn new() -> Self {
        let path = std::process::Command::new("fc-match")
            .args(["-f", "%{file}", "sans-serif:semibold"])
            .output()
            .ok()
            .and_then(|o| String::from_utf8(o.stdout).ok())
            .filter(|p| !p.is_empty())
            .unwrap_or_else(|| "/usr/share/fonts/noto/NotoSans-Bold.ttf".into());
        let data = std::fs::read(&path).unwrap_or_else(|e| panic!("cannot read font {path}: {e}"));
        let font = Font::from_bytes(data, FontSettings::default()).expect("bad font");
        Renderer { font, glyphs: HashMap::new() }
    }

    fn text_width(&self, s: &str, px: f32) -> f32 {
        s.chars().map(|c| self.font.metrics(c, px).advance_width).sum()
    }

    /// Cut a name to fit `MAX_NAME_W`, adding an ellipsis.
    fn fit(&self, name: &str) -> String {
        if self.text_width(name, FONT_PX) <= MAX_NAME_W {
            return name.to_owned();
        }
        let budget = MAX_NAME_W - self.text_width("…", FONT_PX);
        let mut w = 0.0;
        let mut out = String::new();
        for c in name.chars() {
            w += self.font.metrics(c, FONT_PX).advance_width;
            if w > budget {
                break;
            }
            out.push(c);
        }
        out.push('…');
        out
    }

    fn live_w(&self) -> f32 {
        self.text_width("LIVE", LIVE_PX) + 2.0 * LIVE_PAD
    }

    fn pill_w(&self, m: &Member, st: &Streams) -> f32 {
        let icons = m.muted as u8 + m.deafened as u8 + st.viewers.contains(&m.id) as u8;
        let live = if st.live.contains(&m.id) { self.live_w() + 6.0 } else { 0.0 };
        16.0 + self.text_width(&self.fit(&m.name), FONT_PX) + icons as f32 * (ICON + 4.0) + live
    }

    /// Logical size needed for these rows.
    pub fn measure(&self, members: &[&Member], st: &Streams) -> (u32, u32) {
        let w = members.iter().map(|m| PILL_X + self.pill_w(m, st)).fold(PILL_X + 40.0, f32::max);
        ((w + 2.0).ceil() as u32, (members.len() as f32 * ROW_H).ceil().max(1.0) as u32)
    }

    pub fn draw(&mut self, pm: &mut Pixmap, members: &[&Member], st: &Streams, avatars: &HashMap<String, Pixmap>, s: f32) {
        pm.fill(Color::TRANSPARENT);
        let t = Transform::from_scale(s, s);
        for (i, m) in members.iter().enumerate() {
            let y = i as f32 * ROW_H + (ROW_H - AV) / 2.0;
            let (cx, cy, r) = (1.0 + AV / 2.0, y + AV / 2.0, AV / 2.0);

            // Avatar (circle-clipped via a pattern shader), or a plain disc while loading.
            let circle = PathBuilder::from_circle(cx, cy, r - 1.0).unwrap();
            match avatars.get(&m.id) {
                Some(img) => {
                    let k = (AV - 2.0) / img.width() as f32;
                    let mut p = Paint::default();
                    p.anti_alias = true;
                    p.shader = Pattern::new(
                        img.as_ref(),
                        SpreadMode::Pad,
                        FilterQuality::Bicubic,
                        if m.speaking { 1.0 } else { 0.8 },
                        Transform::from_scale(k, k).post_translate(2.0, y + 1.0),
                    );
                    pm.fill_path(&circle, &p, FillRule::Winding, t, None);
                }
                None => pm.fill_path(&circle, &paint((0x58, 0x65, 0xf2), 1.0), FillRule::Winding, t, None),
            }
            if m.speaking {
                let ring = PathBuilder::from_circle(cx, cy, r - 0.5).unwrap();
                let st = Stroke { width: 2.0, ..Default::default() };
                pm.stroke_path(&ring, &paint(GREEN, 1.0), &st, t, None);
            }

            // Name pill.
            let py = i as f32 * ROW_H + (ROW_H - PILL_H) / 2.0;
            let pw = self.pill_w(m, st);
            pm.fill_path(&rrect(PILL_X, py, pw, PILL_H, 6.0), &paint((0x11, 0x12, 0x14), 0.8), FillRule::Winding, t, None);
            let name = self.fit(&m.name);
            let lm = self.font.horizontal_line_metrics(FONT_PX).unwrap();
            let baseline = py + (PILL_H - (lm.ascent - lm.descent)) / 2.0 + lm.ascent;
            let alpha = if m.speaking { 1.0 } else { 0.72 };
            self.text(pm, &name, (PILL_X + 8.0) * s, baseline * s, FONT_PX * s, alpha);

            // Mute / deafen icons, red, after the name.
            let mut ix = PILL_X + 8.0 + self.text_width(&name, FONT_PX) + 4.0;
            let iy = py + (PILL_H - ICON) / 2.0;
            if m.muted {
                icon_mic_off(pm, ix, iy, t);
                ix += ICON + 4.0;
            }
            if m.deafened {
                icon_deaf(pm, ix, iy, t);
                ix += ICON + 4.0;
            }
            // Eye: this person is watching your screen share.
            if st.viewers.contains(&m.id) {
                icon_eye(pm, ix, iy, t);
                ix += ICON + 4.0;
            }
            // Red LIVE badge: this person is screen sharing.
            if st.live.contains(&m.id) {
                let bx = ix + 2.0;
                let by = py + (PILL_H - LIVE_H) / 2.0;
                pm.fill_path(&rrect(bx, by, self.live_w(), LIVE_H, 3.0), &paint(LIVE_RED, 1.0), FillRule::Winding, t, None);
                let lm = self.font.horizontal_line_metrics(LIVE_PX).unwrap();
                let bl = by + (LIVE_H - (lm.ascent - lm.descent)) / 2.0 + lm.ascent;
                self.text(pm, "LIVE", (bx + LIVE_PAD) * s, bl * s, LIVE_PX * s, 1.0);
            }
        }
    }

    /// Blend white text with coverage from fontdue into the premultiplied pixmap.
    fn text(&mut self, pm: &mut Pixmap, s: &str, x: f32, baseline: f32, px: f32, alpha: f32) {
        let (w, h) = (pm.width() as i32, pm.height() as i32);
        let data = pm.data_mut();
        let mut pen = x;
        for c in s.chars() {
            let key = (c, px.to_bits());
            let font = &self.font;
            let (m, cov) = self.glyphs.entry(key).or_insert_with(|| font.rasterize(c, px));
            let gx = (pen + m.xmin as f32).round() as i32;
            let gy = (baseline - m.height as f32 - m.ymin as f32).round() as i32;
            for row in 0..m.height as i32 {
                for col in 0..m.width as i32 {
                    let (dx, dy) = (gx + col, gy + row);
                    if dx < 0 || dy < 0 || dx >= w || dy >= h {
                        continue;
                    }
                    let a = cov[(row * m.width as i32 + col) as usize] as f32 / 255.0 * alpha;
                    if a <= 0.0 {
                        continue;
                    }
                    let i = ((dy * w + dx) * 4) as usize;
                    for ch in 0..4 {
                        let d = data[i + ch] as f32;
                        data[i + ch] = (255.0 * a + d * (1.0 - a)).round() as u8;
                    }
                }
            }
            pen += m.advance_width;
        }
    }
}

fn icon_mic_off(pm: &mut Pixmap, x: f32, y: f32, t: Transform) {
    let red = paint(RED, 1.0);
    let st = Stroke { width: 1.6, line_cap: tiny_skia::LineCap::Round, ..Default::default() };
    pm.fill_path(&rrect(x + 4.5, y + 0.5, 5.0, 8.5, 2.5), &red, FillRule::Winding, t, None);
    let mut pb = PathBuilder::new();
    pb.move_to(x + 2.0, y + 6.5);
    pb.quad_to(x + 2.0, y + 11.0, x + 7.0, y + 11.0);
    pb.quad_to(x + 12.0, y + 11.0, x + 12.0, y + 6.5);
    line(&mut pb, (x + 7.0, y + 11.0), (x + 7.0, y + 13.5));
    line(&mut pb, (x + 1.0, y + 1.0), (x + 13.0, y + 13.0));
    pm.stroke_path(&pb.finish().unwrap(), &red, &st, t, None);
}

fn icon_deaf(pm: &mut Pixmap, x: f32, y: f32, t: Transform) {
    let red = paint(RED, 1.0);
    let st = Stroke { width: 1.6, line_cap: tiny_skia::LineCap::Round, ..Default::default() };
    let mut pb = PathBuilder::new();
    pb.move_to(x + 2.0, y + 9.0);
    pb.cubic_to(x + 2.0, y + 1.0, x + 12.0, y + 1.0, x + 12.0, y + 9.0);
    line(&mut pb, (x + 1.0, y + 1.0), (x + 13.0, y + 13.0));
    pm.stroke_path(&pb.finish().unwrap(), &red, &st, t, None);
    pm.fill_path(&rrect(x + 0.5, y + 8.0, 3.5, 5.5, 1.2), &red, FillRule::Winding, t, None);
    pm.fill_path(&rrect(x + 10.0, y + 8.0, 3.5, 5.5, 1.2), &red, FillRule::Winding, t, None);
}

fn icon_eye(pm: &mut Pixmap, x: f32, y: f32, t: Transform) {
    let c = paint(EYE, 1.0);
    let st = Stroke { width: 1.5, ..Default::default() };
    let mut pb = PathBuilder::new();
    pb.move_to(x + 0.5, y + 7.0);
    pb.quad_to(x + 7.0, y - 1.5, x + 13.5, y + 7.0);
    pb.quad_to(x + 7.0, y + 15.5, x + 0.5, y + 7.0);
    pb.close();
    pm.stroke_path(&pb.finish().unwrap(), &c, &st, t, None);
    pm.fill_path(&PathBuilder::from_circle(x + 7.0, y + 7.0, 2.4).unwrap(), &c, FillRule::Winding, t, None);
}
