//! Orla's in-game readouts: the startup card, the start's curtain and the shortcut legend (the FPS panel is `fps_panel`).

use std::sync::Arc;

use egui::{
    Align2, Color32, FontId, Galley, Id, LayerId, Order, Painter, Pos2, Rect, Stroke, TextureId,
    pos2, vec2,
};
use orla_core::hotkeys::{Action, binding};

use super::ui::Startup;

pub(super) const CREAM: Color32 = Color32::from_rgb(255, 242, 229);
pub(super) const ROSE: Color32 = Color32::from_rgb(251, 188, 209);
const DUSK: Color32 = Color32::from_rgba_premultiplied(37, 25, 40, 224);
pub(super) const SOFT: Color32 = Color32::from_rgb(225, 208, 223);
pub(super) const CAP: Color32 = Color32::from_rgb(81, 54, 76);
pub(super) const EDGE: f32 = 22.0;

/// Whether the player's language is English (`ORLA_LANGUAGE=en`).
pub(super) fn english() -> bool {
    static EN: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *EN.get_or_init(|| std::env::var("ORLA_LANGUAGE").is_ok_and(|v| v == "en"))
}

pub(super) fn tr<'a>(pt: &'a str, en: &'a str) -> &'a str {
    if english() { en } else { pt }
}

pub(super) fn line(p: &Painter, label: impl Into<String>, size: f32, color: Color32) -> Arc<Galley> {
    p.layout_no_wrap(label.into(), FontId::proportional(size), color)
}

pub(super) fn canvas(ctx: &egui::Context, id: &'static str) -> Painter {
    ctx.layer_painter(LayerId::new(Order::Background, Id::new(id)))
        .with_clip_rect(ctx.content_rect())
}

fn centered(at: Pos2, width: f32, height: f32) -> Rect {
    Rect::from_center_size(at, vec2(width, height))
}

pub(super) fn mark(ctx: &egui::Context) -> TextureId {
    let key = Id::new("orla.mark");
    if let Some(id) = ctx.data(|d| d.get_temp::<egui::TextureHandle>(key).map(|t| t.id())) {
        return id;
    }
    // An 80px RGBA sample of the launcher's original orla-mark.png. The handle
    // belongs to this egui context and is uploaded once per renderer.
    let pixels: &[u8; 80 * 80 * 4] = include_bytes!("orla-mark.rgba");
    let image = egui::ColorImage::from_rgba_unmultiplied([80, 80], pixels);
    let texture = ctx.load_texture("Orla", image, egui::TextureOptions::LINEAR);
    let id = texture.id();
    ctx.data_mut(|d| d.insert_temp(key, texture));
    id
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Activity {
    Pipelines,
    Shaders,
    Streaming,
}

impl Startup {
    /// Shader throughput includes both cache reads and translations.
    pub(crate) fn activity(&self) -> Option<Activity> {
        if self.making > 0 {
            Some(Activity::Pipelines)
        } else if self.shaders_per_s > 20.0 {
            Some(Activity::Shaders)
        } else if self.show_streaming && self.data_per_s > 1e6 {
            Some(Activity::Streaming)
        } else {
            None
        }
    }
}

/// The keys the legend names: the four that can be changed, and the picture key.
const LEGEND_KEYS: usize = 5;

fn legend_labels(p: &Painter) -> [(Arc<Galley>, Arc<Galley>); LEGEND_KEYS] {
    [
        (binding(Action::Menu).label, "Menu"),
        (binding(Action::Mouse).label, "Mouse"),
        (binding(Action::Hud).label, "FPS"),
        ("F9".into(), tr("Captura", "Picture")),
        (binding(Action::Help).label, tr("Ocultar", "Hide")),
    ]
    .map(|(key, label)| (line(p, key, 12.0, ROSE), line(p, label, 12.0, CREAM)))
}

const KEY_GAP: f32 = 12.0;
const LEGEND_ROW: f32 = 28.0;

fn pair_width(pair: &(Arc<Galley>, Arc<Galley>)) -> f32 {
    pair.0.size().x + 10.0 + 5.0 + pair.1.size().x
}

fn row_width(row: &[(Arc<Galley>, Arc<Galley>)]) -> f32 {
    row.iter().map(pair_width).sum::<f32>() + KEY_GAP * row.len().saturating_sub(1) as f32 + 18.0
}

fn columns(keys: &[(Arc<Galley>, Arc<Galley>); LEGEND_KEYS], screen: Rect) -> usize {
    [5, 3, 2, 1]
        .into_iter()
        .find(|&n| {
            keys.chunks(n)
                .all(|row| row_width(row) <= screen.width() - EDGE * 2.0)
        })
        .unwrap_or(1)
}

/// Thousands apart, as the launcher writes them.
fn count(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push('.');
        }
        out.push(c);
    }
    out
}

/// The curtain's three lines: shaders, pipelines, data read.
pub(crate) fn curtain_lines(s: &Startup) -> [(&'static str, String); 3] {
    [
        (
            "Shaders",
            format!("{} {}   \u{b7}   {} {}", count(s.shaders.1), tr("traduzidos", "translated"), count(s.shaders.0), tr("do cache", "cached")),
        ),
        (
            "Pipelines",
            format!("{} {}   \u{b7}   {} {}", count(s.pipelines_ready), tr("prontos", "ready"), count(s.making), tr("pendentes", "pending")),
        ),
        (
            tr("Dados", "Data"),
            format!(
                "{} GB {}   \u{b7}   {:.0} MB/s",
                format!("{:.2}", s.data as f64 / 1e9).replace('.', tr(",", ".")),
                tr("lidos", "read"),
                s.data_per_s / 1e6
            ),
        ),
    ]
}

/// The start's curtain: the whole picture, from the first present until the
/// title draws with its shaders and pipelines prepared, so that the window is
/// never plain black meanwhile. It says what is being loaded.
pub(crate) fn start_curtain(ctx: &egui::Context, s: &Startup) {
    const NIGHT: Color32 = Color32::from_rgb(33, 22, 43);
    const ROW: f32 = 24.0;
    const LABEL: f32 = 84.0;
    const WIDE: f32 = 420.0;
    let p = canvas(ctx, "orla.curtain");
    let screen = ctx.content_rect();
    p.rect_filled(screen, 0, NIGHT);
    let c = screen.center();
    let top = c.y - 150.0;
    p.image(
        mark(ctx),
        centered(pos2(c.x, top + 40.0), 80.0, 80.0),
        Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
        Color32::WHITE,
    );
    let title = line(&p, tr("Iniciando o jogo", "Starting the game"), 18.0, CREAM);
    p.galley(pos2(c.x - title.size().x / 2.0, top + 100.0), title, CREAM);
    let left = c.x - WIDE / 2.0;
    let mut y = top + 146.0;
    for (i, (label, value)) in curtain_lines(s).into_iter().enumerate() {
        let label = line(&p, label, 12.5, ROSE);
        let value = line(&p, value, 12.5, CREAM);
        p.galley(pos2(left, y), label, ROSE);
        p.galley(pos2(left + LABEL, y), value, CREAM);
        y += ROW;
        // Under the pipelines: how many of those known are ready.
        if i == 1 {
            let known = s.pipelines_ready.saturating_add(s.making);
            let share = if known == 0 { 0.0 } else { s.pipelines_ready as f32 / known as f32 };
            let bar = Rect::from_min_size(pos2(left, y + 2.0), vec2(WIDE, 4.0));
            p.rect_filled(bar, 2, CAP);
            if share > 0.0 {
                p.rect_filled(Rect::from_min_size(bar.min, vec2(WIDE * share.clamp(0.0, 1.0), 4.0)), 2, ROSE);
            }
            y += 16.0;
        }
    }
    let seconds = s.elapsed.max(0.0) as u64;
    let foot = line(
        &p,
        format!(
            "{}   \u{b7}   {}:{:02}",
            tr("A primeira abertura demora mais; as pr\u{f3}ximas s\u{e3}o r\u{e1}pidas.", "The first start takes longer; the next ones are quick."),
            seconds / 60,
            seconds % 60
        ),
        12.0,
        SOFT,
    );
    p.galley(pos2(c.x - foot.size().x / 2.0, y + 14.0), foot, SOFT);
}

pub(crate) fn startup_card(ctx: &egui::Context, s: &Startup) {
    let Some(activity) = s.activity() else { return };
    let mut p = canvas(ctx, "orla.preparation");
    p.set_opacity(s.opacity.clamp(0.0, 1.0));
    let (title, detail) = match activity {
        Activity::Pipelines => (
            tr("Preparando pipelines", "Preparing pipelines"),
            format!(
                "{} {}   ·   {} {}",
                s.pipelines_ready,
                tr("prontos", "ready"),
                s.making,
                tr("pendentes", "pending")
            ),
        ),
        Activity::Shaders => (
            tr("Preparando shaders", "Preparing shaders"),
            format!(
                "{} {}   ·   {} {}",
                s.shaders.1,
                tr("traduzidos", "translated"),
                s.shaders.0,
                tr("do cache", "cached")
            ),
        ),
        Activity::Streaming => (
            tr("Carregando dados", "Loading data"),
            format!(
                "{:.0} MB/s   ·   {:.2} GB {}",
                s.data_per_s / 1e6,
                s.data as f64 / 1e9,
                tr("lidos", "read")
            ),
        ),
    };
    let title = line(&p, title, 16.0, CREAM);
    let detail = line(&p, detail, 12.0, SOFT);
    let screen = ctx.content_rect();
    let legend = if super::help_shown() {
        let cols = columns(&legend_labels(&p), screen);
        LEGEND_ROW * LEGEND_KEYS.div_ceil(cols) as f32 + 8.0
    } else {
        0.0
    };
    let width = title.size().x.max(detail.size().x).max(165.0) + 62.0;
    let height = 54.0;
    let r = centered(
        pos2(
            screen.center().x,
            screen.bottom() - EDGE - legend - height / 2.0,
        ),
        width,
        height,
    );
    p.rect_filled(r, 10, DUSK);
    let center = pos2(r.left() + 23.0, r.center().y);
    // A small dial represents only the currently known PSO set. Shader and I/O
    // samples have no known total and use a static stacked-layer symbol.
    if activity == Activity::Pipelines {
        let known = s.pipelines_ready.saturating_add(s.making);
        let share = s.pipelines_ready as f32 / known.max(1) as f32;
        p.circle_stroke(center, 9.0, Stroke::new(2.5_f32, CAP));
        let arc = |step: usize| {
            let angle = std::f32::consts::TAU * (share * step as f32 / 24.0 - 0.25);
            center + vec2(angle.cos(), angle.sin()) * 9.0
        };
        if s.pipelines_ready > 0 {
            p.add(egui::Shape::line(
                (0..=24).map(arc).collect(),
                Stroke::new(2.5_f32, ROSE),
            ));
        }
    } else {
        for dy in [-3.0, 2.0] {
            p.add(egui::Shape::line(
                vec![
                    center + vec2(-8.0, dy),
                    center + vec2(0.0, dy + 4.0),
                    center + vec2(8.0, dy),
                ],
                Stroke::new(1.8_f32, ROSE),
            ));
        }
    }
    let at = r.left_top() + vec2(45.0, 6.0);
    p.galley(at, title, CREAM);
    p.galley(at + vec2(0.0, 23.0), detail, SOFT);
}

pub(crate) fn shortcut_help(ctx: &egui::Context) {
    let p = canvas(ctx, "orla.shortcuts");
    let screen = ctx.content_rect();
    let keys = legend_labels(&p);
    let cols = columns(&keys, screen);
    let y = screen.bottom() - EDGE - LEGEND_ROW * LEGEND_KEYS.div_ceil(cols) as f32;
    for (i, row) in keys.chunks(cols).enumerate() {
        let mid = pos2(screen.center().x, y + (i as f32 + 0.5) * LEGEND_ROW);
        let r = centered(mid, row_width(row), LEGEND_ROW - 2.0);
        p.rect_filled(r, 8, DUSK);
        let mut x = r.left() + 9.0;
        for (key, label) in row {
            let cap = Rect::from_center_size(
                pos2(x + (key.size().x + 10.0) / 2.0, mid.y),
                vec2(key.size().x + 10.0, 18.0),
            );
            p.rect_filled(cap, 4, CAP);
            p.galley(
                Align2::CENTER_CENTER
                    .anchor_size(cap.center(), key.size())
                    .min,
                key.clone(),
                ROSE,
            );
            p.galley(
                pos2(cap.right() + 5.0, mid.y - label.size().y / 2.0),
                label.clone(),
                CREAM,
            );
            x = cap.right() + 5.0 + label.size().x + KEY_GAP;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::overlay::ui::Stats;

    #[test]
    fn a_quiet_sample_has_no_preparation_overlay() {
        let idle = Startup {
            pipelines_ready: 8_000,
            shaders: (2_500, 40),
            opacity: 1.0,
            ..Default::default()
        };
        assert_eq!(idle.activity(), None);
        let ctx = egui::Context::default();
        let output = ctx.run(Default::default(), |ctx| startup_card(ctx, &idle));
        assert!(
            ctx.tessellate(output.shapes, output.pixels_per_point)
                .is_empty()
        );
        assert_eq!(
            Startup {
                making: 1,
                ..idle.clone()
            }
            .activity(),
            Some(Activity::Pipelines)
        );
        assert_eq!(
            Startup {
                shaders_per_s: 23.0,
                ..idle.clone()
            }
            .activity(),
            Some(Activity::Shaders)
        );
        let driving = Startup {
            data_per_s: 100e6,
            ..idle
        };
        assert_eq!(driving.activity(), None);
        assert_eq!(
            Startup {
                show_streaming: true,
                ..driving
            }
            .activity(),
            Some(Activity::Streaming)
        );
    }

    #[test]
    fn surfaces_tessellate_at_supported_sizes() {
        for size in [
            vec2(300.0, 500.0),
            vec2(1280.0, 720.0),
            vec2(1920.0, 1080.0),
            vec2(3440.0, 1440.0),
            vec2(3840.0, 2160.0),
        ] {
            let ctx = egui::Context::default();
            super::super::ui::apply_style(&ctx);
            let s = Stats {
                fps: 29.94,
                frame_ms: 33.4,
                low1_fps: 24.0,
                ..Default::default()
            };
            let loading = Startup {
                elapsed: 12.0,
                shaders: (40, 20),
                shaders_per_s: 25.0,
                early: (10, 40),
                pipelines_ready: 10,
                making: 30,
                compiled: 8,
                data: 1000,
                data_per_s: 0.0,
                show_streaming: true,
                draws: 0,
                opacity: 1.0,
            };
            let mut output = None;
            for _ in 0..3 {
                output = Some(ctx.run(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
                        ..Default::default()
                    },
                    |ctx| {
                        super::super::fps_panel::draw(ctx, &s, crate::overlay::PanelMode::Complete);
                        startup_card(ctx, &loading);
                        shortcut_help(ctx);
                    },
                ));
            }
            let output = output.unwrap();
            let shapes = ctx.tessellate(output.shapes, output.pixels_per_point);
            assert!(!shapes.is_empty());
            for shape in shapes {
                if let egui::epaint::Primitive::Mesh(mesh) = shape.primitive {
                    assert!(mesh.is_valid());
                    assert!(
                        mesh.vertices
                            .iter()
                            .all(|v| v.pos.x.is_finite() && v.pos.y.is_finite())
                    );
                    let safe = Rect::from_min_size(Pos2::ZERO, size).shrink(6.0);
                    assert!(
                        mesh.vertices.iter().all(|v| safe.contains(v.pos)),
                        "HUD outside the safe area at {size:?}"
                    );
                }
            }
        }
    }
}
