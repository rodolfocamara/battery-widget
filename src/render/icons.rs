//! Vector icons.
//!
//! The original renderer used Segoe Fluent Icons glyphs (`0xE7F6` headset,
//! `0xE765` keyboard, …). That font is Windows' own and has no Linux
//! equivalent — nor would it make sense to depend on a proprietary icon font
//! to draw six shapes. Here they are paths stroked with tiny-skia, on a 24×24
//! unit grid scaled to the requested size, and the result is identical on both
//! systems.
//!
//! Each icon is rasterised once per size and cached: the sizes in use are few
//! (cell icon, control icon, the click "pop" and the charging bolt) and do not
//! change while running.

use std::collections::hash_map::Entry;
use std::collections::HashMap;

use tiny_skia::{FillRule, Paint, PathBuilder, Pixmap, Stroke, Transform};

/// Side of the design grid. Every coordinate below is in this unit.
const GRID: f32 = 24.0;
/// Stroke width on the design grid.
const STROKE: f32 = 1.9;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Icon {
    /// Light bulb — the LED control.
    Bulb,
    /// Monitor — audio output on the monitor.
    Monitor,
    Headset,
    Keyboard,
    Mouse,
    /// Raio — indicador de carregamento.
    Bolt,
}

impl Icon {
    pub fn for_device(kind: crate::config::DeviceKind) -> Self {
        match kind {
            crate::config::DeviceKind::Headset => Icon::Headset,
            crate::config::DeviceKind::Keyboard => Icon::Keyboard,
            crate::config::DeviceKind::Mouse => Icon::Mouse,
        }
    }
}

/// Square coverage mask of an icon.
pub struct IconMask {
    pub size: i32,
    pub coverage: Vec<u8>,
}

#[derive(Default)]
pub struct IconCache {
    masks: HashMap<(Icon, i32), IconMask>,
}

impl IconCache {
    pub fn get(&mut self, icon: Icon, size: i32) -> Option<&IconMask> {
        if size <= 0 {
            return None;
        }
        let mask = match self.masks.entry((icon, size)) {
            Entry::Occupied(e) => e.into_mut(),
            Entry::Vacant(e) => e.insert(rasterize(icon, size)?),
        };
        Some(mask)
    }
}

fn rasterize(icon: Icon, size: i32) -> Option<IconMask> {
    let mut pixmap = Pixmap::new(size as u32, size as u32)?;
    let scale = size as f32 / GRID;
    let transform = Transform::from_scale(scale, scale);

    let mut paint = Paint::default();
    paint.set_color_rgba8(255, 255, 255, 255);
    paint.anti_alias = true;

    match icon {
        // The bolt is the only filled shape: a thin outline at that size (10 px)
        // disappears.
        Icon::Bolt => {
            if let Some(path) = bolt_path() {
                pixmap.fill_path(&path, &paint, FillRule::Winding, transform, None);
            }
        }
        _ => {
            let stroke = Stroke {
                width: STROKE,
                line_cap: tiny_skia::LineCap::Round,
                line_join: tiny_skia::LineJoin::Round,
                ..Default::default()
            };
            for path in outline_paths(icon) {
                pixmap.stroke_path(&path, &paint, &stroke, transform, None);
            }
        }
    }

    // The pixmap is premultiplied RGBA in opaque white, so the alpha channel is
    // already exactly the coverage.
    let coverage = pixmap.pixels().iter().map(|p| p.alpha()).collect();
    Some(IconMask { size, coverage })
}

fn outline_paths(icon: Icon) -> Vec<tiny_skia::Path> {
    match icon {
        Icon::Bulb => vec![
            // Bulbo.
            PathBuilder::from_circle(12.0, 9.5, 5.4),
            // Screw base: two short strokes.
            line(9.0, 16.6, 15.0, 16.6),
            line(10.0, 19.2, 14.0, 19.2),
        ]
        .into_iter()
        .flatten()
        .collect(),

        Icon::Monitor => {
            let mut out = Vec::new();
            out.extend(round_rect(3.0, 4.5, 18.0, 11.5, 1.6));
            out.extend(line(12.0, 16.0, 12.0, 19.0));
            out.extend(line(8.0, 19.6, 16.0, 19.6));
            out
        }

        Icon::Headset => {
            let mut out = Vec::new();
            // Arco do headband: sobe de um lado ao outro.
            let mut pb = PathBuilder::new();
            pb.move_to(3.6, 14.5);
            pb.cubic_to(3.6, 5.5, 20.4, 5.5, 20.4, 14.5);
            out.extend(pb.finish());
            // Conchas.
            out.extend(round_rect(2.2, 13.6, 3.6, 6.2, 1.6));
            out.extend(round_rect(18.2, 13.6, 3.6, 6.2, 1.6));
            out
        }

        Icon::Keyboard => {
            let mut out = Vec::new();
            out.extend(round_rect(1.8, 6.5, 20.4, 11.0, 1.8));
            // Two rows of keys and the space bar.
            for x in [5.4f32, 9.0, 12.6, 16.2] {
                out.extend(line(x, 10.0, x, 10.0));
            }
            for x in [6.6f32, 10.2, 13.8] {
                out.extend(line(x, 13.2, x, 13.2));
            }
            out.extend(line(8.0, 15.4, 16.0, 15.4));
            out
        }

        Icon::Mouse => {
            let mut out = Vec::new();
            // Body: a heavily rounded rectangle becomes the mouse silhouette.
            out.extend(round_rect(6.8, 2.6, 10.4, 18.8, 5.2));
            // Roda.
            out.extend(line(12.0, 6.4, 12.0, 9.6));
            out
        }

        Icon::Bolt => Vec::new(),
    }
}

fn bolt_path() -> Option<tiny_skia::Path> {
    let mut pb = PathBuilder::new();
    pb.move_to(13.6, 1.8);
    pb.line_to(6.4, 13.4);
    pb.line_to(10.8, 13.4);
    pb.line_to(10.0, 22.2);
    pb.line_to(17.6, 10.0);
    pb.line_to(13.0, 10.0);
    pb.close();
    pb.finish()
}

fn line(x0: f32, y0: f32, x1: f32, y1: f32) -> Option<tiny_skia::Path> {
    let mut pb = PathBuilder::new();
    pb.move_to(x0, y0);
    // A "dot" (origin == destination) only becomes a pixel with a round
    // line_cap; that is how the keyboard keys are drawn.
    if (x0 - x1).abs() < f32::EPSILON && (y0 - y1).abs() < f32::EPSILON {
        pb.line_to(x1 + 0.01, y1);
    } else {
        pb.line_to(x1, y1);
    }
    pb.finish()
}

/// Rounded rectangle outline. tiny-skia exposes no `push_round_rect`, so the
/// corners are cubics with the usual circle approximation factor.
fn round_rect(x: f32, y: f32, w: f32, h: f32, r: f32) -> Option<tiny_skia::Path> {
    const KAPPA: f32 = 0.5523;
    let r = r.min(w / 2.0).min(h / 2.0);
    let k = r * KAPPA;
    let (x1, y1) = (x + w, y + h);
    let mut pb = PathBuilder::new();
    pb.move_to(x + r, y);
    pb.line_to(x1 - r, y);
    pb.cubic_to(x1 - r + k, y, x1, y + r - k, x1, y + r);
    pb.line_to(x1, y1 - r);
    pb.cubic_to(x1, y1 - r + k, x1 - r + k, y1, x1 - r, y1);
    pb.line_to(x + r, y1);
    pb.cubic_to(x + r - k, y1, x, y1 - r + k, x, y1 - r);
    pb.line_to(x, y + r);
    pb.cubic_to(x, y + r - k, x + r - k, y, x + r, y);
    pb.close();
    pb.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: [Icon; 6] = [
        Icon::Bulb,
        Icon::Monitor,
        Icon::Headset,
        Icon::Keyboard,
        Icon::Mouse,
        Icon::Bolt,
    ];

    #[test]
    fn every_icon_rasterizes_with_visible_ink() {
        for icon in ALL {
            let mask = rasterize(icon, 16).unwrap_or_else(|| panic!("{icon:?} did not rasterise"));
            assert_eq!(mask.coverage.len(), 16 * 16);
            let ink = mask.coverage.iter().filter(|c| **c > 0).count();
            assert!(ink > 8, "{icon:?} saiu quase vazio ({ink} px)");
        }
    }

    /// At the sizes the widget actually uses (9 to 19 px) no icon may vanish —
    /// that is the real risk of a thin stroke at a small scale.
    #[test]
    fn icons_survive_the_sizes_actually_used() {
        for size in [9, 10, 12, 13, 14, 16, 19] {
            for icon in ALL {
                let mask = rasterize(icon, size).unwrap();
                let ink = mask.coverage.iter().filter(|c| **c > 0).count();
                assert!(ink > 4, "{icon:?} at {size}px came out invisible ({ink} px)");
            }
        }
    }

    /// Nothing may spill out of the box: the renderer positions the mask
    /// assuming it is exactly `size`×`size`.
    #[test]
    fn mask_is_square_and_bounded() {
        let mask = rasterize(Icon::Mouse, 20).unwrap();
        assert_eq!(mask.size, 20);
        assert_eq!(mask.coverage.len(), 400);
    }

    #[test]
    fn cache_returns_same_mask_for_repeated_requests() {
        let mut cache = IconCache::default();
        let first: Vec<u8> = cache.get(Icon::Bolt, 12).unwrap().coverage.clone();
        let second = &cache.get(Icon::Bolt, 12).unwrap().coverage;
        assert_eq!(&first, second);
    }

    #[test]
    fn zero_size_yields_nothing() {
        let mut cache = IconCache::default();
        assert!(cache.get(Icon::Bulb, 0).is_none());
    }

    #[test]
    fn device_kinds_map_to_their_icons() {
        use crate::config::DeviceKind;
        assert_eq!(Icon::for_device(DeviceKind::Headset), Icon::Headset);
        assert_eq!(Icon::for_device(DeviceKind::Keyboard), Icon::Keyboard);
        assert_eq!(Icon::for_device(DeviceKind::Mouse), Icon::Mouse);
    }
}
