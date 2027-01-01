use anyhow::{anyhow, Result};
use std::f32::consts::PI;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Rgb {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OkLab {
    pub l: f32,
    pub a: f32,
    pub b: f32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OkLch {
    pub l: f32,
    pub c: f32,
    /// Hue in degrees [0, 360)
    pub h: f32,
}

impl Rgb {
    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }

    pub fn from_hex(s: &str) -> Result<Self> {
        let trimmed = s.trim().trim_start_matches('#');
        if trimmed.len() != 6 && trimmed.len() != 8 {
            return Err(anyhow!("Invalid hex color: {s}"));
        }
        let r = u8::from_str_radix(&trimmed[0..2], 16)?;
        let g = u8::from_str_radix(&trimmed[2..4], 16)?;
        let b = u8::from_str_radix(&trimmed[4..6], 16)?;
        Ok(Self { r, g, b })
    }

    pub fn to_hex(self) -> String {
        format!("#{:02x}{:02x}{:02x}", self.r, self.g, self.b)
    }

    pub fn to_rgba_css(self, alpha: f32) -> String {
        format!("rgba({}, {}, {}, {:.2})", self.r, self.g, self.b, alpha.clamp(0.0, 1.0))
    }

    pub fn to_oklab(self) -> OkLab {
        let r = srgb_to_linear(self.r as f32 / 255.0);
        let g = srgb_to_linear(self.g as f32 / 255.0);
        let b = srgb_to_linear(self.b as f32 / 255.0);

        let l = 0.4122214708 * r + 0.5363325363 * g + 0.0514459929 * b;
        let m = 0.2119034982 * r + 0.6806995451 * g + 0.1073969566 * b;
        let s = 0.0883024619 * r + 0.2817188376 * g + 0.6299787005 * b;

        let l_ = l.cbrt();
        let m_ = m.cbrt();
        let s_ = s.cbrt();

        OkLab {
            l: 0.2104542553 * l_ + 0.7936177850 * m_ - 0.0040720468 * s_,
            a: 1.9779984951 * l_ - 2.4285922050 * m_ + 0.4505937099 * s_,
            b: 0.0259040371 * l_ + 0.7827717662 * m_ - 0.8086757660 * s_,
        }
    }

    pub fn to_oklch(self) -> OkLch {
        self.to_oklab().to_oklch()
    }

    /// Raw OKLab -> sRGB conversion (fast; suitable for convex in-gamut interpolations like `mix`).
    pub fn from_oklab(lab: OkLab) -> Self {
        let (r, g, b) = oklab_to_linear_srgb(lab);
        Self {
            r: (linear_to_srgb(r.clamp(0.0, 1.0)) * 255.0).round() as u8,
            g: (linear_to_srgb(g.clamp(0.0, 1.0)) * 255.0).round() as u8,
            b: (linear_to_srgb(b.clamp(0.0, 1.0)) * 255.0).round() as u8,
        }
    }

    /// Hue- and lightness-preserving OKLCH -> sRGB conversion with binary-search chroma gamut mapping.
    /// Guarantees zero hue distortion when requested chroma exceeds sRGB gamut boundaries.
    pub fn from_oklch(lch: OkLch) -> Self {
        let l = lch.l.clamp(0.0, 1.0);
        if l <= 1e-5 {
            return Self::new(0, 0, 0);
        }
        if l >= 1.0 - 1e-5 {
            return Self::new(255, 255, 255);
        }
        let c = lch.c.max(0.0);
        let h = lch.h.rem_euclid(360.0);
        if c <= 1e-6 {
            let y = l * l * l;
            let v = (linear_to_srgb(y.clamp(0.0, 1.0)) * 255.0).round() as u8;
            return Self::new(v, v, v);
        }

        let rad = h * (PI / 180.0);
        let cos_h = rad.cos();
        let sin_h = rad.sin();

        let (r0, g0, b0) = oklab_to_linear_srgb(OkLab {
            l,
            a: c * cos_h,
            b: c * sin_h,
        });
        if in_srgb_gamut(r0, g0, b0) {
            return Self {
                r: (linear_to_srgb(r0.clamp(0.0, 1.0)) * 255.0).round() as u8,
                g: (linear_to_srgb(g0.clamp(0.0, 1.0)) * 255.0).round() as u8,
                b: (linear_to_srgb(b0.clamp(0.0, 1.0)) * 255.0).round() as u8,
            };
        }

        // Binary-search maximum in-gamut chroma at fixed (l, h)
        let mut lo = 0.0f32;
        let mut hi = c;
        for _ in 0..16 {
            let mid = 0.5 * (lo + hi);
            let (r, g, b) = oklab_to_linear_srgb(OkLab {
                l,
                a: mid * cos_h,
                b: mid * sin_h,
            });
            if in_srgb_gamut(r, g, b) {
                lo = mid;
            } else {
                hi = mid;
            }
        }

        let (r, g, b) = oklab_to_linear_srgb(OkLab {
            l,
            a: lo * cos_h,
            b: lo * sin_h,
        });
        Self {
            r: (linear_to_srgb(r.clamp(0.0, 1.0)) * 255.0).round() as u8,
            g: (linear_to_srgb(g.clamp(0.0, 1.0)) * 255.0).round() as u8,
            b: (linear_to_srgb(b.clamp(0.0, 1.0)) * 255.0).round() as u8,
        }
    }

    /// Generates a gamut-mapped sRGB color at the given OKLCH `(hue, chroma)` and exact
    /// Material Design 3 / CIE L* `tone` in `[0.0, 100.0]`, hitting the target WCAG relative
    /// luminance without hue shifting.
    pub fn from_oklch_tone(hue: f32, chroma: f32, tone: f32) -> Self {
        let t = tone.clamp(0.0, 100.0);
        if t <= 0.1 {
            return Self::new(0, 0, 0);
        }
        if t >= 99.9 {
            return Self::new(255, 255, 255);
        }

        let target_y = cie_tone_to_luminance(t);
        if chroma <= 1e-6 {
            let v = (linear_to_srgb(target_y.clamp(0.0, 1.0)) * 255.0).round() as u8;
            return Self::new(v, v, v);
        }

        // Binary-search OKLab L so the resulting gamut-mapped sRGB hits target_y accurately.
        let mut lo = 0.0f32;
        let mut hi = 1.0f32;
        let mut best = Self::from_oklch(OkLch {
            l: target_y.cbrt(),
            c: chroma,
            h: hue,
        });
        let mut best_err = (best.relative_luminance() - target_y).abs();

        for _ in 0..16 {
            let mid = 0.5 * (lo + hi);
            let cand = Self::from_oklch(OkLch {
                l: mid,
                c: chroma,
                h: hue,
            });
            let y = cand.relative_luminance();
            let err = (y - target_y).abs();
            if err < best_err {
                best_err = err;
                best = cand;
            }
            if y < target_y {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        best
    }

    /// Converts sRGB to standard HSL `(h in [0, 360), s in [0, 1], l in [0, 1])`.
    pub fn to_hsl(self) -> (f32, f32, f32) {
        let r = self.r as f32 / 255.0;
        let g = self.g as f32 / 255.0;
        let b = self.b as f32 / 255.0;
        let max = r.max(g).max(b);
        let min = r.min(g).min(b);
        let l = 0.5 * (max + min);
        let d = max - min;
        if d <= 1e-6 {
            return (0.0, 0.0, l);
        }
        let s = if l > 0.5 {
            d / (2.0 - max - min)
        } else {
            d / (max + min)
        };
        let mut h = if (max - r).abs() <= 1e-6 {
            (g - b) / d + if g < b { 6.0 } else { 0.0 }
        } else if (max - g).abs() <= 1e-6 {
            (b - r) / d + 2.0
        } else {
            (r - g) / d + 4.0
        };
        h = (h * 60.0).rem_euclid(360.0);
        (h, s.clamp(0.0, 1.0), l.clamp(0.0, 1.0))
    }

    /// Converts standard HSL `(h in degrees, s in [0, 1], l in [0, 1])` to sRGB.
    pub fn from_hsl(h: f32, s: f32, l: f32) -> Self {
        let h = h.rem_euclid(360.0) / 360.0;
        let s = s.clamp(0.0, 1.0);
        let l = l.clamp(0.0, 1.0);
        if s <= 1e-6 {
            let v = (l * 255.0).round() as u8;
            return Self::new(v, v, v);
        }
        let q = if l < 0.5 {
            l * (1.0 + s)
        } else {
            l + s - l * s
        };
        let p = 2.0 * l - q;
        let hue_to_rgb = |t_in: f32| -> f32 {
            let mut t = t_in;
            if t < 0.0 {
                t += 1.0;
            }
            if t > 1.0 {
                t -= 1.0;
            }
            if t < 1.0 / 6.0 {
                return p + (q - p) * 6.0 * t;
            }
            if t < 0.5 {
                return q;
            }
            if t < 2.0 / 3.0 {
                return p + (q - p) * (2.0 / 3.0 - t) * 6.0;
            }
            p
        };
        Self {
            r: (hue_to_rgb(h + 1.0 / 3.0) * 255.0).round().clamp(0.0, 255.0) as u8,
            g: (hue_to_rgb(h) * 255.0).round().clamp(0.0, 255.0) as u8,
            b: (hue_to_rgb(h - 1.0 / 3.0) * 255.0).round().clamp(0.0, 255.0) as u8,
        }
    }

    pub fn shift_hue_hsl(self, degrees: f32) -> Self {
        let (h, s, l) = self.to_hsl();
        Self::from_hsl((h + degrees).rem_euclid(360.0), s, l)
    }

    /// Mix two colors perceptually in OKLab space (`t = 0.0` -> `self`, `t = 1.0` -> `other`).
    pub fn mix(self, other: Self, t: f32) -> Self {
        let t = t.clamp(0.0, 1.0);
        let a = self.to_oklab();
        let b = other.to_oklab();
        Self::from_oklab(OkLab {
            l: a.l + (b.l - a.l) * t,
            a: a.a + (b.a - a.a) * t,
            b: a.b + (b.b - a.b) * t,
        })
    }

    /// WCAG 2.1 relative luminance in [0.0, 1.0].
    pub fn relative_luminance(self) -> f32 {
        let r = srgb_to_linear(self.r as f32 / 255.0);
        let g = srgb_to_linear(self.g as f32 / 255.0);
        let b = srgb_to_linear(self.b as f32 / 255.0);
        0.2126 * r + 0.7152 * g + 0.0722 * b
    }

    pub fn contrast_ratio(self, other: Self) -> f32 {
        let l1 = self.relative_luminance();
        let l2 = other.relative_luminance();
        let (hi, lo) = if l1 >= l2 { (l1, l2) } else { (l2, l1) };
        (hi + 0.05) / (lo + 0.05)
    }

    pub fn best_on_color(self) -> Self {
        let dark = Rgb::new(18, 18, 24);
        let light = Rgb::new(248, 248, 252);
        if self.contrast_ratio(dark) >= self.contrast_ratio(light) {
            dark
        } else {
            light
        }
    }
}

impl OkLab {
    pub fn distance(self, other: Self) -> f32 {
        let dl = self.l - other.l;
        let da = self.a - other.a;
        let db = self.b - other.b;
        (dl * dl + da * da + db * db).sqrt()
    }

    pub fn chroma_distance(self, other: Self) -> f32 {
        let da = self.a - other.a;
        let db = self.b - other.b;
        (da * da + db * db).sqrt()
    }

    pub fn to_oklch(self) -> OkLch {
        let c = (self.a * self.a + self.b * self.b).sqrt();
        let mut h = self.b.atan2(self.a) * (180.0 / PI);
        if h < 0.0 {
            h += 360.0;
        }
        OkLch { l: self.l, c, h }
    }
}

impl OkLch {
    #[allow(dead_code)]
    pub fn to_oklab(self) -> OkLab {
        let rad = self.h * (PI / 180.0);
        OkLab {
            l: self.l,
            a: self.c * rad.cos(),
            b: self.c * rad.sin(),
        }
    }
}

/// Shortest angular difference in degrees [0, 180].
pub fn hue_distance_deg(h1: f32, h2: f32) -> f32 {
    let diff = (h1 - h2).abs() % 360.0;
    if diff > 180.0 {
        360.0 - diff
    } else {
        diff
    }
}

fn oklab_to_linear_srgb(lab: OkLab) -> (f32, f32, f32) {
    let l_ = lab.l + 0.3963377774 * lab.a + 0.2158037573 * lab.b;
    let m_ = lab.l - 0.1055613458 * lab.a - 0.0638541728 * lab.b;
    let s_ = lab.l - 0.0894841775 * lab.a - 1.2914855480 * lab.b;

    let l = l_ * l_ * l_;
    let m = m_ * m_ * m_;
    let s = s_ * s_ * s_;

    let r = 4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s;
    let g = -1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s;
    let b = -0.0041960863 * l - 0.7034186147 * m + 1.7076147010 * s;
    (r, g, b)
}

fn in_srgb_gamut(r: f32, g: f32, b: f32) -> bool {
    const EPS: f32 = 1e-4;
    r >= -EPS && r <= 1.0 + EPS && g >= -EPS && g <= 1.0 + EPS && b >= -EPS && b <= 1.0 + EPS
}

/// Converts CIE L* / Material Design 3 Tone (`0..=100`) to exact WCAG relative luminance `Y` (`0..=1`).
pub fn cie_tone_to_luminance(tone: f32) -> f32 {
    let t = tone.clamp(0.0, 100.0);
    if t <= 8.0 {
        t / 903.296296
    } else {
        let f = (t + 16.0) / 116.0;
        f * f * f
    }
}

fn srgb_to_linear(c: f32) -> f32 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

fn linear_to_srgb(c: f32) -> f32 {
    if c <= 0.0031308 {
        12.92 * c
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_roundtrip_and_oklab() {
        let c = Rgb::from_hex("#7aa2f7").unwrap();
        assert_eq!(c.to_hex(), "#7aa2f7");
        let rt = Rgb::from_oklab(c.to_oklab());
        assert!((c.r as i16 - rt.r as i16).abs() <= 1);
        assert!((c.g as i16 - rt.g as i16).abs() <= 1);
        assert!((c.b as i16 - rt.b as i16).abs() <= 1);
    }

    #[test]
    fn oklch_gamut_mapping_preserves_hue() {
        // High out-of-gamut chroma at light blue (250 deg) must stay blue, not shift to cyan
        let c = Rgb::from_oklch(OkLch {
            l: 0.79,
            c: 0.25,
            h: 250.0,
        });
        let back = c.to_oklch();
        assert!(
            hue_distance_deg(back.h, 250.0) < 2.5,
            "Hue drifted from 250 deg to {:.1} deg ({})",
            back.h,
            c.to_hex()
        );
        assert!((back.l - 0.79).abs() < 0.02);
    }

    #[test]
    fn oklch_tone_hits_m3_contrast_targets() {
        let surf = Rgb::from_oklch_tone(255.0, 0.015, 6.0);
        let prim = Rgb::from_oklch_tone(255.0, 0.095, 80.0);
        let on_prim = Rgb::from_oklch_tone(255.0, 0.095, 20.0);
        assert!(prim.contrast_ratio(surf) >= 8.0);
        assert!(prim.contrast_ratio(on_prim) >= 7.0);
    }

    #[test]
    fn hsl_roundtrip() {
        let c = Rgb::from_hex("#3584e4").unwrap();
        let (h, s, l) = c.to_hsl();
        let rt = Rgb::from_hsl(h, s, l);
        assert!((c.r as i16 - rt.r as i16).abs() <= 1);
        assert!((c.g as i16 - rt.g as i16).abs() <= 1);
        assert!((c.b as i16 - rt.b as i16).abs() <= 1);
    }

    #[test]
    fn hue_distance_wraps_cleanly() {
        assert!((hue_distance_deg(350.0, 10.0) - 20.0).abs() < 1e-4);
        assert!((hue_distance_deg(0.0, 180.0) - 180.0).abs() < 1e-4);
    }
}
