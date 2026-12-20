//! The player's sound: what this libmpv can do, and what the player hands over to be saved.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, Mutex, OnceLock};
use std::time::{Duration, Instant};

use corrent_core::audio_fx::{AudioFx, Band, Caps, FILTERS, Loudness};
use corrent_core::config::Playback;
use corrent_mpv::{Mpv, Node};
use egui::{Color32, CornerRadius, Rect, Ui, pos2, vec2};

use super::glass::{self, Backdrop, Tone};

static PROBED: OnceLock<Caps> = OnceLock::new();
static PROBING: AtomicBool = AtomicBool::new(false);
static ASSUMED: LazyLock<Caps> = LazyLock::new(Caps::assumed);

/// What this libmpv can do, for use on the UI thread: the first call starts the probe in the
/// background, and until it has answered everything is assumed to be there.
pub fn caps() -> &'static Caps {
    if let Some(c) = PROBED.get() {
        return c;
    }
    if !PROBING.swap(true, Ordering::Relaxed) {
        let started = std::thread::Builder::new().name("mpv-filter-probe".into()).spawn(|| match probe() {
            Ok(c) => {
                tracing::debug!("sound filters: {:?}", c);
                let _ = PROBED.set(c);
            }
            Err(e) => tracing::debug!("sound filter probe: {e}"),
        });
        if let Err(e) = started {
            tracing::debug!("sound filter probe: {e}");
        }
    }
    &ASSUMED
}

/// Asks a headless mpv: the bridged form of a filter (`@probe:name`) is refused when the name is
/// unknown, while `lavfi=[graph]` text would pass, being read only when it runs. Blocking.
fn probe() -> Result<Caps, corrent_mpv::Error> {
    let mpv = Mpv::headless(&[("ao", "null")])?;
    // Without this answer the rest would say nothing.
    if mpv.set_property("af", "@probe:nosuchfilter_xyz").is_ok() {
        return Ok(Caps::assumed());
    }
    let filters = FILTERS
        .iter()
        .filter(|f| mpv.set_property("af", &format!("@probe:{f}")).is_ok())
        .map(|f| f.to_string())
        .collect();
    let list = mpv.get("command-list")?;
    let target = list.as_array().iter().any(|c| {
        c.get("name").and_then(Node::as_str) == Some("af-command")
            && c.get("args")
                .is_some_and(|a| a.as_array().iter().any(|a| a.get("name").and_then(Node::as_str) == Some("target")))
    });
    Ok(Caps { filters, target })
}

/// A closing player has no way to the settings, so what is left to save waits here for the next
/// frame.
static VOLUME: Mutex<Option<(f32, bool)>> = Mutex::new(None);
static SOUND: Mutex<Option<Playback>> = Mutex::new(None);

pub(super) fn post_sound(playback: Playback) {
    *crate::util::lock(&SOUND) = Some(playback);
}

pub(super) fn take_sound() -> Option<Playback> {
    crate::util::lock(&SOUND).take()
}

pub(super) fn post_volume(volume: f32, muted: bool) {
    *crate::util::lock(&VOLUME) = Some((volume, muted));
}

pub(super) fn take_volume() -> Option<(f32, bool)> {
    crate::util::lock(&VOLUME).take()
}

/// How long a peak stays up.
const PEAK_HOLD: Duration = Duration::from_secs(3);
/// 10 s of momentary loudness, at the 10 readings a second that come in.
const HISTORY: usize = 100;
/// Under this, a loudness reading means "not measured yet" (`ebur128` says -120.7).
const NOT_YET: f32 = -70.0;
/// The level at the bottom of the bars.
const FLOOR: f32 = -60.0;

/// What the metering filters last said. Values are in dB (dBFS, LUFS, dBTP), `None` until known.
#[derive(Clone, Debug, Default)]
pub struct Meters {
    pub momentary: Option<f32>,
    pub short_term: Option<f32>,
    pub integrated: Option<f32>,
    pub range: Option<f32>,
    pub rms: Vec<f32>,
    pub peak: Vec<f32>,
    /// True peak per channel, with what is held of it.
    pub true_peak: Vec<f32>,
    pub peak_hold: Vec<(f32, Option<Instant>)>,
    /// -1 to 1; stereo only.
    pub correlation: Option<f32>,
    /// RMS across channels in front of the effects.
    pub rms_in: Option<f32>,
    /// The momentary loudness of the last 10 s.
    pub history: VecDeque<f32>,
    history_at: Option<Instant>,
}

fn number(meta: &Node, key: &str) -> Option<f32> {
    match meta.get(key)? {
        Node::String(s) => s.parse().ok(),
        other => other.as_f64().map(|v| v as f32),
    }
}

/// `prefix` + 1, 2, … + `suffix`, as long as the keys go on.
fn per_channel(meta: &Node, first: usize, key: impl Fn(usize) -> String) -> Vec<f32> {
    (first..).map_while(|i| number(meta, &key(i))).collect()
}

fn mean_power_db(levels: &[f32]) -> Option<f32> {
    if levels.is_empty() {
        return None;
    }
    let sum: f32 = levels.iter().map(|l| 10f32.powf(l.max(-150.0) / 10.0)).sum();
    Some(10.0 * (sum / levels.len() as f32).log10())
}

impl Meters {
    /// `af-metadata/out`.
    pub fn read_output(&mut self, meta: &Node, now: Instant) {
        if !matches!(meta, Node::Map(_)) {
            return;
        }
        let loudness = |key: &str| number(meta, key).filter(|v| *v > NOT_YET);
        if number(meta, "lavfi.r128.M").is_some() {
            self.momentary = loudness("lavfi.r128.M");
            self.short_term = loudness("lavfi.r128.S");
            self.integrated = loudness("lavfi.r128.I");
            self.range = number(meta, "lavfi.r128.LRA");
        }
        self.correlation = number(meta, "lavfi.aphasemeter.phase");
        let rms = per_channel(meta, 1, |i| format!("lavfi.astats.{i}.RMS_level"));
        if !rms.is_empty() {
            self.rms = rms;
            self.peak = per_channel(meta, 1, |i| format!("lavfi.astats.{i}.Peak_level"));
        }
        // Linear, and from 0.
        let true_peak: Vec<f32> = per_channel(meta, 0, |i| format!("lavfi.r128.true_peaks_ch{i}"))
            .into_iter()
            .map(|v| if v > 0.0 { 20.0 * v.log10() } else { f32::NEG_INFINITY })
            .collect();
        if !true_peak.is_empty() {
            self.peak_hold.resize(true_peak.len(), (f32::NEG_INFINITY, None));
            for (hold, now_level) in self.peak_hold.iter_mut().zip(&true_peak) {
                let over = hold.1.is_none_or(|t| now.saturating_duration_since(t) >= PEAK_HOLD);
                if *now_level >= hold.0 || over {
                    *hold = (*now_level, Some(now));
                }
            }
            self.true_peak = true_peak;
        }
        if let Some(m) = self.momentary
            && self.history_at.is_none_or(|t| now.saturating_duration_since(t) >= Duration::from_millis(95))
        {
            self.history_at = Some(now);
            if self.history.len() >= HISTORY {
                self.history.pop_front();
            }
            self.history.push_back(m);
        }
    }

    /// `af-metadata/in`.
    pub fn read_input(&mut self, meta: &Node) {
        self.rms_in = mean_power_db(&per_channel(meta, 1, |i| format!("lavfi.astats.{i}.RMS_level")));
    }

    /// How much quieter the effects made it than they found it, the makeup gain aside. A rough
    /// figure with other effects in the chain.
    pub fn gain_reduction(&self, makeup_db: f32) -> Option<f32> {
        Some((self.rms_in? - mean_power_db(&self.rms)? + makeup_db).max(0.0))
    }
}

/// "s16 48000 Hz 5.1", from `audio-params` or `audio-out-params`.
pub fn audio_format(params: &Node) -> String {
    let text = |k: &str| params.get(k).and_then(Node::as_str).unwrap_or("");
    let rate = params.get("samplerate").and_then(Node::as_i64).unwrap_or(0);
    if rate == 0 {
        return String::new();
    }
    format!("{} {rate} Hz {}", text("format"), text("channels"))
}

/// What the Audio page shows besides the meters.
pub struct MeterInfo<'a> {
    pub layout: &'a str,
    pub chain: &'a [String],
    pub audio_in: &'a str,
    pub audio_out: &'a str,
    pub ao: &'a str,
    pub running: bool,
    pub passthrough: bool,
    /// The compressor's makeup gain, when it runs.
    pub makeup: Option<f32>,
}

/// Short channel names for the usual layouts.
fn channel_names(layout: &str) -> &'static [&'static str] {
    match layout {
        "mono" => &["M"],
        "stereo" => &["L", "R"],
        "5.1" => &["L", "R", "C", "LFE", "BL", "BR"],
        "5.1(side)" => &["L", "R", "C", "LFE", "SL", "SR"],
        "7.1" => &["L", "R", "C", "LFE", "BL", "BR", "SL", "SR"],
        _ => &[],
    }
}

fn lufs(v: Option<f32>) -> String {
    v.map_or_else(|| "—".to_string(), |v| format!("{v:.1}"))
}

fn level_x(r: Rect, db: f32) -> f32 {
    let f = if db.is_finite() { ((db - FLOOR) / -FLOOR).clamp(0.0, 1.0) } else { 0.0 };
    r.left() + r.width() * f
}

/// Paints the Audio page into the top of `area` (a box only as tall as it needs), dropping
/// what doesn't fit `area`'s height. Compact: the numbers without the history and the text lines.
pub fn paint_meters(
    painter: &egui::Painter,
    area: Rect,
    m: &Meters,
    info: &MeterInfo<'_>,
    compact: bool,
    backdrop: &Backdrop,
) {
    let white = Color32::WHITE;
    let dim = Color32::from_white_alpha(170);
    let mono = |size: f32| egui::FontId::monospace(size);
    let pad = 8.0;
    let x = area.left() + pad;
    let right = area.right() - pad;
    let inner = right - x;
    let mut shapes: Vec<egui::Shape> = Vec::new();
    let mut y = area.top() + pad;
    let mut history = None;
    let fits = |y: f32, h: f32| y + h <= area.bottom() - pad;

    if info.passthrough {
        let g = painter.layout(t!("No meters while Dolby and DTS pass through.").to_string(), mono(12.0), dim, inner);
        y += g.size().y;
        shapes.push(egui::Shape::galley(pos2(x, area.top() + pad), g, dim));
    } else {
        // Loudness.
        for (label, v) in [("M", m.momentary), ("S", m.short_term), ("I", m.integrated)] {
            let g = painter.layout_no_wrap(
                format!("{label} {:>6}", lufs(v)),
                mono(if compact { 12.0 } else { 15.0 }),
                white,
            );
            let h = g.size().y;
            let at = match label {
                "M" => x,
                "S" => x + inner / 3.0,
                _ => x + inner * 2.0 / 3.0,
            };
            shapes.push(egui::Shape::galley(pos2(at, y), g, white));
            if label == "I" {
                y += h + 2.0;
            }
        }
        let g = painter.layout_no_wrap(format!("LUFS · LRA {}", lufs(m.range)), mono(11.0), dim);
        y += g.size().y + 4.0;
        shapes.push(egui::Shape::galley(pos2(x, y - g.size().y - 4.0), g, dim));

        // The last 10 s of momentary loudness, -60 to 0.
        if !compact && fits(y, 32.0) {
            let r = Rect::from_min_size(pos2(x, y), vec2(inner, 28.0));
            shapes.push(egui::Shape::rect_filled(r, 2.0, Color32::from_white_alpha(14)));
            history = Some(r);
            y += 32.0;
        }

        // A row per channel: RMS bar, sample peak, held true peak, its number.
        let names = channel_names(info.layout);
        let channels = m.rms.len().max(m.true_peak.len());
        let name_w = 28.0;
        let value_w = 42.0;
        let bars_left = x + name_w;
        let bars_right = right - value_w;
        for i in 0..channels {
            if !fits(y, 14.0) {
                break;
            }
            let name = names.get(i).map_or_else(|| format!("{}", i + 1), |n| n.to_string());
            let g = painter.layout_no_wrap(name, mono(10.0), dim);
            shapes.push(egui::Shape::galley(pos2(x, y), g, dim));
            let r = Rect::from_min_max(pos2(bars_left, y + 2.0), pos2(bars_right, y + 11.0));
            shapes.push(egui::Shape::rect_filled(r, 1.0, Color32::from_white_alpha(22)));
            let rms = m.rms.get(i).copied().unwrap_or(f32::NEG_INFINITY);
            let fill = Rect::from_min_max(r.min, pos2(level_x(r, rms), r.bottom()));
            shapes.push(egui::Shape::rect_filled(fill, 1.0, Color32::from_rgb(88, 190, 130)));
            if let Some(p) = m.peak.get(i) {
                let px = level_x(r, *p);
                shapes.push(egui::Shape::line_segment(
                    [pos2(px, r.top()), pos2(px, r.bottom())],
                    egui::Stroke::new(1.0, Color32::from_rgb(170, 225, 190)),
                ));
            }
            let held = m.peak_hold.get(i).map_or(f32::NEG_INFINITY, |h| h.0);
            let over = held > -1.0;
            let hold_color = if over { Color32::from_rgb(240, 90, 80) } else { white };
            let hx = level_x(r, held);
            shapes.push(egui::Shape::line_segment(
                [pos2(hx, r.top() - 1.0), pos2(hx, r.bottom() + 1.0)],
                egui::Stroke::new(1.5, hold_color),
            ));
            // The -1 dBTP mark.
            let mark = level_x(r, -1.0);
            shapes.push(egui::Shape::line_segment(
                [pos2(mark, r.top()), pos2(mark, r.bottom())],
                egui::Stroke::new(1.0, Color32::from_rgb(240, 180, 80)),
            ));
            let number = if held.is_finite() { format!("{held:+.1}") } else { "−∞".to_string() };
            let g = painter.layout_no_wrap(number, mono(10.0), hold_color);
            let w = g.size().x;
            shapes.push(egui::Shape::galley(pos2(right - w, y), g, hold_color));
            y += 14.0;
        }

        // Correlation, -1 to +1, on stereo.
        if let Some(c) = m.correlation
            && fits(y, 14.0)
        {
            let g = painter.layout_no_wrap("φ".to_string(), mono(10.0), dim);
            shapes.push(egui::Shape::galley(pos2(x, y), g, dim));
            let r = Rect::from_min_max(pos2(bars_left, y + 3.0), pos2(bars_right, y + 10.0));
            shapes.push(egui::Shape::rect_filled(r, 1.0, Color32::from_white_alpha(22)));
            let (mid, at) = (r.center().x, r.center().x + r.width() / 2.0 * c.clamp(-1.0, 1.0));
            let color = if c < 0.0 { Color32::from_rgb(240, 90, 80) } else { Color32::from_rgb(120, 190, 255) };
            shapes.push(egui::Shape::rect_filled(
                Rect::from_min_max(pos2(mid.min(at), r.top()), pos2(mid.max(at), r.bottom())),
                0.0,
                color,
            ));
            let g = painter.layout_no_wrap(format!("{c:+.2}"), mono(10.0), dim);
            let w = g.size().x;
            shapes.push(egui::Shape::galley(pos2(right - w, y), g, dim));
            y += 14.0;
        }

        if let Some(gr) = info.makeup.and_then(|makeup| m.gain_reduction(makeup))
            && fits(y, 14.0)
        {
            let g = painter.layout_no_wrap(t!("Compressor −{db} dB", db = format!("{gr:.1}")), mono(11.0), dim);
            let h = g.size().y;
            shapes.push(egui::Shape::galley(pos2(x, y), g, dim));
            y += h + 2.0;
        }
        if !info.running && fits(y, 16.0) {
            let g = painter.layout_no_wrap(t!("Waiting for sound…").to_string(), mono(11.0), dim);
            let h = g.size().y;
            shapes.push(egui::Shape::galley(pos2(x, y), g, dim));
            y += h + 2.0;
        }

        // What is running, and the way through.
        if !compact {
            let mut lines = Vec::new();
            if !info.chain.is_empty() {
                lines.push(format!("{}: {}", t!("Filters"), info.chain.join(" · ")));
            }
            if !info.audio_in.is_empty() {
                lines.push(format!("{} {}", t!("In"), info.audio_in));
            }
            if !info.audio_out.is_empty() {
                lines.push(format!("{} {} ({})", t!("Out"), info.audio_out, info.ao));
            }
            for line in lines {
                let g = painter.layout(line, mono(11.0), dim, inner);
                let h = g.size().y;
                if !fits(y, h) {
                    break;
                }
                shapes.push(egui::Shape::galley(pos2(x, y), g, dim));
                y += h;
            }
        }
    }
    let back = Rect::from_min_max(area.min, pos2(area.right(), (y + pad).min(area.bottom())));
    painter.extend(backdrop.shapes(back));
    painter.extend(shapes);
    if let Some(r) = history {
        let samples: Vec<f32> = m.history.iter().map(|v| v - FLOOR).collect();
        crate::ui::widgets::paint_series(painter, r, &samples, Color32::from_rgb(120, 190, 255), Some(-FLOOR), true);
    }
}

/// The response of one band at `hz` in dB (the equalizer's own biquad at 48 kHz), for the curve.
pub fn band_response_db(band: &Band, hz: f32) -> f32 {
    use std::f64::consts::PI;
    const RATE: f64 = 48_000.0;
    let (f0, q, gain) = (f64::from(band.hz.max(1)), f64::from(band.q.max(0.01)), f64::from(band.db));
    let a = 10f64.powf(gain / 40.0);
    let w0 = 2.0 * PI * f0.min(RATE * 0.49) / RATE;
    let alpha = w0.sin() / (2.0 * q);
    let (b0, b1, b2) = (1.0 + alpha * a, -2.0 * w0.cos(), 1.0 - alpha * a);
    let (a0, a1, a2) = (1.0 + alpha / a, -2.0 * w0.cos(), 1.0 - alpha / a);
    let w = 2.0 * PI * f64::from(hz) / RATE;
    // |H(e^jw)|² from the coefficients.
    let power = |c0: f64, c1: f64, c2: f64| {
        let re = c0 + c1 * w.cos() + c2 * (2.0 * w).cos();
        let im = c1 * w.sin() + c2 * (2.0 * w).sin();
        re * re + im * im
    };
    (10.0 * (power(b0, b1, b2) / power(a0, a1, a2)).log10()) as f32
}

/// The equalizer in one piece: the combined response, a handle on each band to drag, and only the
/// values that aren't zero. Double-click a band to flatten it; up and down arrows when focused.
#[expect(clippy::indexing_slicing, reason = "`xs` and `responses` have one entry per band")]
fn eq_graph(ui: &mut Ui, tone: &Tone, eq: &mut [Band]) {
    const LABELS: f32 = 16.0;
    const TOP: f32 = 18.0;
    let width = ui.available_width().clamp(200.0, 420.0);
    let (r, _) = ui.allocate_exact_size(vec2(width, 136.0), egui::Sense::hover());
    let plot = Rect::from_min_max(pos2(r.left(), r.top() + TOP), pos2(r.right(), r.bottom() - LABELS));
    let zero = plot.center().y;
    let half = plot.height() / 2.0;
    let y_of = |db: f32| zero - (db / 12.0).clamp(-1.0, 1.0) * half;
    let x_of = |hz: f32| r.left() + r.width() * ((hz.max(1.0) / 20.0).log10() / 3.0).clamp(0.02, 0.98);
    let xs: Vec<f32> = eq.iter().map(|b| x_of(b.hz as f32)).collect();
    let mut readout = None;
    let enabled = ui.is_enabled();
    let responses: Vec<egui::Response> = eq
        .iter_mut()
        .enumerate()
        .map(|(i, b)| {
            let left = if i == 0 { r.left() } else { (xs[i - 1] + xs[i]) / 2.0 };
            let right = xs.get(i + 1).map_or(r.right(), |next| (xs[i] + next) / 2.0);
            let hit = Rect::from_min_max(pos2(left, r.top()), pos2(right, r.bottom()));
            let resp = ui.interact(hit, ui.scope_id().with(("eq-band", i)), egui::Sense::click_and_drag());
            if let Some(p) = resp.interact_pointer_pos() {
                b.db = (((zero - p.y) / half * 12.0 * 2.0).round() / 2.0).clamp(-12.0, 12.0);
            }
            if resp.double_clicked() {
                b.db = 0.0;
            }
            glass::claim_arrows(ui, &resp, false);
            if resp.has_focus() {
                let (up, down) = ui.input(|i| (i.key_pressed(egui::Key::ArrowUp), i.key_pressed(egui::Key::ArrowDown)));
                if up || down {
                    b.db = (b.db + 0.5 * (f32::from(u8::from(up)) - f32::from(u8::from(down)))).clamp(-12.0, 12.0);
                }
            }
            if resp.hovered() || resp.has_focus() || resp.dragged() {
                readout = Some(i);
            }
            let name = t!("{hz} Hz", hz = b.hz).to_string();
            resp.widget_info(|| egui::WidgetInfo::slider(enabled, f64::from(b.db), &name));
            resp
        })
        .collect();

    let painter = ui.painter_at(r);
    painter.rect_filled(r, CornerRadius::same(6), tone.faint);
    if let Some(i) = readout {
        painter.rect_filled(responses[i].rect, CornerRadius::same(6), tone.hover);
        let text = t!("{hz} Hz  {db} dB", hz = eq[i].hz, db = format!("{:+.1}", eq[i].db));
        painter.text(
            pos2(r.center().x, r.top() + 3.0),
            egui::Align2::CENTER_TOP,
            text,
            egui::FontId::monospace(11.0),
            tone.text,
        );
    }
    painter.hline(r.x_range(), zero, egui::Stroke::new(1.0, tone.rail));
    let steps = 96;
    let points: Vec<egui::Pos2> = (0..=steps)
        .map(|i| {
            let t = i as f32 / steps as f32;
            let hz = 20.0 * 1000f32.powf(t);
            let db: f32 = eq.iter().map(|b| band_response_db(b, hz)).sum();
            pos2(r.left() + r.width() * t, y_of(db))
        })
        .collect();
    painter.add(egui::Shape::line(points, egui::Stroke::new(1.5, tone.accent)));
    for (i, b) in eq.iter().enumerate() {
        let at = pos2(xs[i], y_of(b.db));
        painter.circle_filled(at, if readout == Some(i) { 5.0 } else { 3.5 }, tone.text);
        painter.text(
            pos2(xs[i], r.bottom() - 3.0),
            egui::Align2::CENTER_BOTTOM,
            band_label(b.hz),
            egui::FontId::proportional(10.0),
            tone.dim,
        );
        if b.db != 0.0 {
            let (y, align) = if b.db > 0.0 {
                (at.y - 6.0, egui::Align2::CENTER_BOTTOM)
            } else {
                (at.y + 6.0, egui::Align2::CENTER_TOP)
            };
            painter.text(pos2(xs[i], y), align, format!("{:+.1}", b.db), egui::FontId::monospace(9.0), tone.text);
        }
    }
}

fn band_label(hz: u32) -> String {
    if hz >= 1000 { format!("{}k", hz / 1000) } else { hz.to_string() }
}

/// The sound sheet: on/off, presets, equalizer, the effects, then saved sounds and output profiles,
/// each offered only when this libmpv has its filters. Used over the picture, in the mini player
/// and in Settings → Playback. Returns whether something changed.
pub fn sheet(ui: &mut Ui, tone: &Tone, pb: &mut Playback) -> bool {
    let before = pb.clone();
    profile_switch(ui, tone, pb);
    let passthrough = pb.passthrough;
    effects_sheet(ui, tone, pb, passthrough);
    glass::separator(ui, tone);
    let presets: Vec<String> = pb.user_presets.iter().map(|u| u.name.clone()).collect();
    named_section(ui, tone, t!("Saved sounds"), t!("Save these effects"), presets, |name, action| match action {
        Named::Save => pb.save_preset(name),
        Named::Rename(to) => pb.rename_preset(name, to),
        Named::Delete => pb.delete_preset(name),
    });
    let profiles: Vec<String> = pb.profiles.iter().map(|u| u.name.clone()).collect();
    named_section(ui, tone, t!("Output profiles"), t!("Save this output and its effects"), profiles, |name, action| {
        match action {
            Named::Save => pb.save_profile(name),
            Named::Rename(to) => pb.rename_profile(name, to),
            Named::Delete => pb.delete_profile(name),
        }
    });
    *pb != before
}

/// Quick switch between output profiles, when there are any.
fn profile_switch(ui: &mut Ui, tone: &Tone, pb: &mut Playback) {
    if pb.profiles.is_empty() {
        return;
    }
    glass::section(ui, tone, t!("Output"));
    let items: Vec<(String, bool)> =
        pb.profiles.iter().map(|u| (u.name.clone(), pb.active_profile.as_ref() == Some(&u.name))).collect();
    if let Some((name, _)) = glass::chips(ui, tone, &items).and_then(|i| items.get(i)) {
        pb.use_profile(name);
    }
    ui.add_space(4.0);
}

pub(super) enum Named<'a> {
    Save,
    Rename(&'a str),
    Delete,
}

/// A list of saved things, by name: a box for a name with Save, and on each row the same name for a
/// rename, and delete. Closed until asked for.
pub(super) fn named_section(
    ui: &mut Ui,
    tone: &Tone,
    title: &str,
    save_hint: &str,
    names: Vec<String>,
    mut act: impl FnMut(&str, Named<'_>),
) {
    use egui_phosphor::regular as icons;
    glass::disclosure(ui, tone, title, |ui| {
        let id = ui.scope_id().with((title, "name"));
        let mut text: String = ui.data_mut(|d| d.get_temp(id)).unwrap_or_default();
        let typed = text.trim().to_string();
        ui.horizontal(|ui| {
            ui.add(egui::TextEdit::singleline(&mut text).hint_text(t!("Name")).desired_width(150.0));
            ui.add_enabled_ui(!typed.is_empty(), |ui| {
                if glass::button(ui, tone, t!("Save")).on_hover_text(save_hint).clicked() {
                    act(&typed, Named::Save);
                    text.clear();
                }
            });
        });
        for name in &names {
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(name).color(tone.text));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if glass::icon_button(ui, tone, icons::TRASH, t!("Delete")).on_hover_text(t!("Delete")).clicked() {
                        act(name, Named::Delete);
                    }
                    let can_rename = !typed.is_empty() && typed != *name;
                    ui.add_enabled_ui(can_rename, |ui| {
                        let rename = glass::icon_button(ui, tone, icons::PENCIL_SIMPLE, t!("Rename to the name above"))
                            .on_hover_text(t!("Rename to the name above"))
                            .on_disabled_hover_text(t!("Type the new name above"));
                        if rename.clicked() {
                            act(name, Named::Rename(&typed));
                            text.clear();
                        }
                    });
                });
            });
        }
        ui.data_mut(|d| d.insert_temp(id, text));
    });
}

/// The effects part of the sheet.
fn effects_sheet(ui: &mut Ui, tone: &Tone, pb: &mut Playback, passthrough: bool) {
    let saved: Vec<String> = pb.user_presets.iter().map(|u| u.name.clone()).collect();
    let mut use_saved = None;
    let fx = &mut pb.fx;
    let caps = caps();
    let before = fx.clone();
    let mut picked = false;
    if passthrough {
        let text = egui::RichText::new(t!("Processing is off while Dolby and DTS pass through to the receiver."));
        ui.label(text.color(tone.warn));
    }
    ui.add_enabled_ui(!passthrough, |ui| {
        glass::switch(ui, tone, &mut fx.enabled, t!("On (off to compare)"));
        ui.add_space(2.0);
        let mut presets: Vec<(String, bool, Option<&str>)> =
            vec![(t!("Flat").to_string(), !fx.has_effects() && fx.preset.is_none(), None)];
        for (name, label, there) in [
            ("night", t!("Night"), caps.night()),
            ("dialogue", t!("Dialogue"), caps.eq()),
            ("crossfeed", t!("Crossfeed"), caps.crossfeed()),
        ] {
            if there {
                presets.push((label.to_string(), fx.preset.as_deref() == Some(name), Some(name)));
            }
        }
        let builtin = presets.len();
        for name in &saved {
            presets.push((name.clone(), fx.preset.as_deref() == Some(name), None));
        }
        let items: Vec<(&str, bool)> = presets.iter().map(|(l, on, _)| (l.as_str(), *on)).collect();
        if let Some(i) = glass::chips(ui, tone, &items) {
            picked = true;
            if i == 0 {
                fx.flatten();
            } else if let Some(name) = presets.get(i).and_then(|p| p.2) {
                fx.apply_preset(name);
            } else {
                use_saved = saved.get(i - builtin).cloned();
            }
        }
        if caps.eq() {
            ui.add_space(6.0);
            eq_graph(ui, tone, &mut fx.eq);
            ui.add_space(4.0);
        }
        if caps.night() {
            let mut on = fx.night.is_some();
            if glass::switch(ui, tone, &mut on, t!("Night mode"))
                .on_hover_text(t!("Quiet parts come up, loud ones go down."))
                .changed()
            {
                fx.night = on.then(Default::default);
            }
            if let Some(n) = &mut fx.night {
                let d = corrent_core::audio_fx::Night::default();
                let text = format!("{:.0} dB", n.threshold_db);
                glass::slider(ui, tone, t!("Threshold"), &mut n.threshold_db, -60.0..=0.0, 1.0, d.threshold_db, text);
                let text = format!("{:.1}:1", n.ratio);
                glass::slider(ui, tone, t!("Ratio"), &mut n.ratio, 1.0..=20.0, 0.5, d.ratio, text);
                let text = format!("{:.1} dB", n.makeup_db);
                glass::slider(ui, tone, t!("Makeup"), &mut n.makeup_db, 0.0..=24.0, 0.5, d.makeup_db, text);
            }
        }
        if caps.eq() {
            glass::switch(ui, tone, &mut fx.dialogue, t!("Clearer dialogue"))
                .on_hover_text(t!("Lifts voices; on 5.1 also the centre channel."));
        }
        if caps.crossfeed() {
            let mut on = fx.crossfeed.is_some();
            if glass::switch(ui, tone, &mut on, t!("Headphone crossfeed"))
                .on_hover_text(t!("Mixes a little of each side into the other. Stereo sources only."))
                .changed()
            {
                fx.crossfeed = on.then(Default::default);
            }
            if let Some(c) = &mut fx.crossfeed {
                let d = corrent_core::audio_fx::Crossfeed::default();
                let text = format!("{:.2}", c.strength);
                glass::slider(ui, tone, t!("Strength"), &mut c.strength, 0.0..=1.0, 0.05, d.strength, text);
                let text = format!("{:.2}", c.range);
                glass::slider(ui, tone, t!("Range"), &mut c.range, 0.0..=1.0, 0.05, d.range, text);
            }
        }
        if caps.loudness() {
            let mut on = fx.loudness == Loudness::Live;
            if glass::switch(ui, tone, &mut on, t!("Even out loudness"))
                .on_hover_text(t!("A slow leveller: quiet and loud parts come closer. Holds about a second of sound."))
                .changed()
            {
                fx.loudness = if on { Loudness::Live } else { Loudness::Off };
            }
        }
    });
    if caps.meters() {
        glass::switch(ui, tone, &mut fx.meters, t!("Show meters"))
            .on_hover_text(t!("Loudness, peaks and more over the picture (Shift+I). They run only while shown."));
    }
    if *fx != before && !picked {
        // By hand: no longer the preset, and on if an effect changed (the switch itself stays as set).
        let meters_only = AudioFx { meters: before.meters, enabled: before.enabled, ..fx.clone() } == before;
        if !meters_only {
            fx.preset = None;
            fx.enabled = true;
        }
    }
    if let Some(name) = use_saved {
        pb.use_preset(&name);
    }
}

#[cfg(test)]
mod sheet_tests {
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;

    use super::*;

    fn harness(pb: Playback) -> Harness<'static, Playback> {
        let p = crate::ui::theme::Palette::dark(Color32::BLUE);
        Harness::builder()
            .with_size(vec2(360.0, 720.0))
            .with_context_setup(crate::ui::theme::install_fonts)
            .build_ui_state(
                move |ui, pb: &mut Playback| {
                    sheet(ui, &Tone::theme(&p), pb);
                },
                pb,
            )
    }

    #[test]
    fn switches_turn_effects_on_and_a_change_by_hand_leaves_the_preset() {
        let mut pb = Playback::default();
        pb.fx.apply_preset("dialogue");
        let mut h = harness(pb);
        h.run();
        h.get_by_label("Night mode").click();
        h.run();
        assert!(h.state().fx.night.is_some());
        assert_eq!(h.state().fx.preset, None);
        assert!(h.state().fx.enabled);
        h.get_by_label("Even out loudness").click();
        h.run();
        assert_eq!(h.state().fx.loudness, Loudness::Live);
    }

    #[test]
    fn the_on_switch_compares_without_losing_the_effects() {
        let mut pb = Playback::default();
        pb.fx.apply_preset("night");
        let mut h = harness(pb);
        h.run();
        h.get_by_label("On (off to compare)").click();
        h.run();
        assert!(!h.state().fx.enabled);
        assert_eq!(h.state().fx.preset.as_deref(), Some("night"));
        assert!(h.state().fx.night.is_some());
    }

    #[test]
    fn focusing_a_slider_leaves_a_value_off_its_steps_and_the_preset_alone() {
        let mut pb = Playback::default();
        pb.fx.apply_preset("night");
        pb.fx.night.as_mut().unwrap().threshold_db = -23.7;
        pb.fx.enabled = true;
        let mut h = harness(pb);
        h.run();
        h.get_by_label("Threshold").focus();
        h.run();
        assert_eq!(h.state().fx.night.as_ref().unwrap().threshold_db, -23.7);
        assert_eq!(h.state().fx.preset.as_deref(), Some("night"));
    }

    #[test]
    fn a_preset_chip_applies_it_and_flat_clears_it() {
        let mut h = harness(Playback::default());
        h.run();
        h.get_by_label("Night").click();
        h.run();
        assert_eq!(h.state().fx.preset.as_deref(), Some("night"));
        h.get_by_label("Flat").click();
        h.run();
        assert!(!h.state().fx.has_effects());
    }

    #[test]
    fn dragging_a_band_of_the_graph_sets_it_on_half_decibels() {
        let mut h = harness(Playback::default());
        h.run();
        let node = h.get_by_label("1000 Hz");
        let rect = node.rect();
        let centre = rect.center();
        h.drag_at(centre + vec2(0.0, -30.0));
        h.run();
        let db = h.state().fx.eq.iter().find(|b| b.hz == 1000).unwrap().db;
        assert!(db > 0.0 && (db * 2.0).fract() == 0.0, "{db}");
        h.drop_at(centre + vec2(0.0, -30.0));
        h.run();
    }
}

#[cfg(test)]
mod tests {
    use corrent_core::audio_fx::{Crossfeed, Night, Source, af_string, chain, plan};
    use corrent_mpv::{Event, Library};

    use super::*;

    fn play(mpv: &Mpv, url: &str) {
        mpv.command(&["loadfile", url]).unwrap();
        let deadline = Instant::now() + Duration::from_secs(60);
        while Instant::now() < deadline {
            if let Some(Event::PlaybackRestart) = mpv.wait_event(0.1) {
                return;
            }
        }
        panic!("{url} never started");
    }

    fn level(mpv: &Mpv, key: &str, after: f64) -> f64 {
        let deadline = Instant::now() + Duration::from_secs(60);
        while Instant::now() < deadline {
            let at = mpv.get_f64("time-pos").ok().flatten().unwrap_or(0.0);
            if at >= after
                && let Ok(meta) = mpv.get("af-metadata/out")
                && let Some(v) = meta.get(key).and_then(Node::as_str).and_then(|v| v.parse().ok())
            {
                return v;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        panic!("{key} never appeared");
    }

    /// Older libmpvs (CI's distro build) are held to the mechanism, this build to its exact behaviour.
    fn pinned(mpv: &Mpv) -> bool {
        mpv.get_string("mpv-version").is_ok_and(|v| v.starts_with("mpv v0.41"))
    }

    fn labels(mpv: &Mpv) -> Vec<String> {
        mpv.get("af")
            .unwrap()
            .as_array()
            .iter()
            .filter_map(|f| f.get("label").and_then(Node::as_str).map(str::to_string))
            .collect()
    }

    #[test]
    fn the_probe_finds_what_the_chain_uses() {
        if Library::get().is_err() {
            eprintln!("libmpv not found; skipping");
            return;
        }
        let caps = probe().unwrap();
        println!("{caps:?}");
        for f in ["equalizer", "acompressor", "alimiter", "crossfeed", "dynaudnorm", "astats", "ebur128", "aphasemeter"]
        {
            assert!(caps.has(f), "{f}");
        }
        assert!(caps.has("pan") && caps.has("volume"));
        if pinned(&Mpv::headless(&[("ao", "null")]).unwrap()) {
            assert!(caps.target);
        }
    }

    fn with_everything(meters: bool) -> AudioFx {
        let mut fx = AudioFx {
            enabled: true,
            meters,
            night: Some(Night::default()),
            crossfeed: Some(Crossfeed::default()),
            dialogue: true,
            loudness: Loudness::Live,
            ..Default::default()
        };
        fx.eq[2].db = 3.0;
        fx
    }

    /// Everything the builder makes runs on a real libmpv, and every command a plan sends is taken.
    #[test]
    fn built_chains_run_and_their_plans_apply() {
        if Library::get().is_err() {
            eprintln!("libmpv not found; skipping");
            return;
        }
        let caps = Caps::assumed();
        let stereo = Source { channels: Some(2), layout: Some("stereo".into()) };
        let mut fx = with_everything(true);
        let first = chain(&fx, &caps, &stereo);
        let mpv = Mpv::headless(&[("ao", "null"), ("af", &af_string(&first))]).unwrap();
        play(&mpv, "av://lavfi:sine=f=1000:r=48000:d=8,aformat=channel_layouts=stereo");
        level(&mpv, "lavfi.r128.M", 0.2);
        assert_eq!(labels(&mpv), ["gain", "in", "eq", "dyn", "spatial", "norm", "out"]);
        assert_eq!(mpv.get("audio-out-params").unwrap().get("channel-count").and_then(Node::as_i64), Some(2));
        if !probe().unwrap().target {
            return;
        }

        // Values go by command, and each is accepted.
        fx.eq[2].db = 5.0;
        fx.eq[7].db = -2.5;
        fx.night = Some(Night { threshold_db: -30.0, ratio: 2.5, makeup_db: 3.0 });
        fx.crossfeed = Some(Crossfeed { strength: 0.2, range: 0.8 });
        let p = plan(&first, &chain(&fx, &caps, &stereo), true);
        assert_eq!(p.set_af, None);
        assert!(p.commands.len() >= 8, "{:?}", p.commands);
        for [label, option, value, target] in &p.commands {
            let r = mpv.command(&["af-command", label, option, value, target]);
            assert!(r.is_ok(), "af-command {label} {option} {value} {target}: {r:?}");
        }
        // Bypassing too.
        fx.night = None;
        fx.crossfeed = None;
        let q = plan(&p.applied, &chain(&fx, &caps, &stereo), true);
        assert_eq!(q.set_af, None);
        for [label, option, value, target] in &q.commands {
            let r = mpv.command(&["af-command", label, option, value, target]);
            assert!(r.is_ok(), "af-command {label} {option} {value} {target}: {r:?}");
        }
        // And all off leaves no filter.
        let off = plan(&q.applied, &chain(&AudioFx::default(), &caps, &stereo), true);
        mpv.set_property("af", off.set_af.as_deref().unwrap()).unwrap();
        assert!(mpv.get("af").unwrap().as_array().is_empty());
    }

    /// The centre lift on 5.1: the layout stays, and only the centre gains on the others.
    #[test]
    fn dialogue_lifts_the_centre_of_5_1() {
        if Library::get().is_err() {
            eprintln!("libmpv not found; skipping");
            return;
        }
        let url = "av://lavfi:sine=f=1000:r=48000:d=6,aformat=channel_layouts=5.1";
        let source = Source { channels: Some(6), layout: Some("5.1".into()) };
        let mut fx = AudioFx { meters: true, ..Default::default() };
        let plain =
            Mpv::headless(&[("ao", "null"), ("af", &af_string(&chain(&fx, &Caps::assumed(), &source)))]).unwrap();
        play(&plain, url);
        let before = level(&plain, "lavfi.astats.3.RMS_level", 1.0);
        fx.apply_preset("dialogue");
        fx.meters = true;
        let af = af_string(&chain(&fx, &Caps::assumed(), &source));
        assert!(af.contains("pan=5.1|"), "{af}");
        let mpv = Mpv::headless(&[("ao", "null"), ("af", &af)]).unwrap();
        play(&mpv, url);
        let after = level(&mpv, "lavfi.astats.3.RMS_level", 1.0);
        let out = mpv.get("audio-out-params").unwrap();
        println!("centre {before} -> {after}, {out:?}");
        assert_eq!(out.get("channel-count").and_then(Node::as_i64), Some(6));
        if pinned(&mpv) {
            assert_eq!(out.get("channels").and_then(Node::as_str), Some("5.1"));
        }
        // -7 dB headroom, +4 dB centre, and a 1 kHz tone is on the skirt of +3 dB at 2.5 kHz.
        let change = after - before;
        assert!((-3.5..=0.0).contains(&change), "{change}");
    }

    /// Nothing on: nothing runs and no metadata arrives.
    #[test]
    fn off_means_no_filter() {
        if Library::get().is_err() {
            eprintln!("libmpv not found; skipping");
            return;
        }
        let af = corrent_core::config::Playback::default()
            .mpv_options()
            .into_iter()
            .find(|(k, _)| *k == "af")
            .map(|(_, v)| v)
            .unwrap();
        assert_eq!(af, "");
        let mpv = Mpv::headless(&[("ao", "null"), ("af", &af)]).unwrap();
        play(&mpv, "av://lavfi:sine=f=1000:r=48000:d=2");
        assert!(mpv.get("af").unwrap().as_array().is_empty());
        assert!(mpv.get("af-metadata/out").is_err());
        // The source's own format reaches the output untouched.
        if pinned(&mpv) {
            assert_eq!(mpv.get("audio-out-params").unwrap().get("format").and_then(Node::as_str), Some("s16"));
        }
    }

    /// Captured from the pinned libmpv: stereo, with `aphasemeter`.
    fn captured() -> Node {
        let pairs = [
            ("lavfi.aphasemeter.phase", "1.000000"),
            ("lavfi.astats.1.Peak_level", "-21.072762"),
            ("lavfi.astats.1.RMS_level", "-24.066955"),
            ("lavfi.astats.2.Peak_level", "-21.072762"),
            ("lavfi.astats.2.RMS_level", "-24.066955"),
            ("lavfi.r128.I", "-21.070"),
            ("lavfi.r128.LRA", "0.000"),
            ("lavfi.r128.LRA.high", "0.000"),
            ("lavfi.r128.LRA.low", "0.000"),
            ("lavfi.r128.M", "-21.067"),
            ("lavfi.r128.S", "-120.691"),
            ("lavfi.r128.true_peak", "0.088"),
            ("lavfi.r128.true_peaks_ch0", "0.088"),
            ("lavfi.r128.true_peaks_ch1", "0.044"),
        ];
        Node::Map(pairs.iter().map(|(k, v)| (k.to_string(), Node::String(v.to_string()))).collect())
    }

    #[test]
    fn meters_read_what_mpv_sends() {
        let mut m = Meters::default();
        let now = Instant::now();
        m.read_output(&captured(), now);
        assert_eq!(m.momentary, Some(-21.067));
        assert_eq!(m.short_term, None, "-120.7 means not measured yet");
        assert_eq!(m.integrated, Some(-21.07));
        assert_eq!(m.range, Some(0.0));
        assert_eq!(m.rms, [-24.066955, -24.066955]);
        assert_eq!(m.peak, [-21.072762, -21.072762]);
        assert_eq!(m.correlation, Some(1.0));
        // True peak comes linear: 0.088 is -21.1 dBTP.
        assert!((m.true_peak[0] + 21.11).abs() < 0.01, "{:?}", m.true_peak);
        assert!((m.true_peak[1] + 27.13).abs() < 0.01, "{:?}", m.true_peak);
        assert_eq!(m.history.len(), 1);
    }

    #[test]
    fn silence_and_nonsense_are_harmless() {
        let mut m = Meters::default();
        let now = Instant::now();
        m.read_output(&Node::None, now);
        m.read_output(&Node::Map(Default::default()), now);
        assert!(m.rms.is_empty() && m.momentary.is_none());
        let silent = Node::Map(
            [
                ("lavfi.astats.1.RMS_level", "-inf"),
                ("lavfi.astats.1.Peak_level", "-inf"),
                ("lavfi.r128.M", "-120.691"),
                ("lavfi.r128.true_peaks_ch0", "0.000"),
                ("lavfi.astats.2.RMS_level", "garbage"),
            ]
            .iter()
            .map(|(k, v)| (k.to_string(), Node::String(v.to_string())))
            .collect(),
        );
        m.read_output(&silent, now);
        assert_eq!(m.rms, [f32::NEG_INFINITY], "up to the one that doesn't read");
        assert_eq!(m.momentary, None);
        assert_eq!(m.true_peak, [f32::NEG_INFINITY]);
        assert_eq!(m.history.len(), 0);
        assert_eq!(m.gain_reduction(0.0), None);
    }

    #[test]
    fn a_true_peak_is_held_for_three_seconds() {
        let meta = |linear: &str| {
            Node::Map(
                [("lavfi.r128.true_peaks_ch0".to_string(), Node::String(linear.to_string()))].into_iter().collect(),
            )
        };
        let mut m = Meters::default();
        let t0 = Instant::now();
        m.read_output(&meta("0.5"), t0);
        let high = m.peak_hold[0].0;
        m.read_output(&meta("0.1"), t0 + Duration::from_secs(2));
        assert_eq!(m.peak_hold[0].0, high, "still held");
        assert!(m.true_peak[0] < high);
        m.read_output(&meta("0.1"), t0 + Duration::from_millis(3100));
        assert!(m.peak_hold[0].0 < high, "let go");
        // A higher one takes over at once.
        m.read_output(&meta("0.9"), t0 + Duration::from_millis(3200));
        assert!(m.peak_hold[0].0 > high);
    }

    #[test]
    fn the_history_keeps_ten_seconds() {
        let mut m = Meters::default();
        let t0 = Instant::now();
        for i in 0..250u64 {
            m.read_output(&captured(), t0 + Duration::from_millis(i * 100));
        }
        assert_eq!(m.history.len(), HISTORY);
        // Readings closer than the rate it is kept at don't add up.
        let mut m = Meters::default();
        for i in 0..10u64 {
            m.read_output(&captured(), t0 + Duration::from_millis(i));
        }
        assert_eq!(m.history.len(), 1);
    }

    #[test]
    fn gain_reduction_from_in_and_out() {
        let mut m = Meters::default();
        m.read_output(&captured(), Instant::now());
        let input = |rms: &str| {
            Node::Map(
                ["lavfi.astats.1.RMS_level", "lavfi.astats.2.RMS_level"]
                    .iter()
                    .map(|k| (k.to_string(), Node::String(rms.to_string())))
                    .collect(),
            )
        };
        m.read_input(&input("-18.066955"));
        // Came in at -18, went out at -24, with 6 dB of makeup: 12 dB taken.
        let gr = m.gain_reduction(6.0).unwrap();
        assert!((gr - 12.0).abs() < 0.01, "{gr}");
        // Louder than it came in isn't a reduction.
        m.read_input(&input("-30"));
        assert_eq!(m.gain_reduction(0.0), Some(0.0));
    }

    #[test]
    fn formats_read_as_a_line() {
        let params = Node::Map(
            [
                ("format".to_string(), Node::String("s16".into())),
                ("samplerate".to_string(), Node::Int(44100)),
                ("channels".to_string(), Node::String("stereo".into())),
            ]
            .into_iter()
            .collect(),
        );
        assert_eq!(audio_format(&params), "s16 44100 Hz stereo");
        assert_eq!(audio_format(&Node::None), "");
    }

    #[test]
    fn the_curve_matches_the_band() {
        let b = Band { hz: 1000, q: 1.0, db: 6.0 };
        assert!((band_response_db(&b, 1000.0) - 6.0).abs() < 0.01);
        assert!(band_response_db(&b, 20.0).abs() < 0.1, "far away it does nothing");
        assert_eq!(band_response_db(&Band { db: 0.0, ..b }, 500.0), 0.0);
    }
}
