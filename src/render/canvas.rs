//! Premultiplied BGRA buffer and the drawing primitives.
//!
//! This is the format both platforms consume without conversion: on Windows
//! the bytes go into the DIB section `UpdateLayeredWindow` presents; on Linux,
//! into the `wl_shm` buffer in `Argb8888` (which, on the little-endian targets
//! supported here, has exactly the same byte order).
//!
//! The primitives come from the original GDI renderer with no change of
//! formula — they just write into a `Vec` instead of a raw pointer.
//! Anti-aliasing still comes from the signed distance to the outline, so the
//! result is pixel-for-pixel what Windows already drew.

/// Drawing surface: BGRA, 8 bits per channel, premultiplied alpha.
pub struct Canvas {
    width: i32,
    height: i32,
    pixels: Vec<u8>,
}

impl Canvas {
    pub fn new(width: i32, height: i32) -> Self {
        Self {
            width,
            height,
            pixels: vec![0u8; (width.max(0) * height.max(0) * 4) as usize],
        }
    }

    pub fn width(&self) -> i32 {
        self.width
    }

    pub fn height(&self) -> i32 {
        self.height
    }

    pub fn bytes(&self) -> &[u8] {
        &self.pixels
    }

    /// Resizes, discarding the contents. Used when the number of cells changes
    /// the widget's height.
    pub fn resize(&mut self, width: i32, height: i32) {
        self.width = width;
        self.height = height;
        self.pixels = vec![0u8; (width.max(0) * height.max(0) * 4) as usize];
    }

    /// Replaces the whole content with a precomputed layer of the same size.
    pub fn blit_layer(&mut self, layer: &[u8]) {
        debug_assert_eq!(layer.len(), self.pixels.len());
        self.pixels.copy_from_slice(layer);
    }

    /// Composites one pixel source-over onto the current content.
    pub fn put_pixel(&mut self, x: i32, y: i32, color: [u8; 3], alpha: u8) {
        if x < 0 || y < 0 || x >= self.width || y >= self.height {
            return;
        }
        let i = ((y * self.width + x) * 4) as usize;
        let a = alpha as u32;
        let inv = 255 - a;
        let p = &mut self.pixels[i..i + 4];
        // `color` arrives in RGB order; the buffer is BGRA, hence the swap.
        p[0] = ((color[2] as u32 * a + p[0] as u32 * inv) / 255) as u8;
        p[1] = ((color[1] as u32 * a + p[1] as u32 * inv) / 255) as u8;
        p[2] = ((color[0] as u32 * a + p[2] as u32 * inv) / 255) as u8;
        p[3] = (a + p[3] as u32 * inv / 255) as u8;
    }

    /// Fills a rounded rectangle with an anti-aliased edge, based on the signed
    /// distance to the outline.
    pub fn fill_rounded_rect(
        &mut self,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        r: f32,
        color: [u8; 3],
        alpha: u8,
    ) {
        if w <= 0 || h <= 0 {
            return;
        }
        let r = r.min(w as f32 / 2.0).min(h as f32 / 2.0);
        for yy in y..(y + h) {
            for xx in x..(x + w) {
                let d = rounded_rect_dist(xx, yy, x, y, w, h, r);
                let cov = (0.5 - d).clamp(0.0, 1.0);
                if cov > 0.0 {
                    self.put_pixel(xx, yy, color, (alpha as f32 * cov) as u8);
                }
            }
        }
    }

    /// Strokes only the 1 px border of the rounded rectangle, anti-aliased.
    pub fn stroke_rounded_rect(
        &mut self,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        r: f32,
        color: [u8; 3],
        alpha: u8,
    ) {
        for yy in (y - 1)..(y + h + 1) {
            for xx in (x - 1)..(x + w + 1) {
                let d = rounded_rect_dist(xx, yy, x, y, w, h, r).abs();
                let cov = (1.0 - d).clamp(0.0, 1.0);
                if cov > 0.0 {
                    self.put_pixel(xx, yy, color, (alpha as f32 * cov) as u8);
                }
            }
        }
    }

    /// Composites a coverage mask (one byte per pixel) at the given position.
    /// This is how text and icons reach the canvas.
    pub fn blend_mask(
        &mut self,
        mask: &[u8],
        mask_w: i32,
        mask_h: i32,
        x: i32,
        y: i32,
        color: [u8; 3],
        alpha: u8,
    ) {
        for my in 0..mask_h {
            for mx in 0..mask_w {
                let cov = mask[(my * mask_w + mx) as usize];
                if cov == 0 {
                    continue;
                }
                let a = (cov as u32 * alpha as u32 / 255) as u8;
                self.put_pixel(x + mx, y + my, color, a);
            }
        }
    }
}

/// Signed distance from the pixel centre (xx+0.5, yy+0.5) to the outline of
/// the rounded rectangle (negative inside).
fn rounded_rect_dist(xx: i32, yy: i32, x: i32, y: i32, w: i32, h: i32, r: f32) -> f32 {
    let px = xx as f32 + 0.5;
    let py = yy as f32 + 0.5;
    let cx = x as f32 + w as f32 / 2.0;
    let cy = y as f32 + h as f32 / 2.0;
    let hx = w as f32 / 2.0 - r;
    let hy = h as f32 / 2.0 - r;
    let dx = (px - cx).abs() - hx;
    let dy = (py - cy).abs() - hy;
    let ox = dx.max(0.0);
    let oy = dy.max(0.0);
    let outside = (ox * ox + oy * oy).sqrt();
    let inside = dx.max(dy).min(0.0);
    outside + inside - r
}

/// The panel's background layer (rounded corners), precomputed once per size:
/// it is constant between repaints, so recomputing it every frame would be
/// pure waste.
pub fn build_panel_layer(w: usize, h: usize, radius: usize, bgr: [u8; 3], panel_alpha: u8) -> Vec<u8> {
    let mask = build_panel_mask(w, h, radius);
    let mut buf = vec![0u8; w * h * 4];
    for y in 0..h {
        for x in 0..w {
            let m = mask[y * w + x];
            if m == 0 {
                continue;
            }
            let final_alpha = (m as u16 * panel_alpha as u16 / 255) as u8;
            let i = (y * w + x) * 4;
            buf[i] = (bgr[0] as u16 * final_alpha as u16 / 255) as u8;
            buf[i + 1] = (bgr[1] as u16 * final_alpha as u16 / 255) as u8;
            buf[i + 2] = (bgr[2] as u16 * final_alpha as u16 / 255) as u8;
            buf[i + 3] = final_alpha;
        }
    }
    buf
}

fn build_panel_mask(w: usize, h: usize, r: usize) -> Vec<u8> {
    let mut mask = vec![0u8; w * h];
    for y in 0..h {
        for x in 0..w {
            let in_corner = (x < r || x >= w - r) && (y < r || y >= h - r);
            if !in_corner {
                mask[y * w + x] = 255;
                continue;
            }
            // 2x2 super-sampling inside the pixel to smooth the corner.
            let cx = if x < r { r as f32 } else { (w - r) as f32 };
            let cy = if y < r { r as f32 } else { (h - r) as f32 };
            let mut covered = 0u32;
            for sy in 0..2 {
                for sx in 0..2 {
                    let fx = x as f32 + (sx as f32 + 0.5) / 2.0;
                    let fy = y as f32 + (sy as f32 + 0.5) / 2.0;
                    let dx = fx - cx;
                    let dy = fy - cy;
                    if dx * dx + dy * dy <= (r as f32) * (r as f32) {
                        covered += 1;
                    }
                }
            }
            mask[y * w + x] = (covered * 255 / 4) as u8;
        }
    }
    mask
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_canvas_is_transparent() {
        let c = Canvas::new(4, 3);
        assert_eq!(c.bytes().len(), 4 * 3 * 4);
        assert!(c.bytes().iter().all(|b| *b == 0));
    }

    #[test]
    fn put_pixel_writes_premultiplied_bgra() {
        let mut c = Canvas::new(1, 1);
        c.put_pixel(0, 0, [255, 0, 0], 255);
        // Vermelho opaco em BGRA.
        assert_eq!(c.bytes(), &[0, 0, 255, 255]);
    }

    #[test]
    fn put_pixel_at_half_alpha_premultiplies_channels() {
        let mut c = Canvas::new(1, 1);
        c.put_pixel(0, 0, [255, 255, 255], 128);
        let px = c.bytes();
        assert_eq!(px[3], 128);
        // Premultiplied: no channel ever exceeds the alpha.
        assert!(px[0] <= px[3] && px[1] <= px[3] && px[2] <= px[3]);
    }

    #[test]
    fn put_pixel_out_of_bounds_is_ignored() {
        let mut c = Canvas::new(2, 2);
        c.put_pixel(-1, 0, [255, 255, 255], 255);
        c.put_pixel(0, 5, [255, 255, 255], 255);
        c.put_pixel(2, 2, [255, 255, 255], 255);
        assert!(c.bytes().iter().all(|b| *b == 0));
    }

    /// Two opaque writes in a row must not accumulate past 255.
    #[test]
    fn opaque_over_opaque_stays_saturated() {
        let mut c = Canvas::new(1, 1);
        c.put_pixel(0, 0, [255, 255, 255], 255);
        c.put_pixel(0, 0, [0, 255, 0], 255);
        assert_eq!(c.bytes(), &[0, 255, 0, 255]);
    }

    #[test]
    fn panel_layer_center_is_opaque_and_corner_is_clear() {
        let (w, h, r) = (20usize, 20usize, 6usize);
        let layer = build_panel_layer(w, h, r, [0x1C, 0x18, 0x17], 242);
        let center = (10 * w + 10) * 4;
        assert_eq!(layer[center + 3], 242);
        // The pixel at (0,0) is outside the corner arc.
        assert_eq!(layer[3], 0);
    }

    #[test]
    fn fill_rounded_rect_covers_center() {
        let mut c = Canvas::new(20, 20);
        c.fill_rounded_rect(2, 2, 16, 16, 4.0, [255, 255, 255], 255);
        let center = (10 * 20 + 10) as usize * 4;
        assert_eq!(c.bytes()[center + 3], 255);
    }

    #[test]
    fn blend_mask_places_coverage_at_offset() {
        let mut c = Canvas::new(4, 4);
        let mask = [255u8, 0, 0, 255];
        c.blend_mask(&mask, 2, 2, 1, 1, [255, 255, 255], 255);
        let at = |x: i32, y: i32| c.bytes()[((y * 4 + x) * 4 + 3) as usize];
        assert_eq!(at(1, 1), 255);
        assert_eq!(at(2, 1), 0);
        assert_eq!(at(2, 2), 255);
        assert_eq!(at(0, 0), 0);
    }
}
