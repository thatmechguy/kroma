use crate::color::{hue_distance_deg, OkLab, OkLch, Rgb};
use anyhow::{anyhow, Context, Result};
use image::GenericImageView;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Debug, Clone)]
pub struct ExtractedColor {
    pub rgb: Rgb,
    pub weight: f32,
}

#[derive(Debug, Clone)]
pub struct WallpaperCluster {
    pub centroid: Rgb,
    /// Actual sampled wallpaper pixel closest to the cluster centroid.
    pub representative: Rgb,
    pub weight: f32,
}

#[derive(Debug, Clone)]
pub struct WallpaperAnalysis {
    pub path: PathBuf,
    pub dominant_colors: Vec<ExtractedColor>,
    /// Detailed OKLab clusters (up to 20) used by scheme-specific dynamic generators.
    pub clusters: Vec<WallpaperCluster>,
    pub primary_accent: Rgb,
    pub secondary_accent: Rgb,
    pub surface_tone: Rgb,
    pub is_dark: bool,
}

/// Runs `gsettings get <schema> <key>` safely (returns Err on non-GNOME systems without gsettings).
pub fn gsettings_get(schema: &str, key: &str) -> Result<String> {
    let out = Command::new("gsettings")
        .args(["get", schema, key])
        .output()
        .context("Failed to execute gsettings")?;
    if !out.status.success() {
        return Err(anyhow!(
            "gsettings get {schema} {key} failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

pub fn parse_file_uri(raw: &str) -> Option<PathBuf> {
    let s = raw.trim().trim_matches('\'').trim_matches('"');
    if s.is_empty() {
        return None;
    }
    let stripped = s.strip_prefix("file://").unwrap_or(s);
    Some(PathBuf::from(percent_decode(stripped)))
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                out.push((hi << 4) | lo);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

pub fn resolve_slideshow_if_xml(path: &Path) -> Result<PathBuf> {
    let is_xml = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.eq_ignore_ascii_case("xml"))
        .unwrap_or(false);
    if !is_xml {
        return Ok(path.to_path_buf());
    }

    let content = fs::read_to_string(path)?;
    for tag in ["<file>", "<to>", "<from>"] {
        let end_tag = tag.replace('<', "</");
        if let Some(start) = content.find(tag) {
            let rest = &content[start + tag.len()..];
            if let Some(end) = rest.find(&end_tag) {
                let candidate = PathBuf::from(rest[..end].trim());
                if candidate.exists() {
                    return Ok(candidate);
                }
            }
        }
    }
    Err(anyhow!(
        "GNOME XML wallpaper '{}' did not reference an existing image file",
        path.display()
    ))
}

/// Fast, low-RAM wallpaper color extraction using direct strided sampling (no full-image resize
/// buffer allocation) + perceptual OKLab k-means++ clustering (k=20) + Material-You circular
/// hue-neighborhood scoring so dark background tones never wash out vibrant accent clusters.
pub fn analyze_wallpaper(path: &Path) -> Result<WallpaperAnalysis> {
    let img = load_wallpaper_rgb_image(path)?;
    let (w, h) = img.dimensions();
    if w == 0 || h == 0 {
        return Err(anyhow!("Wallpaper image has zero pixels"));
    }

    // Direct strided sample targeting ~4,900 evenly distributed pixels (fast & minimal RAM)
    let target_side = 70u32;
    let step_x = (w / target_side).max(1);
    let step_y = (h / target_side).max(1);

    let est_samples = ((w / step_x + 1) * (h / step_y + 1)) as usize;
    let mut samples: Vec<(OkLab, Rgb)> = Vec::with_capacity(est_samples);
    let mut lum_sum = 0.0f64;

    let mut y = 0u32;
    while y < h {
        let mut x = 0u32;
        while x < w {
            let px = img.get_pixel(x, y);
            let c = Rgb::new(px[0], px[1], px[2]);
            lum_sum += c.relative_luminance() as f64;
            samples.push((c.to_oklab(), c));
            x += step_x;
        }
        y += step_y;
    }

    // Drop the decoded full-res image immediately to free RAM before clustering
    drop(img);

    if samples.is_empty() {
        return Err(anyhow!("Wallpaper image produced zero samples"));
    }

    let mean_luminance = (lum_sum / samples.len() as f64) as f32;
    let raw_clusters = kmeans_oklab(&samples, 20, 12);

    let clusters: Vec<WallpaperCluster> = raw_clusters
        .iter()
        .map(|&(lab, rep, weight)| WallpaperCluster {
            centroid: Rgb::from_oklab(lab),
            representative: rep,
            weight,
        })
        .collect();

    // Build top 6 visually distinct dominant swatches for UI display & static palette matching
    let mut dominant_colors: Vec<ExtractedColor> = Vec::with_capacity(6);
    for c in &clusters {
        let lab = c.centroid.to_oklab();
        let too_close = dominant_colors
            .iter()
            .any(|d| d.rgb.to_oklab().distance(lab) < 0.055);
        if !too_close {
            dominant_colors.push(ExtractedColor {
                rgb: c.centroid,
                weight: c.weight,
            });
            if dominant_colors.len() >= 6 {
                break;
            }
        }
    }
    if dominant_colors.is_empty() {
        dominant_colors.push(ExtractedColor {
            rgb: clusters[0].centroid,
            weight: clusters[0].weight,
        });
    }

    // Dominance-first hue-window scoring over OKLab clusters:
    // 1. Uses a low chromatic floor (C >= 0.018) so moody blues/teals/greens aren't discarded.
    // 2. Ranks hues by actual pixel coverage (±18 deg circular window) with chroma capped at 0.14
    //    so red's wider OKLCH gamut (up to 0.26) can never hijack a wallpaper dominated by
    //    blue, green, teal, yellow, or purple.
    // 3. Picks the clearest mid-tone representative pixel inside the winning most-used hue.
    const MIN_CHROMA: f32 = 0.018;
    let chromatic_clusters: Vec<(&WallpaperCluster, OkLch)> = clusters
        .iter()
        .map(|c| (c, c.representative.to_oklch()))
        .filter(|(_, lch)| lch.c >= MIN_CHROMA && lch.l >= 0.08 && lch.l <= 0.96)
        .collect();

    let chromatic_weight_total: f32 = chromatic_clusters.iter().map(|(c, _)| c.weight).sum();

    let window_weight_for = |hue: f32| -> (f32, f32, f32) {
        let mut w_sum = 0.0f32;
        let mut c_weighted = 0.0f32;
        let mut max_l = 0.0f32;
        for &(other, olch) in &chromatic_clusters {
            if hue_distance_deg(hue, olch.h) <= 18.0 {
                w_sum += other.weight;
                c_weighted += olch.c * other.weight;
                if olch.l > max_l {
                    max_l = olch.l;
                }
            }
        }
        let avg_c = if w_sum > 0.0 { c_weighted / w_sum } else { 0.0 };
        (w_sum, avg_c, max_l)
    };

    let pick_best_in_hue = |target_hue: f32| -> Option<Rgb> {
        chromatic_clusters
            .iter()
            .filter(|(_, lch)| hue_distance_deg(target_hue, lch.h) <= 20.0)
            .max_by(|(ca, la), (cb, lb)| {
                let rep_score = |c: &WallpaperCluster, lch: OkLch| -> f32 {
                    // Prefer clean, well-lit mid-tones inside the winning dominant hue
                    // so near-black shadows don't drown out the true color of the hue family.
                    let l_pref = if lch.l < 0.34 {
                        ((lch.l - 0.08) / 0.26).clamp(0.12, 1.0).powi(2)
                    } else if lch.l > 0.86 {
                        ((0.97 - lch.l) / 0.11).clamp(0.20, 1.0)
                    } else {
                        1.0
                    };
                    let c_norm = (lch.c / 0.14).min(1.0);
                    (c.weight * 0.60 + c_norm * 0.40) * l_pref
                };
                rep_score(ca, *la)
                    .partial_cmp(&rep_score(cb, *lb))
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .map(|(c, _)| c.representative)
    };

    let mut ranked_hues: Vec<(f32, f32)> = Vec::new();
    if chromatic_weight_total > 0.005 {
        for &(_, lch) in &chromatic_clusters {
            let (w_sum, avg_c, max_l) = window_weight_for(lch.h);
            let prop = w_sum / chromatic_weight_total;
            // Normalized chroma capped at 0.14 eliminates red's OKLCH gamut advantage
            let c_norm = (avg_c / 0.14).min(1.0);
            let shadow_penalty = if max_l < 0.18 { 0.45 } else { 1.0 };
            // 85%+ weight comes strictly from how much of the wallpaper uses this hue
            let score = prop * (0.85 + 0.15 * c_norm) * shadow_penalty;
            ranked_hues.push((lch.h, score));
        }
        ranked_hues.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    }

    let primary_accent = ranked_hues
        .first()
        .and_then(|&(h, _)| pick_best_in_hue(h))
        .unwrap_or_else(|| dominant_colors[0].rgb);
    let primary_hue = primary_accent.to_oklch().h;
    let primary_lab = primary_accent.to_oklab();

    let secondary_accent = ranked_hues
        .iter()
        .skip(1)
        .find(|&&(h, _)| hue_distance_deg(primary_hue, h) >= 34.0)
        .and_then(|&(h, _)| pick_best_in_hue(h))
        .or_else(|| {
            chromatic_clusters
                .iter()
                .filter(|(c, lch)| lch.l >= 0.30 && c.representative.to_oklab().distance(primary_lab) >= 0.08)
                .max_by(|(a, _), (b, _)| a.weight.partial_cmp(&b.weight).unwrap_or(std::cmp::Ordering::Equal))
                .map(|(c, _)| c.representative)
        })
        .or_else(|| dominant_colors.get(1).map(|c| c.rgb))
        .unwrap_or(primary_accent);

    // Surface tone: most prevalent atmospheric cluster (higher weight, calmer chroma)
    let surface_tone = raw_clusters
        .iter()
        .max_by(|(la, _, wa), (lb, _, wb)| {
            let sa = wa * (1.25 - la.to_oklch().c.min(0.35) * 2.0);
            let sb = wb * (1.25 - lb.to_oklch().c.min(0.35) * 2.0);
            sa.partial_cmp(&sb).unwrap_or(std::cmp::Ordering::Equal)
        })
        .map(|(lab, _, _)| Rgb::from_oklab(*lab))
        .unwrap_or(dominant_colors[0].rgb);

    Ok(WallpaperAnalysis {
        path: path.to_path_buf(),
        dominant_colors,
        clusters,
        primary_accent,
        secondary_accent,
        surface_tone,
        is_dark: mean_luminance < 0.34,
    })
}

pub fn load_wallpaper_rgb_image(path: &Path) -> Result<image::DynamicImage> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .unwrap_or_default();

    if ext == "jxl" {
        return decode_jxl_via_djxl(path);
    }

    match image::open(path) {
        Ok(img) => Ok(img),
        Err(orig_err) => {
            if let Ok(img) = decode_jxl_via_djxl(path) {
                return Ok(img);
            }
            Err(orig_err)
                .with_context(|| format!("Failed to decode wallpaper '{}'", path.display()))
        }
    }
}

pub fn decode_to_temp_png_if_jxl(path: &Path) -> Option<PathBuf> {
    let ext = path.extension().and_then(|e| e.to_str())?;
    if !ext.eq_ignore_ascii_case("jxl") {
        return None;
    }
    let tmp = std::env::temp_dir().join(format!(
        "kroma-jxl-preview-{}.png",
        simple_hash(path.to_string_lossy().as_bytes())
    ));
    if tmp.exists() {
        return Some(tmp);
    }
    let status = Command::new("djxl")
        .arg(path)
        .arg(&tmp)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .ok()?;
    if status.success() && tmp.exists() {
        Some(tmp)
    } else {
        None
    }
}

fn decode_jxl_via_djxl(path: &Path) -> Result<image::DynamicImage> {
    let tmp = std::env::temp_dir().join(format!(
        "kroma-jxl-{}-{}.png",
        std::process::id(),
        simple_hash(path.to_string_lossy().as_bytes())
    ));
    let status = Command::new("djxl")
        .arg(path)
        .arg(&tmp)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .context("Failed to invoke 'djxl' to decode .jxl wallpaper")?;

    if !status.success() {
        let _ = fs::remove_file(&tmp);
        return Err(anyhow!("djxl failed to decode '{}'", path.display()));
    }

    let img = image::open(&tmp).context("Failed to read decoded PNG from djxl")?;
    let _ = fs::remove_file(&tmp);
    Ok(img)
}

fn simple_hash(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

/// Deterministic k-means clustering in perceptual OKLab space initialized by evenly strided
/// lightness-sorted samples so cluster capacity follows the image's true pixel distribution
/// rather than tiny high-chroma outlier specks.
/// Returns `(centroid_oklab, closest_actual_pixel_rgb, weight)` sorted by weight descending.
fn kmeans_oklab(samples: &[(OkLab, Rgb)], k: usize, iterations: usize) -> Vec<(OkLab, Rgb, f32)> {
    let k = k.min(samples.len()).max(1);
    let mut order: Vec<usize> = (0..samples.len()).collect();
    order.sort_by(|&i, &j| {
        samples[i]
            .0
            .l
            .partial_cmp(&samples[j].0.l)
            .unwrap_or(std::cmp::Ordering::Equal)
    });

    let mut centroids = Vec::with_capacity(k);
    for i in 0..k {
        let pos = ((i as f32 + 0.5) * (order.len() as f32) / (k as f32)) as usize;
        let idx = order[pos.min(order.len() - 1)];
        centroids.push(samples[idx].0);
    }

    let mut counts = vec![0usize; k];
    let mut sum_l = vec![0.0f64; k];
    let mut sum_a = vec![0.0f64; k];
    let mut sum_b = vec![0.0f64; k];
    let mut assignments = vec![0usize; samples.len()];

    for _ in 0..iterations {
        counts.fill(0);
        sum_l.fill(0.0);
        sum_a.fill(0.0);
        sum_b.fill(0.0);

        for (idx, &(s, _)) in samples.iter().enumerate() {
            let mut best_idx = 0usize;
            let mut best_d = f32::INFINITY;
            for (i, c) in centroids.iter().enumerate() {
                let dl = s.l - c.l;
                let da = s.a - c.a;
                let db = s.b - c.b;
                let d = dl * dl + da * da + db * db;
                if d < best_d {
                    best_d = d;
                    best_idx = i;
                }
            }
            assignments[idx] = best_idx;
            counts[best_idx] += 1;
            sum_l[best_idx] += s.l as f64;
            sum_a[best_idx] += s.a as f64;
            sum_b[best_idx] += s.b as f64;
        }

        for i in 0..k {
            if counts[i] > 0 {
                let n = counts[i] as f64;
                centroids[i] = OkLab {
                    l: (sum_l[i] / n) as f32,
                    a: (sum_a[i] / n) as f32,
                    b: (sum_b[i] / n) as f32,
                };
            }
        }
    }

    // Find the closest actual image pixel (representative) for each final cluster centroid
    let mut best_rep_dist = vec![f32::INFINITY; k];
    let mut reps: Vec<Rgb> = centroids.iter().map(|&c| Rgb::from_oklab(c)).collect();
    for (idx, &(s, rgb)) in samples.iter().enumerate() {
        let ci = assignments[idx];
        let c = centroids[ci];
        let dl = s.l - c.l;
        let da = s.a - c.a;
        let db = s.b - c.b;
        let d = dl * dl + da * da + db * db;
        if d < best_rep_dist[ci] {
            best_rep_dist[ci] = d;
            reps[ci] = rgb;
        }
    }

    let total = samples.len() as f32;
    let mut results: Vec<(OkLab, Rgb, f32)> = centroids
        .into_iter()
        .zip(reps)
        .zip(counts)
        .filter(|((_, _), count)| *count > 0)
        .map(|((c, rep), count)| (c, rep, count as f32 / total))
        .collect();
    results.sort_by(|a, b| b.2.partial_cmp(&a.2).unwrap_or(std::cmp::Ordering::Equal));
    results
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_gnome_file_uri_with_spaces() {
        let p = parse_file_uri("'file:///home/user/My%20Wallpapers/night%20sky.png'").unwrap();
        assert_eq!(p, PathBuf::from("/home/user/My Wallpapers/night sky.png"));
    }

    #[test]
    fn extracts_most_used_color_not_small_bright_red_speck() {
        let mut img = image::RgbImage::new(100, 100);
        for y in 0..100 {
            for x in 0..100 {
                // 95% moody forest-teal, 5% vivid red corner patch
                if x < 22 && y < 22 {
                    img.put_pixel(x, y, image::Rgb([230, 30, 30]));
                } else if (x + y) % 2 == 0 {
                    img.put_pixel(x, y, image::Rgb([30, 75, 68]));
                } else {
                    img.put_pixel(x, y, image::Rgb([46, 110, 96]));
                }
            }
        }
        let tmp = std::env::temp_dir().join("kroma-test-dominant-teal.png");
        img.save(&tmp).unwrap();
        let analysis = analyze_wallpaper(&tmp).unwrap();
        let _ = fs::remove_file(&tmp);

        let p_hue = analysis.primary_accent.to_oklch().h;
        let expected_teal_hue = Rgb::new(46, 110, 96).to_oklch().h;
        assert!(
            hue_distance_deg(p_hue, expected_teal_hue) < 25.0,
            "Expected dominant teal (~{expected_teal_hue:.0}°), got {} ({p_hue:.0}°)",
            analysis.primary_accent.to_hex()
        );
    }
}
