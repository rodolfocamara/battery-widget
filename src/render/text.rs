//! Text rasterisation.
//!
//! Replaces GDI's `DrawTextW`. The original renderer drew text into a helper
//! DIB in white-on-black and read the luminance back as coverage, precisely to
//! get per-pixel alpha — fontdue returns that coverage directly, so the path
//! is shorter and the result the same.
//!
//! The module does not keep the font: it builds an atlas of the glyphs the
//! widget actually uses and **drops the font object right after**. The reason
//! is footprint — loading the whole of DejaVu Sans Bold cost ~18 MB of heap
//! (thousands of glyphs processed) to draw eleven characters at a single size.
//! With the atlas, what remains is a handful of 15×15 px bitmaps.
//!
//! The font is not embedded in the binary either: both systems already ship a
//! decent bold sans, and loading from disk avoids ~700 KB of blob in the
//! repository. The path can be pinned with `BATTERY_WIDGET_FONT`.

use std::collections::HashMap;

use crate::render::canvas::Canvas;

/// Everything the widget writes: the battery numbers (0–100) and the "--" of
/// a missing reading. Any character outside this simply does not appear, so
/// adding new text means adding it here.
const CHARSET: &[char] = &['0', '1', '2', '3', '4', '5', '6', '7', '8', '9', '-'];

/// Candidates per platform, in order of preference. The first that exists
/// wins.
#[cfg(windows)]
const FONT_CANDIDATES: &[&str] = &[
    "C:\\Windows\\Fonts\\segoeuib.ttf",
    "C:\\Windows\\Fonts\\seguisb.ttf",
    "C:\\Windows\\Fonts\\arialbd.ttf",
];

#[cfg(not(windows))]
const FONT_CANDIDATES: &[&str] = &[
    "/usr/share/fonts/TTF/DejaVuSans-Bold.ttf",
    "/usr/share/fonts/dejavu/DejaVuSans-Bold.ttf",
    "/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf",
    "/usr/share/fonts/noto/NotoSans-Bold.ttf",
    "/usr/share/fonts/TTF/NotoSans-Bold.ttf",
    "/usr/share/fonts/liberation/LiberationSans-Bold.ttf",
    "/usr/share/fonts/TTF/LiberationSans-Bold.ttf",
];

/// A glyph already rasterised at the size in use.
struct Glyph {
    width: i32,
    height: i32,
    /// Positioning offsets returned by the rasteriser.
    xmin: i32,
    ymin: i32,
    advance: f32,
    coverage: Vec<u8>,
}

pub struct TextRenderer {
    glyphs: HashMap<char, Glyph>,
    ascent: f32,
}

impl TextRenderer {
    /// Builds the atlas at size `px`. Rebuilding it is the way to react to a
    /// DPI scale change.
    pub fn load(px: f32) -> Option<Self> {
        let font = load_font()?;
        let ascent = font
            .horizontal_line_metrics(px)
            .map(|m| m.ascent)
            .unwrap_or(px);
        let glyphs = CHARSET
            .iter()
            .map(|&ch| {
                let (metrics, coverage) = font.rasterize(ch, px);
                (
                    ch,
                    Glyph {
                        width: metrics.width as i32,
                        height: metrics.height as i32,
                        xmin: metrics.xmin,
                        ymin: metrics.ymin,
                        advance: metrics.advance_width,
                        coverage,
                    },
                )
            })
            .collect();
        // The whole font leaves the stage here; only the bitmaps above survive.
        drop(font);
        release_freed_memory();
        Some(Self { glyphs, ascent })
    }

    /// Total width of a string at the atlas size.
    fn advance_width(&self, text: &str) -> f32 {
        text.chars()
            .filter_map(|c| self.glyphs.get(&c))
            .map(|g| g.advance)
            .sum()
    }

    /// Draws `text` horizontally centred in the range `[x, x+w)` and top
    /// aligned at `y` — the same geometry as
    /// `DT_CENTER | DT_TOP | DT_SINGLELINE`.
    pub fn draw_centered(
        &self,
        canvas: &mut Canvas,
        text: &str,
        x: i32,
        y: i32,
        w: i32,
        color: [u8; 3],
        alpha: u8,
    ) {
        if text.is_empty() || alpha == 0 {
            return;
        }
        let total = self.advance_width(text);
        let mut pen = x as f32 + (w as f32 - total) / 2.0;
        // Alinhamento ao topo: a baseline fica um ascent abaixo de `y`.
        let baseline = y as f32 + self.ascent;

        for ch in text.chars() {
            let Some(g) = self.glyphs.get(&ch) else { continue };
            if g.width > 0 && g.height > 0 {
                let gx = (pen + g.xmin as f32).round() as i32;
                // ymin is the offset from the baseline to the bottom of the
                // bitmap (negative below it), so the top sits at
                // baseline - (h + ymin).
                let gy = (baseline - (g.height + g.ymin) as f32).round() as i32;
                canvas.blend_mask(&g.coverage, g.width, g.height, gx, gy, color, alpha);
            }
            pen += g.advance;
        }
    }
}

fn load_font() -> Option<fontdue::Font> {
    let mut candidates: Vec<std::path::PathBuf> = Vec::new();
    if let Some(env) = std::env::var_os("BATTERY_WIDGET_FONT") {
        candidates.push(std::path::PathBuf::from(env));
    }
    candidates.extend(FONT_CANDIDATES.iter().map(std::path::PathBuf::from));

    for path in candidates {
        let Ok(bytes) = std::fs::read(&path) else { continue };
        match fontdue::Font::from_bytes(bytes, fontdue::FontSettings::default()) {
            Ok(font) => {
                crate::log::write(&format!("font: {}", path.display()));
                return Some(font);
            }
            Err(e) => crate::log::write(&format!("invalid font {}: {e}", path.display())),
        }
    }
    crate::log::write("font: no candidate found — text will not be drawn");
    None
}

/// Returns the heap freed by dropping the font to the system. Without this
/// the glibc allocator keeps the ~18 MB around for reuse and the process stays
/// "fat" forever, despite using none of it.
#[cfg(target_os = "linux")]
fn release_freed_memory() {
    // SAFETY: malloc_trim takes no pointers; passing 0 asks for all free space
    // at the top of the heap to go back to the system.
    unsafe {
        libc::malloc_trim(0);
    }
}

#[cfg(not(target_os = "linux"))]
fn release_freed_memory() {}

#[cfg(test)]
mod tests {
    use super::*;

    const PX: f32 = 15.0;

    /// With no font on the system the test has nothing to check — skipping
    /// beats failing for a reason that is not the code's.
    fn renderer() -> Option<TextRenderer> {
        TextRenderer::load(PX)
    }

    #[test]
    fn draws_visible_coverage() {
        let Some(tr) = renderer() else { return };
        let mut c = Canvas::new(40, 24);
        tr.draw_centered(&mut c, "88", 0, 2, 40, [255, 255, 255], 255);
        let painted = c.bytes().chunks(4).filter(|p| p[3] > 0).count();
        assert!(painted > 20, "esperava pixels desenhados, veio {painted}");
    }

    #[test]
    fn empty_text_draws_nothing() {
        let Some(tr) = renderer() else { return };
        let mut c = Canvas::new(20, 20);
        tr.draw_centered(&mut c, "", 0, 0, 20, [255, 255, 255], 255);
        assert!(c.bytes().iter().all(|b| *b == 0));
    }

    #[test]
    fn zero_alpha_draws_nothing() {
        let Some(tr) = renderer() else { return };
        let mut c = Canvas::new(20, 20);
        tr.draw_centered(&mut c, "50", 0, 0, 20, [255, 255, 255], 0);
        assert!(c.bytes().iter().all(|b| *b == 0));
    }

    /// Every character the renderer can ask for must exist in the atlas — a
    /// missing glyph vanishes silently from the widget.
    #[test]
    fn charset_covers_every_value_the_widget_prints() {
        let Some(tr) = renderer() else { return };
        for value in 0..=100i8 {
            for ch in value.to_string().chars() {
                assert!(tr.glyphs.contains_key(&ch), "faltou o glifo {ch:?}");
            }
        }
        for ch in "--".chars() {
            assert!(tr.glyphs.contains_key(&ch), "faltou o glifo {ch:?}");
        }
    }

    /// Text must stay inside the requested range — if it spills, either the
    /// centring or the baseline is wrong.
    #[test]
    fn stays_within_the_requested_box() {
        let Some(tr) = renderer() else { return };
        let w = 48;
        let mut c = Canvas::new(w, 30);
        tr.draw_centered(&mut c, "100", 0, 4, w, [255, 255, 255], 255);
        for y in 0..30 {
            for x in [0, w - 1] {
                let a = c.bytes()[((y * w + x) * 4 + 3) as usize];
                assert_eq!(a, 0, "texto vazou na coluna {x}, linha {y}");
            }
        }
    }

    /// Centring: "1" and "100" must have centres of mass close together.
    #[test]
    fn centers_text_horizontally() {
        let Some(tr) = renderer() else { return };
        let w = 48;
        let center_of_mass = |text: &str| {
            let mut c = Canvas::new(w, 30);
            tr.draw_centered(&mut c, text, 0, 4, w, [255, 255, 255], 255);
            let (mut sum, mut count) = (0i64, 0i64);
            for y in 0..30 {
                for x in 0..w {
                    if c.bytes()[((y * w + x) * 4 + 3) as usize] > 0 {
                        sum += x as i64;
                        count += 1;
                    }
                }
            }
            sum as f64 / count.max(1) as f64
        };
        let narrow = center_of_mass("1");
        let wide = center_of_mass("100");
        assert!(
            (narrow - wide).abs() < 3.0,
            "centros divergem: '1'={narrow:.1} '100'={wide:.1}"
        );
    }
}
