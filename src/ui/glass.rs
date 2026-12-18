//! "Liquid Glass" on the CPU: a lightly blurred screen snapshot seen through a clear center and
//! a refracting bevel, with directional reflections from the front and back of the rim.
//! shortcut: the snapshot is taken when the bar opens, so moving content behind it (video) stays
//! frozen until it is reopened; live would need Windows.Graphics.Capture.
use super::*;

pub const BACKDROP_BLUR_DIP: i32 = 3;
pub const PRISMATIC_BLUR_DIP: i32 = 1;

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
        let (sw, sh) = ((w / 2).max(1) as usize, (h / 2).max(1) as usize);
        let mut px = vec![0u8; sw * sh * 4];
        win::capture_screen(x, y, w, h, |full| {
            let stride = w as usize * 4;
            for (y, row) in px.chunks_exact_mut(sw * 4).enumerate() {
                let top = &full[2 * y * stride..];
                let bottom = &top[if h > 1 { stride } else { 0 }..];
                for (x, pixel) in row.chunks_exact_mut(4).enumerate() {
                    let left = x * 8;
                    let right = left + if w > 1 { 4 } else { 0 };
                    for c in 0..3 {
                        let sum = top[left + c] as u16 + top[right + c] as u16
                            + bottom[left + c] as u16 + bottom[right + c] as u16;
                        pixel[c] = (sum / 4) as u8;
                    }
                }
            }
        })?;
        box_blur(&mut px, sw, sh, (blur / 2).max(0) as usize, 2);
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
fn box_blur(px: &mut [u8], w: usize, h: usize, r: usize, passes: usize) {
    if r == 0 || w == 0 || h == 0 {
        return;
    }
    let mut tmp = vec![0u8; px.len()];
    for _ in 0..passes {
        blur_rows(px, &mut tmp, w, h, r);
        transpose(&tmp, px, w, h);
        blur_rows(px, &mut tmp, h, w, r);
        transpose(&tmp, px, h, w);
    }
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

fn transpose(src: &[u8], out: &mut [u8], w: usize, h: usize) {
    for y in 0..h {
        for x in 0..w {
            out[(x * h + y) * 4..][..4].copy_from_slice(&src[(y * w + x) * 4..][..4]);
        }
    }
}

#[derive(Clone, Copy)]
pub struct Style {
    pub tint: COLORREF,
    pub opacity: u8,
    pub prismatic: bool,
}

/// Renders the glass for a window at screen (wx, wy) of size w × h. Opaque BGRA.
pub fn render(bd: &Backdrop, wx: i32, wy: i32, w: i32, h: i32, dpi: u32, style: Style) -> Vec<u8> {
    let d = |v: f32| v * dpi as f32 / 96.0;
    let (hx, hy) = (w as f32 / 2.0, h as f32 / 2.0);
    let radius = d(8.0).min(hx).min(hy); // DWM rounds the window corners.
    let bezel = d(if style.prismatic { 26.0 } else { 20.0 }).min(hx).min(hy);
    let max_shift = bezel * 0.9;
    let dispersion = if style.prismatic { 0.28 } else { 0.04 };
    let spreads = [1.0 + dispersion, 1.0, 1.0 - dispersion];
    let rim = d(1.8);
    let inner_rim = d(3.5);
    let inner_width = d(2.0);
    let normal_blend = d(4.0);
    let (ox, oy) = ((wx - bd.x) as f32, (wy - bd.y) as f32);
    // Adaptive like Apple's vibrancy: when the backdrop fights the text color (bright page behind a
    // dark theme, or the reverse), the tint gets stronger.
    let [tr, tg, tb] = parts(style.tint);
    let tint_luma = (0.299 * tr as f32 + 0.587 * tg as f32 + 0.114 * tb as f32) / 255.0;
    let clash = (bd.luma(ox as i32, oy as i32, w, h) - tint_luma).abs();
    let a = (style.opacity as f32 / 100.0).max(clash * 0.8).min(1.0);
    let tint = [tb as f32, tg as f32, tr as f32];
    let light = (-0.5f32, -0.866f32); // from above, slightly left
    let mut out = vec![255u8; (w * h * 4).max(0) as usize];
    for y in 0..h {
        let top_sheen = (1.0 - y as f32 / (h as f32 * 0.35)).max(0.0);
        for x in 0..w {
            let (px, py) = (x as f32 + 0.5 - hx, y as f32 + 0.5 - hy);
            let (qx, qy) = (px.abs() - (hx - radius), py.abs() - (hy - radius));
            // Only the four rounded corners need a Euclidean distance.
            let depth = if qx > 0.0 && qy > 0.0 { radius - qx.hypot(qy) } else { radius - qx.max(qy) };
            let (sx, sy) = (ox + x as f32 + 0.5, oy + y as f32 + 0.5);
            let across = (x as f32 + 0.5) / w as f32;
            let mut reflection = 0.035 * top_sheen * top_sheen * (1.0 - across * 0.65);
            let mut reflected = [255.0; 3];
            let mut transmission = 1.0;
            let c = if depth < bezel {
                // Blend normals inside the corners so the lens has no diagonal seams where
                // the closest edge switches between the horizontal and vertical sides.
                let blend = (normal_blend - qx.max(qy)).max(0.0);
                let (qx, qy) = (qx + blend, qy + blend);
                let (nx, ny) = if qx > 0.0 && qy > 0.0 {
                    let l = qx.hypot(qy);
                    (qx / l * px.signum(), qy / l * py.signum())
                } else if qx > qy {
                    (px.signum(), 0.0)
                } else {
                    (0.0, py.signum())
                };
                // The bevel transitions smoothly from the flat face to the steep outer edge.
                // Blue bends slightly more than red, visible only near the rim.
                let k = 1.0 - depth.max(0.0) / bezel;
                let shift = max_shift * k * k * (3.0 - 2.0 * k);
                let (dx, dy) = (nx * shift, ny * shift);
                let color: [f32; 3] = std::array::from_fn(|ch| {
                    let spread = spreads[ch];
                    bd.sample(sx + dx * spread, sy + dy * spread, ch)
                });

                // Grazing angles reflect more light. The upper-left highlight is backed by a
                // weaker inner reflection on the opposite side and a darker band beneath it.
                let facing = nx * light.0 + ny * light.1;
                let key = facing.max(0.0) * (1.0 - 0.45 * across);
                let bounce = (-facing).max(0.0) * (0.35 + 0.65 * across);
                let grazing = k * k * k * k;
                let outer = (1.0 - depth / rim).clamp(0.0, 1.0);
                let inner = (1.0 - (depth - inner_rim).abs() / inner_width).max(0.0);
                reflection += grazing * (0.035 + 0.14 * key)
                    + outer * (0.10 + 0.54 * key + 0.12 * bounce)
                    + inner * inner * 0.19 * bounce;
                transmission -= 0.30 * k * k * (1.0 - grazing);
                if style.prismatic {
                    // The inner glass surface reflects a compressed strip of the nearby desktop.
                    let rim_reflection = k * k * (0.21 + 0.12 * bounce);
                    let ray = depth.max(0.0) * 1.2 + d(5.0);
                    let environment = bd.sample3(sx - nx * ray, sy - ny * ray);
                    reflection += rim_reflection;
                    for (target, color) in reflected.iter_mut().zip(environment) {
                        *target -= (255.0 - color) * rim_reflection / reflection;
                    }
                }
                color
            } else {
                bd.sample3(sx, sy)
            };
            let o = ((y * w + x) * 4) as usize;
            for ch in 0..3 {
                let v = (c[ch] + (tint[ch] - c[ch]) * a) * transmission;
                out[o + ch] = (v + (reflected[ch] - v) * reflection.min(1.0)) as u8;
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
        box_blur(&mut px, w, h, 1, 1);
        assert_eq!(px[(w + 8) * 4], 200, "flat area unchanged");
        assert_eq!(px[(w + 1) * 4], 0, "flat dark area unchanged");
        let edge = px[(w + 5) * 4];
        assert!(edge > 0 && edge < 200, "edge softened: {edge}");
    }

    #[test]
    fn glass_tints_the_middle_and_lights_the_top_rim() {
        let (w, h) = (100, 80); // middle is deeper than the 22 px bezel
        let bd = Backdrop { x: 0, y: 0, w: (w + 20) / 2, h: (h + 20) / 2, px: vec![100; ((w + 20) * (h + 20)) as usize] }; // half resolution
        let style = Style { tint: rgb(0, 0, 0), opacity: 50, prismatic: false };
        let out = render(&bd, 10, 10, w, h, 96, style);
        let at = |x: i32, y: i32| out[((y * w + x) * 4) as usize];
        assert_eq!(at(50, 40), 50, "middle: backdrop 100 tinted 50 % toward black");
        let bright = Backdrop { px: vec![250; bd.px.len()], ..bd };
        let out2 = render(&bright, 10, 10, w, h, 96, Style { opacity: 20, ..style });
        assert!(out2[((40 * w + 50) * 4) as usize] < 100, "bright backdrop behind dark glass gets a stronger tint");
        assert!(at(50, 0) > at(50, 79), "top rim is lit more than the bottom rim");
        assert!(at(50, 0) > 100, "rim is a highlight");
    }

    #[test]
    fn bevel_refracts_blue_farther_than_red() {
        let mut bd = Backdrop { x: 0, y: 0, w: 80, h: 50, px: vec![255; 80 * 50 * 4] };
        for row in bd.px.chunks_exact_mut(80 * 4) {
            for (x, pixel) in row.chunks_exact_mut(4).enumerate() {
                pixel[..3].fill((x * 3) as u8);
            }
        }
        let style = Style { tint: rgb(120, 120, 120), opacity: 0, prismatic: false };
        let standard = render(&bd, 30, 10, 100, 80, 96, style);
        let prismatic = render(&bd, 30, 10, 100, 80, 96, Style { prismatic: true, ..style });
        let split = |pixels: &[u8], x: usize| {
            let i = (40 * 100 + x) * 4;
            i16::from(pixels[i]) - i16::from(pixels[i + 2])
        };

        // On a grayscale ramp, the wider blue shift samples darker pixels at the
        // left bevel and brighter pixels at the right bevel.
        assert!(split(&standard, 3) < 0);
        assert!(split(&standard, 96) > 0);
        assert!(split(&prismatic, 3) < split(&standard, 3));
        assert!(split(&prismatic, 96) > split(&standard, 96));
        let center = (40 * 100 + 50) * 4;
        assert_eq!(standard[center..][..4], prismatic[center..][..4]);
    }
}
