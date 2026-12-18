//! "Liquid Glass" on the CPU: a snapshot of the screen behind the bar, lightly blurred, bent like a
//! lens along the edges (red bends a bit more than blue), tinted, and lit along the rim from above.
//! shortcut: the snapshot is taken when the bar opens, so moving content behind it (video) stays
//! frozen until it is reopened; live would need Windows.Graphics.Capture.
use super::*;

pub struct Backdrop {
    /// Screen position of the snapshot's top-left pixel.
    pub x: i32,
    pub y: i32,
    /// Stored at half resolution: it is blurred anyway, and blurring a quarter of the pixels is 4× faster.
    w: i32,
    h: i32,
    px: Vec<u8>,
}

impl Backdrop {
    pub fn capture(x: i32, y: i32, w: i32, h: i32, blur: i32) -> Option<Self> {
        let full = win::capture_screen(x, y, w, h)?;
        let (sw, sh) = ((w / 2).max(1) as usize, (h / 2).max(1) as usize);
        let mut px = vec![0u8; sw * sh * 4];
        for yy in 0..sh {
            for xx in 0..sw {
                for c in 0..3 {
                    let at = |dx: usize, dy: usize| full[(((yy * 2 + dy).min(h as usize - 1)) * w as usize + (xx * 2 + dx).min(w as usize - 1)) * 4 + c] as u32;
                    px[(yy * sw + xx) * 4 + c] = ((at(0, 0) + at(1, 0) + at(0, 1) + at(1, 1)) / 4) as u8;
                }
            }
        }
        for _ in 0..2 {
            box_blur(&mut px, sw, sh, (blur / 2).max(0) as usize); // two box passes ≈ gaussian
        }
        Some(Self { x, y, w: sw as i32, h: sh as i32, px })
    }

    fn idx(&self, x: i32, y: i32) -> usize {
        ((y.clamp(0, self.h - 1) * self.w + x.clamp(0, self.w - 1)) * 4) as usize
    }

    /// Average brightness (0..1) of the area a window at offset (x, y) of size w × h would cover.
    fn luma(&self, x: i32, y: i32, w: i32, h: i32) -> f32 {
        let (mut sum, mut n) = (0f32, 0f32);
        for yy in (y / 2..(y + h) / 2).step_by(4) {
            for xx in (x / 2..(x + w) / 2).step_by(4) {
                let i = self.idx(xx, yy);
                sum += 0.114 * self.px[i] as f32 + 0.587 * self.px[i + 1] as f32 + 0.299 * self.px[i + 2] as f32;
                n += 1.0;
            }
        }
        sum / n.max(1.0) / 255.0
    }

    /// Bilinear sample of all three channels at a full-resolution position.
    fn sample3(&self, x: f32, y: f32) -> [f32; 3] {
        let (x, y) = (x / 2.0 - 0.5, y / 2.0 - 0.5);
        let (x0, y0) = (x.floor() as i32, y.floor() as i32);
        let (fx, fy) = (x - x0 as f32, y - y0 as f32);
        let corners = [(self.idx(x0, y0), (1.0 - fx) * (1.0 - fy)), (self.idx(x0 + 1, y0), fx * (1.0 - fy)), (self.idx(x0, y0 + 1), (1.0 - fx) * fy), (self.idx(x0 + 1, y0 + 1), fx * fy)];
        let mut c = [0f32; 3];
        for (i, wgt) in corners {
            for (ch, v) in c.iter_mut().enumerate() {
                *v += self.px[i + ch] as f32 * wgt;
            }
        }
        c
    }

    /// Bilinear sample of one channel at a fractional full-resolution position.
    fn sample(&self, x: f32, y: f32, ch: usize) -> f32 {
        let (x, y) = (x / 2.0 - 0.5, y / 2.0 - 0.5);
        let (x0, y0) = (x.floor() as i32, y.floor() as i32);
        let (fx, fy) = (x - x0 as f32, y - y0 as f32);
        let p = |x: i32, y: i32| self.px[self.idx(x, y) + ch] as f32;
        (p(x0, y0) * (1.0 - fx) + p(x0 + 1, y0) * fx) * (1.0 - fy) + (p(x0, y0 + 1) * (1.0 - fx) + p(x0 + 1, y0 + 1) * fx) * fy
    }
}

/// Box blur of the BGR channels, radius `r`, edges clamped: rows, then columns via a transpose.
fn box_blur(px: &mut [u8], w: usize, h: usize, r: usize) {
    if r == 0 || w == 0 || h == 0 {
        return;
    }
    let mut tmp = vec![0u8; px.len()];
    blur_rows(px, &mut tmp, w, h, r);
    let mut t = transpose(&tmp, w, h);
    blur_rows(&t, &mut tmp, h, w, r);
    t = transpose(&tmp, h, w);
    px.copy_from_slice(&t);
}

fn blur_rows(src: &[u8], dst: &mut [u8], w: usize, h: usize, r: usize) {
    let n = (2 * r + 1) as u32;
    for (row, out) in src.chunks_exact(w * 4).zip(dst.chunks_exact_mut(w * 4)).take(h) {
        for c in 0..3 {
            let at = |i: isize| row[i.clamp(0, w as isize - 1) as usize * 4 + c] as u32;
            let mut sum: u32 = (-(r as isize)..=r as isize).map(at).sum();
            for i in 0..w {
                out[i * 4 + c] = (sum / n) as u8;
                sum = sum + at(i as isize + r as isize + 1) - at(i as isize - r as isize);
            }
        }
    }
}

fn transpose(src: &[u8], w: usize, h: usize) -> Vec<u8> {
    let mut out = vec![0u8; src.len()];
    for y in 0..h {
        for x in 0..w {
            out[(x * h + y) * 4..][..4].copy_from_slice(&src[(y * w + x) * 4..][..4]);
        }
    }
    out
}

/// Renders the glass for a window at screen (wx, wy) of size w × h. Opaque BGRA.
pub fn render(bd: &Backdrop, wx: i32, wy: i32, w: i32, h: i32, dpi: u32, tint: COLORREF, opacity: u8) -> Vec<u8> {
    let d = |v: f32| v * dpi as f32 / 96.0;
    let (radius, bezel, rim) = (d(8.0), d(22.0), d(1.6)); // radius matches DWM's rounded corners
    let (hx, hy) = (w as f32 / 2.0, h as f32 / 2.0);
    let (ox, oy) = ((wx - bd.x) as f32, (wy - bd.y) as f32);
    // Adaptive like Apple's vibrancy: when the backdrop fights the text color (bright page behind a
    // dark theme, or the reverse), the tint gets stronger.
    let [tr, tg, tb] = parts(tint);
    let tint_luma = (0.299 * tr as f32 + 0.587 * tg as f32 + 0.114 * tb as f32) / 255.0;
    let clash = (bd.luma(ox as i32, oy as i32, w, h) - tint_luma).abs();
    let a = (opacity as f32 / 100.0).max(clash * 0.8).min(1.0);
    let tint = [tb as f32, tg as f32, tr as f32];
    let light = (-0.5f32, -0.866f32); // from above, slightly left
    let mut out = vec![255u8; (w * h * 4).max(0) as usize];
    for y in 0..h {
        let sheen = (0.07 * (1.0 - y as f32 / (h as f32 * 0.35))).max(0.0);
        for x in 0..w {
            let (px, py) = (x as f32 + 0.5 - hx, y as f32 + 0.5 - hy);
            let (qx, qy) = (px.abs() - (hx - radius), py.abs() - (hy - radius));
            let depth = radius - qx.max(0.0).hypot(qy.max(0.0)) - qx.max(qy).min(0.0); // 0 at the edge, grows inward
            let (sx, sy) = (ox + x as f32 + 0.5, oy + y as f32 + 0.5);
            let mut c = [0f32; 3];
            let mut white = sheen;
            if depth < bezel {
                // Outward normal of the rounded rectangle.
                let (nx, ny) = if qx > 0.0 && qy > 0.0 {
                    let l = qx.hypot(qy).max(1e-3);
                    (qx / l * px.signum(), qy / l * py.signum())
                } else if qx > qy {
                    (px.signum(), 0.0)
                } else {
                    (0.0, py.signum())
                };
                // Lens: near the edge the glass shows what lies further out, squeezed in.
                let k = 1.0 - depth.max(0.0) / bezel;
                let shift = bezel * 0.6 * k * k;
                for (ch, spread) in [(0usize, 0.92f32), (1, 1.0), (2, 1.08)] {
                    c[ch] = bd.sample(sx + nx * shift * spread, sy + ny * shift * spread, ch);
                }
                let facing = nx * light.0 + ny * light.1;
                let on_rim = (1.0 - depth / rim).clamp(0.0, 1.0);
                white += on_rim * (0.18 + 0.6 * facing.max(0.0) + 0.3 * (-facing).max(0.0)) + 0.12 * k * k * k;
            } else {
                c = bd.sample3(sx, sy);
            }
            let o = ((y * w + x) * 4) as usize;
            for ch in 0..3 {
                let v = c[ch] + (tint[ch] - c[ch]) * a;
                out[o + ch] = (v + (255.0 - v) * white.min(1.0)) as u8;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blur_keeps_flat_color_and_softens_edges() {
        let (w, h) = (9, 3);
        let mut px = vec![0u8; w * h * 4];
        for y in 0..h {
            for x in 5..w {
                px[(y * w + x) * 4..][..3].copy_from_slice(&[200, 200, 200]);
            }
        }
        box_blur(&mut px, w, h, 1);
        assert_eq!(px[(w + 8) * 4], 200, "flat area unchanged");
        assert_eq!(px[(w + 1) * 4], 0, "flat dark area unchanged");
        let edge = px[(w + 5) * 4];
        assert!(edge > 0 && edge < 200, "edge softened: {edge}");
    }

    #[test]
    fn glass_tints_the_middle_and_lights_the_top_rim() {
        let (w, h) = (100, 80); // middle is deeper than the 22 px bezel
        let bd = Backdrop { x: 0, y: 0, w: (w + 20) / 2, h: (h + 20) / 2, px: vec![100; ((w + 20) * (h + 20)) as usize] }; // half resolution
        let out = render(&bd, 10, 10, w, h, 96, rgb(0, 0, 0), 50);
        let at = |x: i32, y: i32| out[((y * w + x) * 4) as usize];
        assert_eq!(at(50, 40), 50, "middle: backdrop 100 tinted 50 % toward black");
        let bright = Backdrop { px: vec![250; bd.px.len()], ..bd };
        let out2 = render(&bright, 10, 10, w, h, 96, rgb(0, 0, 0), 20);
        assert!(out2[((40 * w + 50) * 4) as usize] < 100, "bright backdrop behind dark glass gets a stronger tint");
        assert!(at(50, 0) > at(50, 79), "top rim is lit more than the bottom rim");
        assert!(at(50, 0) > 100, "rim is a highlight");
    }
}
