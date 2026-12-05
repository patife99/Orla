//! The FPS panel (F3), top left: a big real frame rate with the frame time,
//! the render and output sizes, the upscaler with its quality and frame
//! generation; the complete mode adds the lows, the card's load, the copies
//! per frame and the video memory. The text is built by pure functions that
//! take the language, so both languages are tested in one process.

use std::sync::Arc;

use egui::text::{LayoutJob, TextFormat};
use egui::{Color32, FontId, Galley, Pos2, Rect, Stroke, pos2, vec2};

use super::PanelMode;
use super::orla::{CAP, CREAM, EDGE, ROSE, SOFT, canvas, english, line, mark};
use super::ui::{Generation, Stats};
use super::upscaling::Upscaling;

/// The language of the text.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Lang {
    Pt,
    En,
}

fn lang() -> Lang {
    if english() { Lang::En } else { Lang::Pt }
}

/// Every word of the panel in one language.
struct Words {
    real_fps: &'static str,
    displayed: &'static str,
    estimated: &'static str,
    per_frame: &'static str,
    resolution: &'static str,
    upscaler: &'static str,
    games_own: &'static str,
    generation: &'static str,
    on: &'static str,
    off: &'static str,
    gpu: &'static str,
    copies: &'static str,
    vram: &'static str,
    vram_note: &'static str,
    /// Native, quality, balanced, performance, ultra performance.
    qualities: [&'static str; 5],
}

impl Words {
    const PT: Words = Words {
        real_fps: "FPS reais",
        displayed: "exibidos",
        estimated: " (est.)",
        per_frame: "ms por quadro",
        resolution: "Resolução",
        upscaler: "Upscaler",
        games_own: "o do jogo",
        generation: "Geração de quadros",
        on: "ligada",
        off: "desligada",
        gpu: "GPU",
        copies: "Cópias por quadro",
        vram: "VRAM",
        vram_note: "em uso / alvo / limite",
        qualities: ["Nativa", "Qualidade", "Equilibrado", "Desempenho", "Ultra desempenho"],
    };
    const EN: Words = Words {
        real_fps: "Real FPS",
        displayed: "displayed",
        estimated: " (est.)",
        per_frame: "ms per frame",
        resolution: "Resolution",
        upscaler: "Upscaler",
        games_own: "the game's own",
        generation: "Frame generation",
        on: "on",
        off: "off",
        gpu: "GPU",
        copies: "Copies per frame",
        vram: "VRAM",
        vram_note: "used / target / budget",
        qualities: ["Native", "Quality", "Balanced", "Performance", "Ultra performance"],
    };

    fn of(lang: Lang) -> &'static Words {
        match lang {
            Lang::Pt => &Words::PT,
            Lang::En => &Words::EN,
        }
    }
}

/// One line of the panel: a label, its value and, under it, a note.
pub(super) struct Row {
    pub(super) label: &'static str,
    pub(super) value: String,
    pub(super) note: Option<&'static str>,
}

/// What the panel says.
pub(super) struct PanelText {
    pub(super) rate: String,
    pub(super) caption: &'static str,
    pub(super) detail: String,
    pub(super) simple: Vec<Row>,
    /// The rows only the complete mode has.
    pub(super) more: Vec<Row>,
}

/// `value` with `decimals` places and the language's decimal mark.
fn number(value: f64, decimals: usize, lang: Lang) -> String {
    let text = format!("{value:.decimals$}");
    if lang == Lang::Pt { text.replace('.', ",") } else { text }
}

/// A figure with its unit; `-` when missing (not finite, or not above 0).
fn figure(v: f64, decimals: usize, unit: &str, lang: Lang) -> String {
    if v.is_finite() && v > 0.0 { format!("{}{unit}", number(v, decimals, lang)) } else { "-".to_owned() }
}

/// A figure for which 0 is a value.
fn decimal(v: f64, decimals: usize, lang: Lang) -> String {
    if v.is_finite() && v >= 0.0 { number(v, decimals, lang) } else { "-".to_owned() }
}

fn gib(bytes: u64, lang: Lang) -> String {
    decimal(bytes as f64 / 1_073_741_824.0, 1, lang)
}

/// Render size to output size, or the output alone when they are the same;
/// the picture's size when no dispatch told the sizes; `-` with neither.
fn resolution(u: &Upscaling, screen: (u32, u32)) -> String {
    match u.sizes {
        Some((render, output)) if render != output => {
            format!("{}×{} → {}×{}", render.0, render.1, output.0, output.1)
        }
        Some((_, output)) => format!("{}×{}", output.0, output.1),
        None if screen.0 > 0 && screen.1 > 0 => format!("{}×{}", screen.0, screen.1),
        None => "-".to_owned(),
    }
}

/// The upscaler and its quality; "the game's own" when ours is not serving.
fn upscaler(u: &Upscaling, w: &Words) -> String {
    let Some(name) = u.kind.label() else { return w.games_own.to_owned() };
    match u.quality.and_then(|q| w.qualities.get(usize::from(q))) {
        Some(quality) => format!("{name} · {quality}"),
        None => name,
    }
}

/// Frame generation's rates, while frames are being generated.
fn generating(s: &Stats) -> Option<Generation> {
    s.generation.filter(|g| g.share > 0.0 && g.presented_fps.is_finite() && g.presented_fps > 0.0)
}

fn detail(s: &Stats, w: &Words, lang: Lang) -> String {
    let ms = format!("{} {}", figure(s.frame_ms, 1, "", lang), w.per_frame);
    match generating(s) {
        Some(g) => {
            let estimated = if g.measured { "" } else { w.estimated };
            format!("{} {}{estimated} · {ms}", figure(g.presented_fps, 0, "", lang), w.displayed)
        }
        None => ms,
    }
}

fn vram_row(s: &Stats, w: &Words, lang: Lang) -> Row {
    let value = match s.vram_local {
        Some((used, budget)) => {
            let target = s.vram_target.map_or_else(|| "-".to_owned(), |t| gib(t, lang));
            format!("{} / {target} / {} GiB", gib(used, lang), gib(budget, lang))
        }
        None => "-".to_owned(),
    };
    Row { label: w.vram, value, note: s.vram_local.map(|_| w.vram_note) }
}

/// The text of the panel in `mode`.
pub(super) fn text(s: &Stats, mode: PanelMode, lang: Lang) -> PanelText {
    let w = Words::of(lang);
    let on = if generating(s).is_some() { w.on } else { w.off };
    let plain = |label, value| Row { label, value, note: None };
    let simple = vec![
        plain(w.resolution, resolution(&s.upscaling, s.size)),
        plain(w.upscaler, upscaler(&s.upscaling, w)),
        plain(w.generation, on.to_owned()),
    ];
    let more = if mode == PanelMode::Complete {
        vec![
            plain("1% low", figure(s.low1_fps, 0, "", lang)),
            plain("0.1% low", figure(s.low01_fps, 0, "", lang)),
            plain(w.gpu, figure(s.card_busy, 0, "%", lang)),
            plain(w.copies, format!("{} MB", decimal(s.copies_mb, 1, lang))),
            vram_row(s, w, lang),
        ]
    } else {
        Vec::new()
    };
    PanelText { rate: figure(s.fps, 0, "", lang), caption: w.real_fps, detail: detail(s, w, lang), simple, more }
}

const PAD: f32 = 12.0;
const MARK: f32 = 28.0;
const ROW_PITCH: f32 = 18.0;
const LABEL_GAP: f32 = 14.0;
const TEXT: f32 = 12.5;

/// A value laid out. The proportional font has no arrow, the monospace one
/// does: the arrow is set in it and the rest as usual.
fn value_galley(p: &egui::Painter, text: &str, size: f32, color: Color32) -> Arc<Galley> {
    if !text.contains('→') {
        return line(p, text, size, color);
    }
    let mut job = LayoutJob::default();
    for (i, part) in text.split('→').enumerate() {
        if i > 0 {
            job.append("→", 0.0, TextFormat::simple(FontId::monospace(size), color));
        }
        job.append(part, 0.0, TextFormat::simple(FontId::proportional(size), color));
    }
    p.layout_job(job)
}

/// One row laid out.
struct Laid {
    label: Arc<Galley>,
    value: Arc<Galley>,
    note: Option<Arc<Galley>>,
}

/// The panel laid out, and how large it is.
struct Layout {
    rate: Arc<Galley>,
    caption: Arc<Galley>,
    detail: Arc<Galley>,
    groups: Vec<Vec<Laid>>,
    label_w: f32,
    stacked: bool,
    size: egui::Vec2,
}

fn lay_rows(p: &egui::Painter, rows: &[Row]) -> Vec<Laid> {
    rows.iter()
        .map(|r| Laid {
            label: line(p, r.label, TEXT, SOFT),
            value: value_galley(p, &r.value, TEXT, CREAM),
            note: r.note.map(|n| line(p, n, 10.0, SOFT)),
        })
        .collect()
}

/// The height of a row, stacked or beside its value.
fn row_height(row: &Laid, stacked: bool) -> f32 {
    let note = row.note.as_ref().map_or(0.0, |n| n.size().y);
    if stacked { row.label.size().y + row.value.size().y + note + 6.0 } else { ROW_PITCH.max(row.value.size().y) + note }
}

fn measure(p: &egui::Painter, text: &PanelText, max_width: f32) -> Layout {
    let rate = line(p, text.rate.clone(), 26.0, CREAM);
    let caption = line(p, text.caption, 12.0, ROSE);
    let detail = line(p, text.detail.clone(), 12.0, SOFT);
    let groups: Vec<Vec<Laid>> = [&text.simple, &text.more]
        .into_iter()
        .filter(|rows| !rows.is_empty())
        .map(|rows| lay_rows(p, rows))
        .collect();
    let all = || groups.iter().flatten();
    let label_w = all().map(|r| r.label.size().x).fold(0.0, f32::max);
    let values_w = all().map(|r| r.value.size().x.max(r.note.as_ref().map_or(0.0, |n| n.size().x))).fold(0.0, f32::max);
    let header_w = MARK + 10.0 + (rate.size().x + 8.0 + caption.size().x).max(detail.size().x);
    let beside_w = PAD * 2.0 + header_w.max(label_w + LABEL_GAP + values_w);
    let stacked = beside_w > max_width;
    let rows_h: f32 = all().map(|r| row_height(r, stacked)).sum();
    let dividers = groups.len() as f32 * 9.0;
    let header_h = (rate.size().y + detail.size().y).max(MARK);
    let height = PAD * 2.0 + header_h + dividers + rows_h;
    let width = if stacked {
        PAD * 2.0 + header_w.max(label_w).max(values_w)
    } else {
        beside_w
    };
    Layout { rate, caption, detail, groups, label_w, stacked, size: vec2(width, height) }
}

fn paint_header(p: &egui::Painter, ctx: &egui::Context, l: &Layout, at: Pos2) {
    let icon = Rect::from_min_size(at + vec2(PAD, PAD), vec2(MARK, MARK));
    p.image(mark(ctx), icon, Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)), Color32::WHITE);
    let x = at.x + PAD + MARK + 10.0;
    let rate_h = l.rate.size().y;
    let rate_w = l.rate.size().x;
    let caption_y = at.y + PAD + rate_h - l.caption.size().y - 3.0;
    p.galley(pos2(x, at.y + PAD), l.rate.clone(), CREAM);
    p.galley(pos2(x + rate_w + 8.0, caption_y), l.caption.clone(), ROSE);
    p.galley(pos2(x, at.y + PAD + rate_h), l.detail.clone(), SOFT);
}

fn divider(p: &egui::Painter, at: Pos2, width: f32, y: f32) {
    p.line_segment([pos2(at.x + PAD, y), pos2(at.x + width - PAD, y)], Stroke::new(1.0f32, CAP));
}

fn paint_rows(p: &egui::Painter, l: &Layout, at: Pos2, mut y: f32) {
    for group in &l.groups {
        divider(p, at, l.size.x, y + 3.0);
        y += 9.0;
        for row in group {
            let (label_at, value_at) = if l.stacked {
                (pos2(at.x + PAD, y), pos2(at.x + PAD, y + row.label.size().y))
            } else {
                (pos2(at.x + PAD, y), pos2(at.x + PAD + l.label_w + LABEL_GAP, y))
            };
            p.galley(label_at, row.label.clone(), SOFT);
            p.galley(value_at, row.value.clone(), CREAM);
            if let Some(note) = &row.note {
                p.galley(pos2(value_at.x, value_at.y + row.value.size().y), note.clone(), SOFT);
            }
            y += row_height(row, l.stacked);
        }
    }
}

/// Draws the panel in `mode` at the top left corner; nothing for off.
pub(crate) fn draw(ctx: &egui::Context, s: &Stats, mode: PanelMode) {
    if mode == PanelMode::Off {
        return;
    }
    let p = canvas(ctx, "orla.panel");
    let screen = ctx.content_rect();
    let text = text(s, mode, lang());
    let layout = measure(&p, &text, screen.width() - EDGE * 2.0);
    let at = screen.left_top() + vec2(EDGE, EDGE);
    let alpha = (crate::live::HUD_OPACITY.get().clamp(0.0, 1.0) * 255.0) as u8;
    p.rect_filled(Rect::from_min_size(at, layout.size), 10, Color32::from_rgba_unmultiplied(42, 28, 45, alpha));
    paint_header(&p, ctx, &layout, at);
    let header_h = (layout.rate.size().y + layout.detail.size().y).max(MARK);
    paint_rows(&p, &layout, at, at.y + PAD + header_h);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::overlay::upscaling::Kind;

    fn rows(rows: &[Row]) -> Vec<(&'static str, String)> {
        rows.iter().map(|r| (r.label, r.value.clone())).collect()
    }

    fn pair(a: &'static str, b: &str) -> (&'static str, String) {
        (a, b.to_owned())
    }

    fn generated(measured: bool) -> Option<Generation> {
        Some(Generation { presented_fps: 236.0, real_fps: 118.0, measured, share: 1.0, hudless: 1.0 })
    }

    fn with_fsr() -> Stats {
        Stats {
            fps: 118.0,
            frame_ms: 8.47,
            size: (3840, 2160),
            upscaling: Upscaling {
                kind: Kind::Fsr(4),
                quality: Some(1),
                sizes: Some(((2560, 1440), (3840, 2160))),
            },
            generation: generated(true),
            ..Default::default()
        }
    }

    #[test]
    fn simple_lines_in_both_languages() {
        let s = with_fsr();
        let t = text(&s, PanelMode::Simple, Lang::Pt);
        assert_eq!((t.rate.as_str(), t.caption), ("118", "FPS reais"));
        assert_eq!(t.detail, "236 exibidos · 8,5 ms por quadro");
        assert_eq!(
            rows(&t.simple),
            [
                pair("Resolução", "2560×1440 → 3840×2160"),
                pair("Upscaler", "FSR 4 · Qualidade"),
                pair("Geração de quadros", "ligada")
            ]
        );
        assert!(t.more.is_empty());
        let t = text(&s, PanelMode::Simple, Lang::En);
        assert_eq!((t.rate.as_str(), t.caption), ("118", "Real FPS"));
        assert_eq!(t.detail, "236 displayed · 8.5 ms per frame");
        assert_eq!(
            rows(&t.simple),
            [
                pair("Resolution", "2560×1440 → 3840×2160"),
                pair("Upscaler", "FSR 4 · Quality"),
                pair("Frame generation", "on")
            ]
        );
        let estimated = Stats { generation: generated(false), ..s };
        assert_eq!(text(&estimated, PanelMode::Simple, Lang::En).detail, "236 displayed (est.) · 8.5 ms per frame");
    }

    #[test]
    fn simple_lines_without_generation_or_our_upscaler() {
        let s = Stats { fps: 58.0, frame_ms: 17.24, size: (1920, 1080), ..Default::default() };
        let t = text(&s, PanelMode::Simple, Lang::Pt);
        assert_eq!(t.detail, "17,2 ms por quadro");
        assert_eq!(
            rows(&t.simple),
            [pair("Resolução", "1920×1080"), pair("Upscaler", "o do jogo"), pair("Geração de quadros", "desligada")]
        );
        let t = text(&s, PanelMode::Simple, Lang::En);
        assert_eq!(
            rows(&t.simple),
            [pair("Resolution", "1920×1080"), pair("Upscaler", "the game's own"), pair("Frame generation", "off")]
        );
        assert_eq!(resolution(&Upscaling::default(), (0, 0)), "-");
        let same = Upscaling { sizes: Some(((1920, 1080), (1920, 1080))), ..Default::default() };
        assert_eq!(resolution(&same, (0, 0)), "1920×1080");
    }

    #[test]
    fn complete_lines_show_lows_copies_and_vram_triplet() {
        let gib = |v: f64| (v * 1_073_741_824.0) as u64;
        let s = Stats {
            low1_fps: 97.3,
            low01_fps: 71.8,
            card_busy: 92.4,
            copies_mb: 12.43,
            vram_local: Some((gib(13.1), gib(16.0))),
            vram_target: Some(gib(13.6)),
            ..with_fsr()
        };
        let t = text(&s, PanelMode::Complete, Lang::Pt);
        assert_eq!(
            rows(&t.more),
            [
                pair("1% low", "97"),
                pair("0.1% low", "72"),
                pair("GPU", "92%"),
                pair("Cópias por quadro", "12,4 MB"),
                pair("VRAM", "13,1 / 13,6 / 16,0 GiB")
            ]
        );
        assert_eq!(t.more[4].note, Some("em uso / alvo / limite"));
        let t = text(&s, PanelMode::Complete, Lang::En);
        assert_eq!(t.more[3].label, "Copies per frame");
        assert_eq!(t.more[3].value, "12.4 MB");
        assert_eq!(t.more[4].value, "13.1 / 13.6 / 16.0 GiB");
        assert_eq!(t.more[4].note, Some("used / target / budget"));
        // The simple block comes first and is the same.
        assert_eq!(rows(&t.simple), rows(&text(&s, PanelMode::Simple, Lang::En).simple));

        let missing = Stats { low1_fps: 0.0, vram_local: None, copies_mb: 0.0, ..s };
        let t = text(&missing, PanelMode::Complete, Lang::Pt);
        assert_eq!(t.more[0].value, "-");
        assert_eq!(t.more[3].value, "0,0 MB");
        assert_eq!(t.more[4].value, "-");
        assert_eq!(t.more[4].note, None);
    }

    #[test]
    fn figures_use_the_language_decimal_mark_and_a_hyphen_when_missing() {
        assert_eq!(figure(16.71, 1, " ms", Lang::Pt), "16,7 ms");
        assert_eq!(figure(16.71, 1, " ms", Lang::En), "16.7 ms");
        for v in [f64::NAN, f64::INFINITY, 0.0, -1.0] {
            assert_eq!(figure(v, 1, "%", Lang::En), "-");
            assert!(!figure(v, 1, "%", Lang::Pt).contains('\u{2014}'));
        }
        assert_eq!(decimal(0.0, 1, Lang::Pt), "0,0");
        assert_eq!(decimal(f64::NAN, 1, Lang::Pt), "-");
    }

    #[test]
    fn the_quality_names_come_in_both_languages() {
        let u = |q| Upscaling { kind: Kind::Dlss, quality: q, sizes: None };
        assert_eq!(upscaler(&u(Some(4)), &Words::EN), "DLSS · Ultra performance");
        assert_eq!(upscaler(&u(Some(0)), &Words::PT), "DLSS · Nativa");
        assert_eq!(upscaler(&u(None), &Words::PT), "DLSS");
        assert_eq!(upscaler(&u(Some(9)), &Words::PT), "DLSS");
    }

    #[test]
    fn both_modes_fit_supported_sizes() {
        let s = Stats {
            low1_fps: 97.3,
            low01_fps: 71.8,
            card_busy: 92.4,
            copies_mb: 12.43,
            vram_local: Some((14 << 30, 16 << 30)),
            vram_target: Some(13 << 30),
            ..with_fsr()
        };
        for size in [vec2(300.0, 500.0), vec2(1280.0, 720.0), vec2(1920.0, 1080.0), vec2(3440.0, 1440.0), vec2(3840.0, 2160.0)] {
            for mode in [PanelMode::Simple, PanelMode::Complete] {
                let ctx = egui::Context::default();
                super::super::ui::apply_style(&ctx);
                let mut output = None;
                for _ in 0..3 {
                    let raw = egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)), ..Default::default() };
                    output = Some(ctx.run(raw, |ctx| draw(ctx, &s, mode)));
                }
                let output = output.unwrap();
                let meshes = ctx.tessellate(output.shapes, output.pixels_per_point);
                let safe = Rect::from_min_size(Pos2::ZERO, size).shrink(6.0);
                let mut lowest = Pos2::new(f32::MAX, f32::MAX);
                let mut count = 0;
                for shape in meshes {
                    if let egui::epaint::Primitive::Mesh(mesh) = shape.primitive {
                        assert!(mesh.is_valid());
                        for v in &mesh.vertices {
                            assert!(safe.contains(v.pos), "{mode:?} outside the safe area at {size:?}: {:?}", v.pos);
                            lowest = pos2(lowest.x.min(v.pos.x), lowest.y.min(v.pos.y));
                            count += 1;
                        }
                    }
                }
                assert!(count > 0);
                assert!(lowest.x < size.x / 3.0 && lowest.y < 60.0, "{mode:?} not top left at {size:?}: {lowest:?}");
                assert!(lowest.x <= EDGE + 2.0 && lowest.y <= EDGE + 2.0);
            }
        }
    }

    #[test]
    fn off_draws_nothing() {
        let ctx = egui::Context::default();
        let raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(800.0, 600.0))),
            ..Default::default()
        };
        let output = ctx.run(raw, |ctx| draw(ctx, &with_fsr(), PanelMode::Off));
        assert!(output.shapes.is_empty());
    }
}
