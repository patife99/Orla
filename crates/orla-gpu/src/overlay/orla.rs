//! Orla's in-game readouts. The center anchors leave the title's corner HUDs free.

use std::sync::Arc;

use egui::{
    Align2, Color32, FontId, Galley, Id, LayerId, Order, Painter, Pos2, Rect, Stroke, TextureId,
    pos2, vec2,
};
use orla_core::hotkeys::{Action, binding};

use super::ui::{Startup, Stats};

const CREAM: Color32 = Color32::from_rgb(255, 242, 229);
const ROSE: Color32 = Color32::from_rgb(251, 188, 209);
const DUSK: Color32 = Color32::from_rgba_premultiplied(37, 25, 40, 224);
const SOFT: Color32 = Color32::from_rgb(225, 208, 223);
const CAP: Color32 = Color32::from_rgb(81, 54, 76);
const EDGE: f32 = 22.0;

fn tr<'a>(pt: &'a str, en: &'a str) -> &'a str {
    static EN: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if *EN.get_or_init(|| std::env::var("ORLA_LANGUAGE").is_ok_and(|v| v == "en")) {
        en
    } else {
        pt
    }
}

fn measured(value: f64, decimals: usize, unit: &str) -> String {
    if value.is_finite() && value > 0.0 {
        format!("{value:.decimals$}{unit}")
    } else {
        "—".into()
    }
}

fn line(p: &Painter, label: impl Into<String>, size: f32, color: Color32) -> Arc<Galley> {
    p.layout_no_wrap(label.into(), FontId::proportional(size), color)
}

fn canvas(ctx: &egui::Context, id: &'static str) -> Painter {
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

pub(crate) fn hud(ctx: &egui::Context, s: &Stats) {
    let p = canvas(ctx, "orla.telemetry");
    let screen = ctx.content_rect();
    let rate = line(&p, measured(s.fps, 1, ""), 22.0, CREAM);
    let caption = line(&p, tr("FPS reais", "Real FPS"), 11.0, ROSE);
    let cadence = line(
        &p,
        format!(
            "{}   ·   1% low {}",
            measured(s.frame_ms, 1, " ms"),
            measured(s.low1_fps, 1, "")
        ),
        13.0,
        CREAM,
    );
    let memory = s.vram_local.map_or_else(
        || "VRAM —".into(),
        |(used, _)| format!("VRAM {:.1} GiB", used as f64 / 1_073_741_824.0),
    );
    let tail = if let Some(g) = s
        .generation
        .filter(|g| g.share > 0.0 && g.presented_fps.is_finite() && g.presented_fps > 0.0)
    {
        format!(
            "{} {}{}",
            measured(g.presented_fps, 0, ""),
            tr("exibidos", "displayed"),
            if g.measured { "" } else { " (est.)" }
        )
    } else {
        format!("GPU {}", measured(s.card_busy, 0, "%"))
    };
    let hardware = line(&p, format!("{memory}   ·   {tail}"), 11.5, SOFT);
    let rate_w = rate.size().x.max(caption.size().x).max(54.0);
    let details_w = cadence.size().x.max(hardware.size().x);
    let wide = 70.0 + rate_w + details_w + 16.0;
    let stacked = wide > screen.width() - EDGE * 2.0;
    let width = if stacked {
        (56.0 + rate_w).max(details_w + 26.0)
    } else {
        wide
    };
    let height = if stacked { 88.0 } else { 51.0 };
    let r = centered(
        pos2(screen.center().x, screen.top() + EDGE + height / 2.0),
        width,
        height,
    );
    p.rect_filled(r, 10, DUSK);
    let icon = Rect::from_min_size(r.left_top() + vec2(11.0, 9.0), vec2(32.0, 32.0));
    p.image(
        mark(ctx),
        icon,
        Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)),
        Color32::WHITE,
    );
    let rate_at = r.left_top() + vec2(51.0, 3.0);
    p.galley(rate_at, rate, CREAM);
    p.galley(rate_at + vec2(0.0, 28.0), caption, ROSE);
    let detail_at = if stacked {
        r.left_top() + vec2(13.0, 49.0)
    } else {
        r.left_top() + vec2(70.0 + rate_w, 8.0)
    };
    p.galley(detail_at, cadence, CREAM);
    p.galley(detail_at + vec2(0.0, 19.0), hardware, SOFT);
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
    fn missing_metrics_have_no_unit() {
        for n in [0.0, -1.0, f64::NAN, f64::INFINITY] {
            for unit in ["", " ms", "%"] {
                assert_eq!(measured(n, 1, unit), "—");
            }
        }
        assert_eq!(measured(29.94, 1, ""), "29.9");
        assert_eq!(measured(16.71, 1, " ms"), "16.7 ms");
        assert_eq!(measured(73.2, 0, "%"), "73%");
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
                        hud(ctx, &s);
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
