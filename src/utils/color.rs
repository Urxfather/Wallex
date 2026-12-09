use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct RgbaColor {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

impl RgbaColor {
    pub const fn new(r: f32, g: f32, b: f32, a: f32) -> Self {
        Self { r, g, b, a }
    }

    pub fn from_u8(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self {
            r: r as f32 / 255.0,
            g: g as f32 / 255.0,
            b: b as f32 / 255.0,
            a: a as f32 / 255.0,
        }
    }

    pub fn lerp(self, other: Self, t: f32) -> Self {
        let t = t.clamp(0.0, 1.0);
        Self {
            r: self.r + (other.r - self.r) * t,
            g: self.g + (other.g - self.g) * t,
            b: self.b + (other.b - self.b) * t,
            a: self.a + (other.a - self.a) * t,
        }
    }

    pub fn to_oklab(self) -> (f32, f32, f32) {
        let lin = |c: f32| -> f32 {
            let c = c.clamp(0.0, 1.0);
            if c <= 0.04045 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        };
        let r = lin(self.r);
        let g = lin(self.g);
        let b = lin(self.b);
        let l = (0.4122214708 * r + 0.5363325363 * g + 0.0514459929 * b)
            .max(0.0)
            .cbrt();
        let m = (0.2119034982 * r + 0.6806995451 * g + 0.1073969566 * b)
            .max(0.0)
            .cbrt();
        let s = (0.0883024619 * r + 0.2817188376 * g + 0.6299787005 * b)
            .max(0.0)
            .cbrt();
        (
            0.2104542553 * l + 0.7936177850 * m - 0.0040720468 * s,
            1.9779984951 * l - 2.4285922050 * m + 0.4505937099 * s,
            0.0259040371 * l + 0.7827717662 * m - 0.8086757660 * s,
        )
    }

    pub fn from_oklab(l_ok: f32, a_ok: f32, b_ok: f32, alpha: f32) -> Self {
        let gamma = |c: f32| -> f32 {
            let c = c.clamp(0.0, 1.0);
            if c <= 0.0031308 {
                c * 12.92
            } else {
                1.055 * c.powf(1.0 / 2.4) - 0.055
            }
        };
        let l_ = l_ok + 0.3963377774 * a_ok + 0.2158037573 * b_ok;
        let m_ = l_ok - 0.1055613458 * a_ok - 0.0638541728 * b_ok;
        let s_ = l_ok - 0.0894841775 * a_ok - 1.2914855480 * b_ok;
        let l = l_ * l_ * l_;
        let m = m_ * m_ * m_;
        let s = s_ * s_ * s_;
        let rl = 4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s;
        let gl = -1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s;
        let bl = -0.0041960863 * l - 0.7034186147 * m + 1.7076147010 * s;
        Self::new(gamma(rl), gamma(gl), gamma(bl), alpha.clamp(0.0, 1.0))
    }

    pub fn lerp_oklab(self, other: Self, t: f32) -> Self {
        let t = t.clamp(0.0, 1.0);
        let (l0, a0, b0) = self.to_oklab();
        let (l1, a1, b1) = other.to_oklab();
        Self::from_oklab(
            l0 + (l1 - l0) * t,
            a0 + (a1 - a0) * t,
            b0 + (b1 - b0) * t,
            self.a + (other.a - self.a) * t,
        )
    }

    /// Shapes lightness (`L` in OKLab 0..1) and scales chroma `(a, b)` cleanly without greyshift.
    pub fn oklab_shape(self, l_min: f32, l_max: f32, chroma_mult: f32, alpha: f32) -> Self {
        let (l, a, b) = self.to_oklab();
        let target_l = (l * 0.55 + (l_min + l_max) * 0.5 * 0.45).clamp(l_min, l_max);
        Self::from_oklab(target_l, a * chroma_mult, b * chroma_mult, alpha)
    }

    pub fn to_gdk(self) -> gtk4::gdk::RGBA {
        gtk4::gdk::RGBA::new(self.r, self.g, self.b, self.a)
    }

    pub fn to_hex(self) -> String {
        format!(
            "#{:02x}{:02x}{:02x}",
            (self.r.clamp(0.0, 1.0) * 255.0).round() as u8,
            (self.g.clamp(0.0, 1.0) * 255.0).round() as u8,
            (self.b.clamp(0.0, 1.0) * 255.0).round() as u8,
        )
    }

    pub fn max_delta(self, other: Self) -> f32 {
        (self.r - other.r)
            .abs()
            .max((self.g - other.g).abs())
            .max((self.b - other.b).abs())
            .max((self.a - other.a).abs())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SidebarPalette {
    pub top: RgbaColor,
    pub mid: RgbaColor,
    pub bottom: RgbaColor,
    pub glow_primary: RgbaColor,
    pub glow_secondary: RgbaColor,
    pub accent_hex_r: u8,
    pub accent_hex_g: u8,
    pub accent_hex_b: u8,
}

impl SidebarPalette {
    pub fn neutral_dark() -> Self {
        Self {
            top: RgbaColor::from_u8(22, 24, 29, 248),
            mid: RgbaColor::from_u8(33, 36, 44, 246),
            bottom: RgbaColor::from_u8(20, 22, 27, 250),
            glow_primary: RgbaColor::from_u8(78, 84, 98, 130),
            glow_secondary: RgbaColor::from_u8(60, 65, 76, 105),
            accent_hex_r: 152,
            accent_hex_g: 160,
            accent_hex_b: 178,
        }
    }

    /// Relative sRGB luminance of a single RGBA stop for WCAG contrast calculations.
    pub fn stop_luminance(c: RgbaColor) -> f32 {
        let lin = |v: f32| -> f32 {
            let v = v.clamp(0.0, 1.0);
            if v <= 0.03928 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * lin(c.r) + 0.7152 * lin(c.g) + 0.0722 * lin(c.b)
    }

    /// Per-stop dark veil opacity (~0.16..0.23 normally, raised dynamically on brighter stops)
    /// so white labels achieve WCAG contrast >= 4.5:1 across top, middle, and bottom bands.
    pub fn band_veil_alpha(c: RgbaColor) -> f32 {
        let l = Self::stop_luminance(c);
        if l <= 0.155 {
            (0.16 + l * 0.45).clamp(0.16, 0.23)
        } else {
            (1.0 - (0.155 / l)).clamp(0.23, 0.62)
        }
    }

    /// Computes a dynamic dark veil alpha (~0.16..0.23 normally, higher only on bright images)
    /// so white sidebar text maintains >= 4.5:1 WCAG contrast across all bands.
    pub fn adaptive_dark_overlay_alpha(&self) -> f32 {
        Self::band_veil_alpha(self.top)
            .max(Self::band_veil_alpha(self.mid))
            .max(Self::band_veil_alpha(self.bottom))
    }

    pub fn neutral_light() -> Self {
        Self {
            top: RgbaColor::from_u8(228, 230, 238, 245),
            mid: RgbaColor::from_u8(216, 222, 234, 245),
            bottom: RgbaColor::from_u8(208, 214, 228, 248),
            glow_primary: RgbaColor::from_u8(168, 184, 214, 110),
            glow_secondary: RgbaColor::from_u8(184, 174, 210, 90),
            accent_hex_r: 92,
            accent_hex_g: 118,
            accent_hex_b: 168,
        }
    }

    pub fn adapt_for_light_mode(self) -> Self {
        // Transform the dark rich palette hues into airy, luminous frosted daylight glass tints
        let lighten = |c: RgbaColor, mix: f32, alpha: f32| -> RgbaColor {
            RgbaColor::new(
                c.r * (1.0 - mix) + 0.94 * mix,
                c.g * (1.0 - mix) + 0.95 * mix,
                c.b * (1.0 - mix) + 0.97 * mix,
                alpha,
            )
        };
        Self {
            top: lighten(self.top, 0.80, 0.78),
            mid: lighten(self.mid, 0.74, 0.70),
            bottom: lighten(self.bottom, 0.72, 0.76),
            glow_primary: RgbaColor::new(
                (self.glow_primary.r * 0.35 + 0.62).clamp(0.0, 1.0),
                (self.glow_primary.g * 0.35 + 0.63).clamp(0.0, 1.0),
                (self.glow_primary.b * 0.35 + 0.66).clamp(0.0, 1.0),
                0.38,
            ),
            glow_secondary: RgbaColor::new(
                (self.glow_secondary.r * 0.35 + 0.62).clamp(0.0, 1.0),
                (self.glow_secondary.g * 0.35 + 0.63).clamp(0.0, 1.0),
                (self.glow_secondary.b * 0.35 + 0.66).clamp(0.0, 1.0),
                0.28,
            ),
            accent_hex_r: self.accent_hex_r,
            accent_hex_g: self.accent_hex_g,
            accent_hex_b: self.accent_hex_b,
        }
    }

    pub fn lerp(self, other: Self, t: f32) -> Self {
        let t = t.clamp(0.0, 1.0);
        Self {
            top: self.top.lerp_oklab(other.top, t),
            mid: self.mid.lerp_oklab(other.mid, t),
            bottom: self.bottom.lerp_oklab(other.bottom, t),
            glow_primary: self.glow_primary.lerp_oklab(other.glow_primary, t),
            glow_secondary: self.glow_secondary.lerp_oklab(other.glow_secondary, t),
            accent_hex_r: (self.accent_hex_r as f32 + (other.accent_hex_r as f32 - self.accent_hex_r as f32) * t).round() as u8,
            accent_hex_g: (self.accent_hex_g as f32 + (other.accent_hex_g as f32 - self.accent_hex_g as f32) * t).round() as u8,
            accent_hex_b: (self.accent_hex_b as f32 + (other.accent_hex_b as f32 - self.accent_hex_b as f32) * t).round() as u8,
        }
    }

    pub fn max_delta(self, other: Self) -> f32 {
        self.top
            .max_delta(other.top)
            .max(self.mid.max_delta(other.mid))
            .max(self.bottom.max_delta(other.bottom))
            .max(self.glow_primary.max_delta(other.glow_primary))
    }

    pub fn blend_weighted(items: &[(SidebarPalette, f32)]) -> Option<Self> {
        let total: f32 = items.iter().map(|(_, w)| *w).sum();
        if total <= f32::EPSILON {
            return None;
        }
        let mut acc_top = [0.0f32; 4];
        let mut acc_mid = [0.0f32; 4];
        let mut acc_bot = [0.0f32; 4];
        let mut acc_g1 = [0.0f32; 4];
        let mut acc_g2 = [0.0f32; 4];
        let mut acc_ac = [0.0f32; 3];

        for (p, w) in items {
            let wn = *w / total;
            acc_top[0] += p.top.r * wn;
            acc_top[1] += p.top.g * wn;
            acc_top[2] += p.top.b * wn;
            acc_top[3] += p.top.a * wn;

            acc_mid[0] += p.mid.r * wn;
            acc_mid[1] += p.mid.g * wn;
            acc_mid[2] += p.mid.b * wn;
            acc_mid[3] += p.mid.a * wn;

            acc_bot[0] += p.bottom.r * wn;
            acc_bot[1] += p.bottom.g * wn;
            acc_bot[2] += p.bottom.b * wn;
            acc_bot[3] += p.bottom.a * wn;

            acc_g1[0] += p.glow_primary.r * wn;
            acc_g1[1] += p.glow_primary.g * wn;
            acc_g1[2] += p.glow_primary.b * wn;
            acc_g1[3] += p.glow_primary.a * wn;

            acc_g2[0] += p.glow_secondary.r * wn;
            acc_g2[1] += p.glow_secondary.g * wn;
            acc_g2[2] += p.glow_secondary.b * wn;
            acc_g2[3] += p.glow_secondary.a * wn;

            acc_ac[0] += p.accent_hex_r as f32 * wn;
            acc_ac[1] += p.accent_hex_g as f32 * wn;
            acc_ac[2] += p.accent_hex_b as f32 * wn;
        }

        Some(Self {
            top: RgbaColor::new(acc_top[0], acc_top[1], acc_top[2], acc_top[3]),
            mid: RgbaColor::new(acc_mid[0], acc_mid[1], acc_mid[2], acc_mid[3]),
            bottom: RgbaColor::new(acc_bot[0], acc_bot[1], acc_bot[2], acc_bot[3]),
            glow_primary: RgbaColor::new(acc_g1[0], acc_g1[1], acc_g1[2], acc_g1[3]),
            glow_secondary: RgbaColor::new(acc_g2[0], acc_g2[1], acc_g2[2], acc_g2[3]),
            accent_hex_r: acc_ac[0].round().clamp(0.0, 255.0) as u8,
            accent_hex_g: acc_ac[1].round().clamp(0.0, 255.0) as u8,
            accent_hex_b: acc_ac[2].round().clamp(0.0, 255.0) as u8,
        })
    }
}

/// Extract a harmonious muted dark frosted-glass palette from an image file.
/// Designed to run exclusively on background worker threads.
pub fn extract_palette_from_file(path: &Path) -> Option<SidebarPalette> {
    let img = image::ImageReader::open(path)
        .ok()?
        .with_guessed_format()
        .ok()?
        .decode()
        .ok()?;
    let small = img
        .resize_exact(40, 40, image::imageops::FilterType::Triangle)
        .to_rgb8();

    // 24 hue buckets + 1 neutral bucket
    #[derive(Default, Clone, Copy)]
    struct Bucket {
        r_sum: f32,
        g_sum: f32,
        b_sum: f32,
        weight_sum: f32,
        count: u32,
    }

    let mut hue_buckets = [Bucket::default(); 24];
    let mut neutral = Bucket::default();

    for (y, row) in small.rows().enumerate() {
        // Weight center and lower-middle pixels slightly higher for vibrant visual mood
        let vertical_bias = if y > 8 && y < 34 { 1.15 } else { 0.85 };
        for px in row {
            let [r, g, b] = px.0;
            let rf = r as f32 / 255.0;
            let gf = g as f32 / 255.0;
            let bf = b as f32 / 255.0;
            let (h, s, l) = rgb_to_hsl(rf, gf, bf);

            // Ignore near-pure white/black clipping unless needed in neutral bucket
            if s < 0.10 || l < 0.06 || l > 0.94 {
                let w = 0.25 * vertical_bias;
                neutral.r_sum += rf * w;
                neutral.g_sum += gf * w;
                neutral.b_sum += bf * w;
                neutral.weight_sum += w;
                neutral.count += 1;
                continue;
            }

            let idx = ((h * 24.0) as usize).min(23);
            let chroma_weight = (0.35 + s * 1.9) * (1.0 - (l - 0.48).abs() * 0.7) * vertical_bias;
            hue_buckets[idx].r_sum += rf * chroma_weight;
            hue_buckets[idx].g_sum += gf * chroma_weight;
            hue_buckets[idx].b_sum += bf * chroma_weight;
            hue_buckets[idx].weight_sum += chroma_weight;
            hue_buckets[idx].count += 1;
        }
    }

    let mut ranked: Vec<(usize, f32, (f32, f32, f32))> = hue_buckets
        .iter()
        .enumerate()
        .filter(|(_, b)| b.weight_sum > 0.0 && b.count >= 4)
        .map(|(i, b)| {
            (
                i,
                b.weight_sum,
                (
                    b.r_sum / b.weight_sum,
                    b.g_sum / b.weight_sum,
                    b.b_sum / b.weight_sum,
                ),
            )
        })
        .collect();

    ranked.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));

    let primary = if let Some(top) = ranked.first() {
        top.2
    } else if neutral.weight_sum > 0.0 {
        (
            neutral.r_sum / neutral.weight_sum,
            neutral.g_sum / neutral.weight_sum,
            neutral.b_sum / neutral.weight_sum,
        )
    } else {
        return Some(SidebarPalette::neutral_dark());
    };

    // Find a secondary hue at least 2 buckets away for depth
    let primary_idx = ranked.first().map(|x| x.0).unwrap_or(0);
    let secondary = ranked
        .iter()
        .find(|(idx, _, _)| {
            let diff = (*idx as isize - primary_idx as isize).abs();
            diff >= 2 && diff <= 22
        })
        .map(|x| x.2)
        .unwrap_or_else(|| {
            // Subtle warm/cool shift from primary
            let (h, s, l) = rgb_to_hsl(primary.0, primary.1, primary.2);
            hsl_to_rgb((h + 0.07) % 1.0, (s * 0.85).clamp(0.15, 0.55), l)
        });

    Some(harmonize_dark_glass_palette(primary, secondary))
}

/// Generates a lightweight 28x44 pre-blurred RGBA8 color-field buffer from a wallpaper file
/// for frosted-glass refraction inside the sidebar without any per-frame blur cost.
pub fn extract_glass_backdrop_rgba(path: &Path) -> Option<(u32, u32, Vec<u8>)> {
    const W: usize = 28;
    const H: usize = 44;
    let img = image::ImageReader::open(path)
        .ok()?
        .with_guessed_format()
        .ok()?
        .decode()
        .ok()?;
    let small = img
        .resize_exact(W as u32, H as u32, image::imageops::FilterType::Triangle)
        .to_rgba8();
    let mut buf = small.into_raw();
    let mut tmp = vec![0u8; buf.len()];

    // Two fast separable 3x3 box-blur passes create silky optical glass diffusion
    for _ in 0..2 {
        // Horizontal pass
        for y in 0..H {
            for x in 0..W {
                let mut acc = [0u32; 3];
                for dx in [-1isize, 0, 1] {
                    let sx = (x as isize + dx).clamp(0, W as isize - 1) as usize;
                    let idx = (y * W + sx) * 4;
                    acc[0] += buf[idx] as u32;
                    acc[1] += buf[idx + 1] as u32;
                    acc[2] += buf[idx + 2] as u32;
                }
                let out = (y * W + x) * 4;
                tmp[out] = (acc[0] / 3) as u8;
                tmp[out + 1] = (acc[1] / 3) as u8;
                tmp[out + 2] = (acc[2] / 3) as u8;
                tmp[out + 3] = 255;
            }
        }
        // Vertical pass
        for y in 0..H {
            for x in 0..W {
                let mut acc = [0u32; 3];
                for dy in [-1isize, 0, 1] {
                    let sy = (y as isize + dy).clamp(0, H as isize - 1) as usize;
                    let idx = (sy * W + x) * 4;
                    acc[0] += tmp[idx] as u32;
                    acc[1] += tmp[idx + 1] as u32;
                    acc[2] += tmp[idx + 2] as u32;
                }
                let out = (y * W + x) * 4;
                buf[out] = (acc[0] / 3) as u8;
                buf[out + 1] = (acc[1] / 3) as u8;
                buf[out + 2] = (acc[2] / 3) as u8;
                buf[out + 3] = 255;
            }
        }
    }

    Some((W as u32, H as u32, buf))
}

fn harmonize_dark_glass_palette(primary: (f32, f32, f32), secondary: (f32, f32, f32)) -> SidebarPalette {
    let (h1, s1, l1) = rgb_to_hsl(primary.0, primary.1, primary.2);
    let (h2, s2, _l2) = rgb_to_hsl(secondary.0, secondary.1, secondary.2);

    // Restrained, translucent glass tints (avoiding flat solid or oversaturated neon panels)
    let top_rgb = hsl_to_rgb(
        h2,
        (s2 * 0.54).clamp(0.14, 0.40),
        (l1 * 0.30 + 0.08).clamp(0.11, 0.18),
    );
    let mid_rgb = hsl_to_rgb(
        h1,
        (s1 * 0.68).clamp(0.18, 0.50),
        (l1 * 0.36 + 0.11).clamp(0.15, 0.24),
    );
    let bot_rgb = hsl_to_rgb(
        h1,
        (s1 * 0.76).clamp(0.22, 0.56),
        (l1 * 0.40 + 0.14).clamp(0.18, 0.30),
    );
    let glow1 = hsl_to_rgb(h1, (s1 * 0.84).clamp(0.24, 0.64), 0.42);
    let glow2 = hsl_to_rgb(h2, (s2 * 0.74).clamp(0.18, 0.54), 0.34);
    let accent = hsl_to_rgb(h1, (s1 * 0.90).clamp(0.36, 0.76), 0.60);

    SidebarPalette {
        top: RgbaColor::new(top_rgb.0, top_rgb.1, top_rgb.2, 0.58),
        mid: RgbaColor::new(mid_rgb.0, mid_rgb.1, mid_rgb.2, 0.48),
        bottom: RgbaColor::new(bot_rgb.0, bot_rgb.1, bot_rgb.2, 0.60),
        glow_primary: RgbaColor::new(glow1.0, glow1.1, glow1.2, 0.46),
        glow_secondary: RgbaColor::new(glow2.0, glow2.1, glow2.2, 0.34),
        accent_hex_r: (accent.0 * 255.0).round() as u8,
        accent_hex_g: (accent.1 * 255.0).round() as u8,
        accent_hex_b: (accent.2 * 255.0).round() as u8,
    }
}

pub fn rgb_to_hsl(r: f32, g: f32, b: f32) -> (f32, f32, f32) {
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let l = (max + min) * 0.5;
    if (max - min).abs() < 1e-6 {
        return (0.0, 0.0, l);
    }
    let d = max - min;
    let s = if l > 0.5 {
        d / (2.0 - max - min)
    } else {
        d / (max + min)
    };
    let h = if (max - r).abs() < 1e-6 {
        ((g - b) / d + if g < b { 6.0 } else { 0.0 }) / 6.0
    } else if (max - g).abs() < 1e-6 {
        ((b - r) / d + 2.0) / 6.0
    } else {
        ((r - g) / d + 4.0) / 6.0
    };
    (h.fract(), s, l)
}

pub fn hsl_to_rgb(h: f32, s: f32, l: f32) -> (f32, f32, f32) {
    if s <= 1e-6 {
        return (l, l, l);
    }
    let q = if l < 0.5 {
        l * (1.0 + s)
    } else {
        l + s - l * s
    };
    let p = 2.0 * l - q;
    let hue2rgb = |mut t: f32| -> f32 {
        if t < 0.0 {
            t += 1.0;
        }
        if t > 1.0 {
            t -= 1.0;
        }
        if t < 1.0 / 6.0 {
            return p + (q - p) * 6.0 * t;
        }
        if t < 1.0 / 2.0 {
            return q;
        }
        if t < 2.0 / 3.0 {
            return p + (q - p) * (2.0 / 3.0 - t) * 6.0;
        }
        p
    };
    (
        hue2rgb(h + 1.0 / 3.0),
        hue2rgb(h),
        hue2rgb(h - 1.0 / 3.0),
    )
}

#[derive(Debug, Clone, Copy)]
pub struct VividExtractionStats {
    pub mean_chroma: f32,
    pub is_neutral: bool,
    pub cluster_count: usize,
}

/// Samples top/middle/bottom bands via OKLab population clustering and generates
/// glossy dark-glass sidebar stops without hallucinating color on B&W/neutral wallpapers.
pub fn extract_backdrop_gradient_and_rgba(
    path: &Path,
) -> Option<(SidebarPalette, u32, u32, Vec<u8>)> {
    let img = image::ImageReader::open(path)
        .ok()?
        .with_guessed_format()
        .ok()?
        .decode()
        .ok()?;
    let small = img
        .resize_exact(28, 44, image::imageops::FilterType::Triangle)
        .to_rgba8();
    let (w, h) = small.dimensions();
    extract_vivid_backdrop_from_pixels(w, h, small.as_raw(), false)
}

/// Computes a vivid `SidebarPalette` and `28x44` pre-blurred RGBA8 glass buffer from already-decoded
/// thumbnail pixel bytes (`is_bgra = true` for `gdk::Texture::download` BGRA8 premul, `false` for RGBA8),
/// avoiding any decode of the original full-resolution wallpaper image.
pub fn extract_vivid_backdrop_from_pixels(
    src_w: u32,
    src_h: u32,
    pixels: &[u8],
    is_bgra: bool,
) -> Option<(SidebarPalette, u32, u32, Vec<u8>)> {
    extract_vivid_backdrop_from_pixels_with_stats(src_w, src_h, pixels, is_bgra)
        .map(|(pal, w, h, raw, _)| (pal, w, h, raw))
}

pub fn extract_vivid_backdrop_from_pixels_with_stats(
    src_w: u32,
    src_h: u32,
    pixels: &[u8],
    is_bgra: bool,
) -> Option<(SidebarPalette, u32, u32, Vec<u8>, VividExtractionStats)> {
    const W: usize = 28;
    const H: usize = 44;
    let sw = src_w as usize;
    let sh = src_h as usize;
    if sw == 0 || sh == 0 || pixels.len() < sw * sh * 4 {
        return None;
    }

    let mut unblurred = vec![0u8; W * H * 4];
    for dy in 0..H {
        let y0 = (dy * sh) / H;
        let y1 = (((dy + 1) * sh) / H).max(y0 + 1).min(sh);
        for dx in 0..W {
            let x0 = (dx * sw) / W;
            let x1 = (((dx + 1) * sw) / W).max(x0 + 1).min(sw);
            let mut r_acc = 0u32;
            let mut g_acc = 0u32;
            let mut b_acc = 0u32;
            let mut cnt = 0u32;
            for sy in y0..y1 {
                for sx in x0..x1 {
                    let i = (sy * sw + sx) * 4;
                    let (r, g, b) = if is_bgra {
                        let a = pixels[i + 3];
                        if a > 0 && a < 255 {
                            let af = a as f32 / 255.0;
                            (
                                ((pixels[i + 2] as f32 / af).min(255.0)) as u8,
                                ((pixels[i + 1] as f32 / af).min(255.0)) as u8,
                                ((pixels[i] as f32 / af).min(255.0)) as u8,
                            )
                        } else {
                            (pixels[i + 2], pixels[i + 1], pixels[i])
                        }
                    } else {
                        (pixels[i], pixels[i + 1], pixels[i + 2])
                    };
                    r_acc += r as u32;
                    g_acc += g as u32;
                    b_acc += b as u32;
                    cnt += 1;
                }
            }
            let out = (dy * W + dx) * 4;
            if cnt > 0 {
                unblurred[out] = (r_acc / cnt) as u8;
                unblurred[out + 1] = (g_acc / cnt) as u8;
                unblurred[out + 2] = (b_acc / cnt) as u8;
            }
            unblurred[out + 3] = 255;
        }
    }

    let mut raw = unblurred.clone();
    let mut tmp = vec![0u8; raw.len()];
    for _ in 0..2 {
        for y in 0..H {
            for x in 0..W {
                let mut acc = [0u32; 4];
                for ox in [-1isize, 0, 1] {
                    let sx = (x as isize + ox).clamp(0, (W - 1) as isize) as usize;
                    let idx = (y * W + sx) * 4;
                    for c in 0..4 {
                        acc[c] += raw[idx + c] as u32;
                    }
                }
                let idx = (y * W + x) * 4;
                for c in 0..4 {
                    tmp[idx + c] = (acc[c] / 3) as u8;
                }
            }
        }
        for y in 0..H {
            for x in 0..W {
                let mut acc = [0u32; 4];
                for oy in [-1isize, 0, 1] {
                    let sy = (y as isize + oy).clamp(0, (H - 1) as isize) as usize;
                    let idx = (sy * W + x) * 4;
                    for c in 0..4 {
                        acc[c] += tmp[idx + c] as u32;
                    }
                }
                let idx = (y * W + x) * 4;
                for c in 0..4 {
                    raw[idx + c] = (acc[c] / 3) as u8;
                }
            }
        }
    }

    build_vivid_palette_from_blurred(W as u32, H as u32, &unblurred, raw)
}

/// Decodes ONLY an already-generated small disk thumbnail (never a full-res original wallpaper)
/// into a vivid `SidebarPalette` and `28x44` blurred glass backdrop buffer.
pub fn extract_vivid_backdrop_from_thumb_file(
    thumb_path: &Path,
) -> Option<(SidebarPalette, u32, u32, Vec<u8>)> {
    extract_vivid_backdrop_from_thumb_file_with_stats(thumb_path)
        .map(|(pal, w, h, raw, _)| (pal, w, h, raw))
}

pub fn extract_vivid_backdrop_from_thumb_file_with_stats(
    thumb_path: &Path,
) -> Option<(SidebarPalette, u32, u32, Vec<u8>, VividExtractionStats)> {
    let img = image::ImageReader::open(thumb_path)
        .ok()?
        .with_guessed_format()
        .ok()?
        .decode()
        .ok()?;
    let rgba = img.to_rgba8();
    let (w, h) = rgba.dimensions();
    extract_vivid_backdrop_from_pixels_with_stats(w, h, rgba.as_raw(), false)
}

#[derive(Clone, Copy)]
struct OklabCluster {
    l: f32,
    a: f32,
    b: f32,
    chroma: f32,
    count: usize,
}

fn build_vivid_palette_from_blurred(
    w: u32,
    h: u32,
    unblurred: &[u8],
    mut raw: Vec<u8>,
) -> Option<(SidebarPalette, u32, u32, Vec<u8>, VividExtractionStats)> {
    let wi = w as usize;
    let hi = h as usize;
    let n = wi * hi;
    if wi == 0 || hi == 0 || unblurred.len() < n * 4 || raw.len() < n * 4 {
        return None;
    }

    let mut oklab_px = Vec::with_capacity(n);
    for i in 0..n {
        let idx = i * 4;
        let c = RgbaColor::from_u8(unblurred[idx], unblurred[idx + 1], unblurred[idx + 2], 255);
        oklab_px.push(c.to_oklab());
    }

    // Deterministic furthest-point seeding for K = 8 OKLab clusters
    const K: usize = 8;
    let mut centroids: Vec<(f32, f32, f32)> = Vec::with_capacity(K);
    centroids.push(oklab_px[(hi / 2) * wi + (wi / 2)]);
    let mut min_d2 = vec![f32::INFINITY; n];
    for _ in 1..K {
        let last = *centroids.last().unwrap();
        let mut best_idx = 0usize;
        let mut best_dist = -1.0f32;
        for (i, &(l, a, b)) in oklab_px.iter().enumerate() {
            let dl = l - last.0;
            let da = a - last.1;
            let db = b - last.2;
            let d2 = dl * dl + da * da + db * db;
            if d2 < min_d2[i] {
                min_d2[i] = d2;
            }
            if min_d2[i] > best_dist {
                best_dist = min_d2[i];
                best_idx = i;
            }
        }
        if best_dist <= 1e-6 {
            break;
        }
        centroids.push(oklab_px[best_idx]);
    }

    let k_len = centroids.len().max(1);
    let mut counts = vec![0usize; k_len];
    for _iter in 0..10 {
        let mut sum_l = vec![0.0f32; k_len];
        let mut sum_a = vec![0.0f32; k_len];
        let mut sum_b = vec![0.0f32; k_len];
        counts.fill(0);

        for &(l, a, b) in &oklab_px {
            let mut best_k = 0usize;
            let mut best_d2 = f32::INFINITY;
            for (k, &(cl, ca, cb)) in centroids.iter().enumerate() {
                let dl = l - cl;
                let da = a - ca;
                let db = b - cb;
                let d2 = dl * dl + da * da + db * db;
                if d2 < best_d2 {
                    best_d2 = d2;
                    best_k = k;
                }
            }
            counts[best_k] += 1;
            sum_l[best_k] += l;
            sum_a[best_k] += a;
            sum_b[best_k] += b;
        }

        for k in 0..k_len {
            if counts[k] > 0 {
                let inv = 1.0 / counts[k] as f32;
                centroids[k] = (sum_l[k] * inv, sum_a[k] * inv, sum_b[k] * inv);
            }
        }
    }

    // Build valid clusters (>= 3% population so tiny patches/logos cannot hijack sidebar glass)
    let min_pop = (n as f32 * 0.03).max(1.0);
    let mut clusters: Vec<OklabCluster> = (0..k_len)
        .filter(|&k| counts[k] as f32 >= min_pop)
        .map(|k| {
            let (l, a, b) = centroids[k];
            OklabCluster {
                l,
                a,
                b,
                chroma: (a * a + b * b).sqrt(),
                count: counts[k],
            }
        })
        .collect();

    if clusters.is_empty() {
        if let Some((best_k, &cnt)) = counts.iter().enumerate().max_by_key(|(_, &c)| c) {
            let (l, a, b) = centroids[best_k];
            clusters.push(OklabCluster {
                l,
                a,
                b,
                chroma: (a * a + b * b).sqrt(),
                count: cnt.max(1),
            });
        }
    }

    let valid_total: usize = clusters.iter().map(|c| c.count).sum::<usize>().max(1);
    let mean_chroma: f32 = clusters
        .iter()
        .map(|c| (c.count as f32 / valid_total as f32) * c.chroma.min(0.24))
        .sum();
    let is_neutral = mean_chroma < 0.04;

    let band_mean_l = |y0: usize, y1: usize| -> f32 {
        let mut sum = 0.0f32;
        let mut cnt = 0usize;
        for y in y0..y1.min(hi) {
            for x in 0..wi {
                sum += oklab_px[y * wi + x].0;
                cnt += 1;
            }
        }
        if cnt == 0 { 0.35 } else { sum / cnt as f32 }
    };

    let b1 = hi / 3;
    let b2 = (2 * hi) / 3;
    let l_top_avg = band_mean_l(0, b1.max(1));
    let l_mid_avg = band_mean_l(b1, b2.max(b1 + 1));
    let l_bot_avg = band_mean_l(b2, hi);

    // Cool graphite/silver reference direction (~260 deg in OKLab: crisp slate-silver, never purple)
    let slate_rad = 260.0_f32.to_radians();
    let slate_a = slate_rad.cos();
    let slate_b = slate_rad.sin();

    let (palette, px_boost, px_is_neutral) = if is_neutral {
        let top = RgbaColor::from_oklab(
            (0.22 + l_top_avg * 0.07).clamp(0.21, 0.30),
            slate_a * 0.016,
            slate_b * 0.016,
            0.96,
        );
        let mid = RgbaColor::from_oklab(
            (0.29 + l_mid_avg * 0.10).clamp(0.28, 0.38),
            slate_a * 0.022,
            slate_b * 0.022,
            0.96,
        );
        let bottom = RgbaColor::from_oklab(
            (0.20 + l_bot_avg * 0.07).clamp(0.19, 0.28),
            slate_a * 0.015,
            slate_b * 0.015,
            0.96,
        );
        let glow1 = RgbaColor::from_oklab(
            (0.39 + l_mid_avg * 0.08).clamp(0.38, 0.48),
            slate_a * 0.026,
            slate_b * 0.026,
            0.52,
        );
        let glow2 = RgbaColor::from_oklab(
            (0.31 + l_bot_avg * 0.06).clamp(0.30, 0.40),
            slate_a * 0.020,
            slate_b * 0.020,
            0.42,
        );
        let pal = SidebarPalette {
            top,
            mid,
            bottom,
            glow_primary: glow1,
            glow_secondary: glow2,
            accent_hex_r: (glow1.r * 255.0).round() as u8,
            accent_hex_g: (glow1.g * 255.0).round() as u8,
            accent_hex_b: (glow1.b * 255.0).round() as u8,
        };
        (pal, 0.0f32, true)
    } else {
        // Smooth chroma boost ramping from 1.0x at mean_chroma = 0.04 up to ~1.48x at >= 0.14
        let t = ((mean_chroma - 0.04) / 0.10).clamp(0.0, 1.0);
        let smooth_t = t * t * (3.0 - 2.0 * t);
        let boost = 1.0 + 0.48 * smooth_t;

        // Pick representative valid cluster in each vertical band weighted by pixel population + capped chroma
        let pick_band_cluster = |y0: usize, y1: usize| -> OklabCluster {
            let mut band_counts = vec![0usize; clusters.len()];
            for y in y0..y1.min(hi) {
                for x in 0..wi {
                    let (l, a, b) = oklab_px[y * wi + x];
                    let mut best_c = 0usize;
                    let mut best_d2 = f32::INFINITY;
                    for (ci, cl) in clusters.iter().enumerate() {
                        let dl = l - cl.l;
                        let da = a - cl.a;
                        let db = b - cl.b;
                        let d2 = dl * dl + da * da + db * db;
                        if d2 < best_d2 {
                            best_d2 = d2;
                            best_c = ci;
                        }
                    }
                    band_counts[best_c] += 1;
                }
            }
            let best_ci = clusters
                .iter()
                .enumerate()
                .max_by(|(ia, ca), (ib, cb)| {
                    let sa = band_counts[*ia] as f32 * (1.0 + (ca.chroma.min(0.18) / 0.18) * 0.40);
                    let sb = band_counts[*ib] as f32 * (1.0 + (cb.chroma.min(0.18) / 0.18) * 0.40);
                    sa.partial_cmp(&sb).unwrap_or(std::cmp::Ordering::Equal)
                })
                .map(|(i, _)| i)
                .unwrap_or(0);
            clusters[best_ci]
        };

        let c_top = pick_band_cluster(0, b1.max(1));
        let c_mid = pick_band_cluster(b1, b2.max(b1 + 1));
        let c_bot = pick_band_cluster(b2, hi);

        let shape_oklab = |c: OklabCluster, l_min: f32, l_max: f32, c_scale: f32, alpha: f32| -> RgbaColor {
            let target_l = (c.l * 0.42 + (l_min + l_max) * 0.5 * 0.58).clamp(l_min, l_max);
            if c.chroma <= 1e-5 {
                return RgbaColor::from_oklab(target_l, slate_a * 0.018, slate_b * 0.018, alpha);
            }
            let target_c = (c.chroma * boost * c_scale).clamp(0.022, 0.21);
            let factor = target_c / c.chroma;
            RgbaColor::from_oklab(target_l, c.a * factor, c.b * factor, alpha)
        };

        let top = shape_oklab(c_top, 0.25, 0.35, 0.92, 0.96);
        let mid = shape_oklab(c_mid, 0.34, 0.46, 1.06, 0.96);
        let bottom = shape_oklab(c_bot, 0.23, 0.33, 0.95, 0.96);
        let glow1 = shape_oklab(c_mid, 0.42, 0.54, 1.15, 0.52);
        let glow2 = shape_oklab(c_bot, 0.33, 0.44, 1.08, 0.42);

        let pal = SidebarPalette {
            top,
            mid,
            bottom,
            glow_primary: glow1,
            glow_secondary: glow2,
            accent_hex_r: (glow1.r * 255.0).round() as u8,
            accent_hex_g: (glow1.g * 255.0).round() as u8,
            accent_hex_b: (glow1.b * 255.0).round() as u8,
        };
        (pal, 1.0 + 0.36 * smooth_t, false)
    };

    // Keep the blurred 28x44 refraction texture consistent with neutral vs colored classification
    for px in raw.chunks_exact_mut(4) {
        let (l, a, b) = RgbaColor::from_u8(px[0], px[1], px[2], 255).to_oklab();
        let out_c = if px_is_neutral {
            RgbaColor::from_oklab(
                l.clamp(0.20, 0.48),
                a * 0.12 + slate_a * 0.018,
                b * 0.12 + slate_b * 0.018,
                1.0,
            )
        } else {
            let c = (a * a + b * b).sqrt();
            let scale = if c > 1e-5 {
                ((c * px_boost).min(0.22)) / c
            } else {
                1.0
            };
            RgbaColor::from_oklab(l.clamp(0.20, 0.56), a * scale, b * scale, 1.0)
        };
        px[0] = (out_c.r * 255.0).round() as u8;
        px[1] = (out_c.g * 255.0).round() as u8;
        px[2] = (out_c.b * 255.0).round() as u8;
        px[3] = 255;
    }

    let stats = VividExtractionStats {
        mean_chroma,
        is_neutral,
        cluster_count: clusters.len(),
    };

    Some((palette, w, h, raw, stats))
}

/// Boosts saturation/contrast of an existing `SidebarPalette` in OKLab without turning neutral grey purple.
pub fn boost_palette_vivid(pal: SidebarPalette) -> SidebarPalette {
    let mean_c = [pal.top, pal.mid, pal.bottom]
        .iter()
        .map(|c| {
            let (_, a, b) = c.to_oklab();
            (a * a + b * b).sqrt()
        })
        .sum::<f32>()
        / 3.0;
    if mean_c < 0.04 {
        return SidebarPalette::neutral_dark();
    }

    let t = ((mean_c - 0.04) / 0.10).clamp(0.0, 1.0);
    let boost = 1.0 + 0.42 * (t * t * (3.0 - 2.0 * t));
    let shape = |c: RgbaColor, l_min: f32, l_max: f32| -> RgbaColor {
        let (l, a, b) = c.to_oklab();
        let ch = (a * a + b * b).sqrt();
        let scale = if ch > 1e-5 { ((ch * boost).min(0.21)) / ch } else { 1.0 };
        RgbaColor::from_oklab(l.clamp(l_min, l_max), a * scale, b * scale, 0.96)
    };
    SidebarPalette {
        top: shape(pal.top, 0.25, 0.35),
        mid: shape(pal.mid, 0.34, 0.46),
        bottom: shape(pal.bottom, 0.23, 0.33),
        glow_primary: RgbaColor::new(pal.glow_primary.r, pal.glow_primary.g, pal.glow_primary.b, 0.50),
        glow_secondary: RgbaColor::new(pal.glow_secondary.r, pal.glow_secondary.g, pal.glow_secondary.b, 0.40),
        accent_hex_r: pal.accent_hex_r,
        accent_hex_g: pal.accent_hex_g,
        accent_hex_b: pal.accent_hex_b,
    }
}

/// Combines top/middle/bottom leftmost-column wallpaper palettes into a single smooth
/// 3-stop sidebar gradient matching the three vertical regions beside the sidebar.
pub fn compose_three_stop_palette(
    top: SidebarPalette,
    mid: SidebarPalette,
    bot: SidebarPalette,
) -> SidebarPalette {
    SidebarPalette {
        top: top.mid.lerp(top.top, 0.55),
        mid: mid.mid,
        bottom: bot.mid.lerp(bot.bottom, 0.60),
        glow_primary: mid.glow_primary,
        glow_secondary: top.glow_secondary.lerp(bot.glow_secondary, 0.5),
        accent_hex_r: mid.accent_hex_r,
        accent_hex_g: mid.accent_hex_g,
        accent_hex_b: mid.accent_hex_b,
    }
}

/// Vertically blends up to three `28x44` blurred RGBA8 buffers into one smooth composite glass texture.
pub fn compose_three_stop_backdrop_rgba(
    top_buf: Option<&[u8]>,
    mid_buf: Option<&[u8]>,
    bot_buf: Option<&[u8]>,
) -> Option<(u32, u32, Vec<u8>)> {
    const W: usize = 28;
    const H: usize = 44;
    const EXPECTED: usize = W * H * 4;
    let t = top_buf.filter(|b| b.len() >= EXPECTED);
    let m = mid_buf.filter(|b| b.len() >= EXPECTED).or(t);
    let b = bot_buf.filter(|b| b.len() >= EXPECTED).or(m);
    let (Some(tb), Some(mb), Some(bb)) = (t.or(m).or(b), m.or(t).or(b), b.or(m).or(t)) else {
        return None;
    };

    let mut out = vec![0u8; EXPECTED];
    for y in 0..H {
        let ny = y as f32 / (H - 1).max(1) as f32;
        for x in 0..W {
            let idx = (y * W + x) * 4;
            let (src_a, src_b, frac) = if ny < 0.5 {
                (tb, mb, (ny * 2.0).clamp(0.0, 1.0))
            } else {
                (mb, bb, ((ny - 0.5) * 2.0).clamp(0.0, 1.0))
            };
            // Smoothstep cross-blend across vertical thirds
            let s = frac * frac * (3.0 - 2.0 * frac);
            for c in 0..3 {
                let va = src_a[idx + c] as f32;
                let vb = src_b[idx + c] as f32;
                out[idx + c] = (va + (vb - va) * s).round().clamp(0.0, 255.0) as u8;
            }
            out[idx + 3] = 255;
        }
    }
    Some((W as u32, H as u32, out))
}

/// Generates `steps + 1` evenly spaced stops between piecewise `(offset, color)` anchors in OKLab
/// so multi-color gradients cross-blend vividly without muddy grey midpoints.
pub fn oklab_multi_stops(anchors: &[(f32, RgbaColor)], steps: usize) -> Vec<(f32, RgbaColor)> {
    if anchors.is_empty() {
        return Vec::new();
    }
    if anchors.len() == 1 || steps == 0 {
        return anchors.to_vec();
    }
    let mut out = Vec::with_capacity(steps + 1);
    for i in 0..=steps {
        let t = i as f32 / steps as f32;
        let mut color = anchors.last().unwrap().1;
        for w in anchors.windows(2) {
            let (t0, c0) = w[0];
            let (t1, c1) = w[1];
            if t <= t1 || (t1 - t0).abs() < 1e-5 {
                let local = if (t1 - t0).abs() < 1e-5 {
                    0.0
                } else {
                    ((t - t0) / (t1 - t0)).clamp(0.0, 1.0)
                };
                color = c0.lerp_oklab(c1, local);
                break;
            }
        }
        out.push((t, color));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_neutral_white_image_with_small_purple_patch_stays_neutral_not_purple() {
        let w = 64u32;
        let h = 64u32;
        let mut rgba = vec![0u8; (w * h * 4) as usize];
        for y in 0..h {
            for x in 0..w {
                let idx = ((y * w + x) * 4) as usize;
                // ~2% bright purple square (9x9 = 81 / 4096 = 1.98%) inside mostly white canvas
                if x < 9 && y < 9 {
                    rgba[idx] = 165;
                    rgba[idx + 1] = 40;
                    rgba[idx + 2] = 230;
                } else {
                    rgba[idx] = 248;
                    rgba[idx + 1] = 248;
                    rgba[idx + 2] = 248;
                }
                rgba[idx + 3] = 255;
            }
        }

        let (pal, bw, bh, _raw, stats) =
            extract_vivid_backdrop_from_pixels_with_stats(w, h, &rgba, false)
                .expect("extraction succeeds");
        assert_eq!((bw, bh), (28, 44));
        assert!(stats.is_neutral, "expected neutral image, mean_chroma={}", stats.mean_chroma);
        assert!(stats.mean_chroma < 0.04);

        for stop in [pal.top, pal.mid, pal.bottom] {
            let (_l, a, b) = stop.to_oklab();
            let chroma = (a * a + b * b).sqrt();
            assert!(
                chroma < 0.04,
                "expected near-neutral cool graphite stop (C < 0.04), got chroma={chroma} ({})",
                stop.to_hex()
            );
        }
    }
}
