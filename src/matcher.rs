use crate::color::{hue_distance_deg, OkLab, OkLch, Rgb};
use crate::config::{SchemeType, SourceFilter, ThemeVariant};
use crate::palette::{ColorRoles, Palette, PaletteSource};
use crate::wallpaper::WallpaperAnalysis;

#[derive(Debug, Clone)]
pub struct ThemeMatch<'a> {
    pub palette: &'a Palette,
    /// Perceptual similarity score in [1.0, 99.9].
    pub score: f32,
}

/// Ranks all Noctalia palettes matching `filter` by perceptual OKLCH/OKLab affinity to the wallpaper.
pub fn rank_palettes<'a>(
    palettes: &'a [Palette],
    analysis: &WallpaperAnalysis,
    variant: ThemeVariant,
    filter: SourceFilter,
) -> Vec<ThemeMatch<'a>> {
    let mut matches: Vec<ThemeMatch<'a>> = palettes
        .iter()
        .filter(|p| p.source.matches_filter(filter))
        .map(|palette| {
            let distance = palette_wallpaper_distance(palette, analysis, variant);
            let score = (100.0 * (-distance * 2.85).exp()).clamp(1.0, 99.9);
            ThemeMatch { palette, score }
        })
        .collect();

    matches.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.palette.name.cmp(&b.palette.name))
    });
    matches
}

fn palette_wallpaper_distance(
    palette: &Palette,
    analysis: &WallpaperAnalysis,
    variant: ThemeVariant,
) -> f32 {
    let roles = palette.roles(variant);

    let wp_primary_lab = analysis.primary_accent.to_oklab();
    let wp_primary_lch = wp_primary_lab.to_oklch();
    let wp_secondary_lab = analysis.secondary_accent.to_oklab();
    let wp_surface_lab = analysis.surface_tone.to_oklab();

    let pal_primary = roles.primary_rgb().to_oklab();
    let pal_secondary = roles.secondary_rgb().to_oklab();
    let pal_tertiary = roles.tertiary_rgb().to_oklab();
    let pal_surface = roles.surface_rgb().to_oklab();
    let pal_surface_var = roles.surface_variant_rgb().to_oklab();

    // 1. Primary accent affinity (hue + chroma prioritized over raw brightness so deep-blue
    //    or bright-neon wallpapers match readable dark/light theme accents accurately).
    let d_prim_direct = accent_perceptual_distance(wp_primary_lab, wp_primary_lch, pal_primary);
    let d_prim_alt = accent_perceptual_distance(wp_primary_lab, wp_primary_lch, pal_secondary)
        .min(accent_perceptual_distance(
            wp_primary_lab,
            wp_primary_lch,
            pal_tertiary,
        ))
        + 0.055;
    let primary_dist = d_prim_direct.min(d_prim_alt);

    // 2. Secondary accent harmony
    let wp_sec_lch = wp_secondary_lab.to_oklch();
    let secondary_dist = [pal_secondary, pal_tertiary, pal_primary]
        .into_iter()
        .map(|c| accent_perceptual_distance(wp_secondary_lab, wp_sec_lch, c))
        .fold(f32::INFINITY, f32::min);

    // 3. Ambient surface tone / warmth-coolness tint match
    let surf_tint_dist = wp_surface_lab.chroma_distance(pal_surface) * 1.45
        + wp_surface_lab.chroma_distance(pal_surface_var) * 0.65;
    let wp_surface_l_target = match variant {
        ThemeVariant::Dark => (wp_surface_lab.l * 0.32 + 0.14).clamp(0.12, 0.30),
        ThemeVariant::Light => (0.87 + wp_surface_lab.l * 0.11).clamp(0.85, 0.98),
    };
    let surf_l_dist = (pal_surface.l - wp_surface_l_target).abs() * 0.45;
    let surface_dist = surf_tint_dist + surf_l_dist;

    // 4. Overall harmony across dominant wallpaper colors
    let mut multi_dist = 0.0f32;
    let mut w_sum = 0.0f32;
    for dc in analysis.dominant_colors.iter().take(4) {
        let d_lab = dc.rgb.to_oklab();
        let closest = [
            pal_primary,
            pal_secondary,
            pal_tertiary,
            pal_surface,
            pal_surface_var,
        ]
        .into_iter()
        .map(|p| d_lab.distance(p))
        .fold(f32::INFINITY, f32::min);
        multi_dist += closest * dc.weight;
        w_sum += dc.weight;
    }
    let multi_avg = if w_sum > 0.0 { multi_dist / w_sum } else { 0.0 };

    primary_dist * 0.50 + secondary_dist * 0.22 + surface_dist * 0.18 + multi_avg * 0.10
}

fn accent_perceptual_distance(wp_lab: OkLab, wp_lch: OkLch, pal_lab: OkLab) -> f32 {
    let pal_lch = pal_lab.to_oklch();
    if wp_lch.c >= 0.042 && pal_lch.c >= 0.032 {
        let hue_norm = hue_distance_deg(wp_lch.h, pal_lch.h) / 180.0;
        let chroma_diff = (wp_lch.c - pal_lch.c).abs();
        let light_diff = (wp_lch.l - pal_lch.l).abs();
        // Strongly weight hue agreement + chroma alignment, lightly weight lightness
        hue_norm * 0.62 + chroma_diff * 0.90 + light_diff * 0.18
    } else {
        wp_lab.distance(pal_lab) + (pal_lch.c - wp_lch.c).abs() * 0.90
    }
}

/// Generates a dynamic Noctalia-compatible palette directly from the wallpaper's extracted
/// clusters using either:
/// - **Material Design 3 tonal palettes** (`TonalSpot`, `Content`, `FruitSalad`, `Rainbow`, `Monochrome`)
/// - **Noctalia custom HSL schemes** (`Vibrant`, `Faithful`, `Soft`, `Dysfunctional`, `Muted`)
pub fn generate_wallpaper_palette(
    analysis: &WallpaperAnalysis,
    scheme_type: SchemeType,
) -> Palette {
    let (dark_roles, light_roles) = match scheme_type {
        SchemeType::TonalSpot
        | SchemeType::Content
        | SchemeType::FruitSalad
        | SchemeType::Rainbow
        | SchemeType::Monochrome => (
            build_m3_roles(analysis, scheme_type, true),
            build_m3_roles(analysis, scheme_type, false),
        ),
        SchemeType::Vibrant
        | SchemeType::Faithful
        | SchemeType::Soft
        | SchemeType::Dysfunctional
        | SchemeType::Muted => {
            let seeds = extract_custom_seeds(analysis, scheme_type);
            (
                build_noctalia_custom_roles(&seeds, scheme_type, true),
                build_noctalia_custom_roles(&seeds, scheme_type, false),
            )
        }
    };

    Palette {
        name: format!("Wallpaper ({})", scheme_type.label()),
        source: PaletteSource::Dynamic,
        base: Some(scheme_type.label().to_string()),
        dark: dark_roles,
        light: light_roles,
    }
}

// ============================================================================
// PART A: MATERIAL DESIGN 3 DYNAMIC SCHEMES (TonalSpot, Content, FruitSalad,
//         Rainbow, Monochrome) — faithful to Material 3 / Noctalia M3 spec
// ============================================================================

/// Scales Material 3 HCT chroma (0..100) to equivalent perceptual OKLCH chroma.
const HCT_TO_OKLCH: f32 = 0.00265;

struct M3Palettes {
    p_hue: f32,
    p_chroma: f32,
    s_hue: f32,
    s_chroma: f32,
    t_hue: f32,
    t_chroma: f32,
    n_hue: f32,
    n_chroma: f32,
    nv_hue: f32,
    nv_chroma: f32,
    err_chroma: f32,
    is_mono: bool,
}

fn m3_palettes_for(analysis: &WallpaperAnalysis, scheme: SchemeType) -> M3Palettes {
    let prim_lch = analysis.primary_accent.to_oklch();
    let sec_lch = analysis.secondary_accent.to_oklch();
    let src_h = prim_lch.h;
    let src_c = prim_lch.c;
    let rot = |deg: f32| (src_h + deg).rem_euclid(360.0);

    match scheme {
        SchemeType::TonalSpot => M3Palettes {
            p_hue: src_h,
            p_chroma: 36.0 * HCT_TO_OKLCH,
            s_hue: src_h,
            s_chroma: 16.0 * HCT_TO_OKLCH,
            t_hue: rot(60.0),
            t_chroma: 24.0 * HCT_TO_OKLCH,
            n_hue: src_h,
            n_chroma: 6.0 * HCT_TO_OKLCH,
            nv_hue: src_h,
            nv_chroma: 8.0 * HCT_TO_OKLCH,
            err_chroma: 0.155,
            is_mono: false,
        },
        SchemeType::Content => {
            // Preserves actual wallpaper chroma & analogous secondary/tertiary richness
            let c_p = src_c.clamp(0.055, 0.21);
            let c_s = (c_p * 0.42).clamp(0.028, 0.068);
            let t_hue = if sec_lch.c >= 0.045
                && hue_distance_deg(src_h, sec_lch.h) >= 30.0
                && hue_distance_deg(src_h, sec_lch.h) <= 130.0
            {
                sec_lch.h
            } else {
                rot(45.0)
            };
            let c_t = c_p.clamp(0.065, 0.185);
            let c_n = (c_p / 8.0).clamp(0.008, 0.026);
            let c_nv = (c_n + 0.011).clamp(0.015, 0.038);
            M3Palettes {
                p_hue: src_h,
                p_chroma: c_p,
                s_hue: src_h,
                s_chroma: c_s,
                t_hue,
                t_chroma: c_t,
                n_hue: src_h,
                n_chroma: c_n,
                nv_hue: src_h,
                nv_chroma: c_nv,
                err_chroma: 0.155,
                is_mono: false,
            }
        }
        SchemeType::FruitSalad => M3Palettes {
            p_hue: rot(-50.0),
            p_chroma: 48.0 * HCT_TO_OKLCH,
            s_hue: rot(-50.0),
            s_chroma: 26.0 * HCT_TO_OKLCH,
            t_hue: src_h,
            t_chroma: 36.0 * HCT_TO_OKLCH,
            n_hue: src_h,
            n_chroma: 10.0 * HCT_TO_OKLCH,
            nv_hue: src_h,
            nv_chroma: 16.0 * HCT_TO_OKLCH,
            err_chroma: 0.16,
            is_mono: false,
        },
        SchemeType::Rainbow => M3Palettes {
            p_hue: src_h,
            p_chroma: 48.0 * HCT_TO_OKLCH,
            s_hue: src_h,
            s_chroma: 16.0 * HCT_TO_OKLCH,
            t_hue: rot(60.0),
            t_chroma: 24.0 * HCT_TO_OKLCH,
            n_hue: src_h,
            n_chroma: 0.0,
            nv_hue: src_h,
            nv_chroma: 0.0,
            err_chroma: 0.16,
            is_mono: false,
        },
        SchemeType::Monochrome => M3Palettes {
            p_hue: 0.0,
            p_chroma: 0.0,
            s_hue: 0.0,
            s_chroma: 0.0,
            t_hue: 0.0,
            t_chroma: 0.0,
            n_hue: 0.0,
            n_chroma: 0.0,
            nv_hue: 0.0,
            nv_chroma: 0.0,
            err_chroma: 0.0,
            is_mono: true,
        },
        _ => unreachable!(),
    }
}

fn build_m3_roles(analysis: &WallpaperAnalysis, scheme: SchemeType, is_dark: bool) -> ColorRoles {
    let mp = m3_palettes_for(analysis, scheme);
    let tone = |h: f32, c: f32, t: f32| Rgb::from_oklch_tone(h, c, t);
    let err_hue = 25.0;

    let (
        primary,
        on_primary,
        secondary,
        on_secondary,
        tertiary,
        on_tertiary,
        error,
        on_error,
        surface,
        on_surface,
        surface_variant,
        on_surface_variant,
        outline,
    ) = if is_dark {
        let p_t = if mp.is_mono { 100.0 } else { 80.0 };
        let on_p_t = if mp.is_mono { 10.0 } else { 20.0 };
        let s_t = 80.0;
        let on_s_t = if mp.is_mono { 10.0 } else { 20.0 };
        let t_t = if mp.is_mono { 90.0 } else { 80.0 };
        let on_t_t = if mp.is_mono { 10.0 } else { 20.0 };

        (
            tone(mp.p_hue, mp.p_chroma, p_t),
            tone(mp.p_hue, mp.p_chroma, on_p_t),
            tone(mp.s_hue, mp.s_chroma, s_t),
            tone(mp.s_hue, mp.s_chroma, on_s_t),
            tone(mp.t_hue, mp.t_chroma, t_t),
            tone(mp.t_hue, mp.t_chroma, on_t_t),
            tone(err_hue, mp.err_chroma, 80.0),
            tone(err_hue, mp.err_chroma, 20.0),
            tone(mp.n_hue, mp.n_chroma, 6.0),
            tone(mp.n_hue, mp.n_chroma, 90.0),
            tone(mp.nv_hue, mp.nv_chroma, 16.0),
            tone(mp.nv_hue, mp.nv_chroma, 80.0),
            tone(mp.nv_hue, mp.nv_chroma, 45.0),
        )
    } else {
        let p_t = if mp.is_mono { 0.0 } else { 40.0 };
        let on_p_t = if mp.is_mono { 90.0 } else { 100.0 };
        let s_t = 40.0;
        let on_s_t = 100.0;
        let t_t = if mp.is_mono { 25.0 } else { 40.0 };
        let on_t_t = if mp.is_mono { 90.0 } else { 100.0 };

        (
            tone(mp.p_hue, mp.p_chroma, p_t),
            tone(mp.p_hue, mp.p_chroma, on_p_t),
            tone(mp.s_hue, mp.s_chroma, s_t),
            tone(mp.s_hue, mp.s_chroma, on_s_t),
            tone(mp.t_hue, mp.t_chroma, t_t),
            tone(mp.t_hue, mp.t_chroma, on_t_t),
            tone(err_hue, mp.err_chroma, 40.0),
            tone(err_hue, mp.err_chroma, 100.0),
            tone(mp.n_hue, mp.n_chroma, 98.0),
            tone(mp.n_hue, mp.n_chroma, 10.0),
            tone(mp.nv_hue, mp.nv_chroma, 92.0),
            tone(mp.nv_hue, mp.nv_chroma, 30.0),
            tone(mp.nv_hue, mp.nv_chroma, 50.0),
        )
    };

    ColorRoles {
        primary: primary.to_hex(),
        on_primary: on_primary.to_hex(),
        secondary: secondary.to_hex(),
        on_secondary: on_secondary.to_hex(),
        tertiary: tertiary.to_hex(),
        on_tertiary: on_tertiary.to_hex(),
        error: error.to_hex(),
        on_error: on_error.to_hex(),
        surface: surface.to_hex(),
        on_surface: on_surface.to_hex(),
        surface_variant: surface_variant.to_hex(),
        on_surface_variant: on_surface_variant.to_hex(),
        outline: outline.to_hex(),
        hover: tertiary.to_hex(),
        on_hover: on_tertiary.to_hex(),
    }
}

// ============================================================================
// PART B: NOCTALIA CUSTOM SCHEMES (Vibrant, Faithful, Soft, Dysfunctional, Muted)
//         Faithful port of Noctalia's cluster scoring & HSL palette generators
// ============================================================================

fn hue_family(hue_deg: f32) -> usize {
    (((hue_deg.rem_euclid(360.0) + 15.0) % 360.0) / 30.0).floor() as usize % 12
}

fn family_center_hue(family: usize) -> f32 {
    (family as f32) * 30.0
}

fn extract_custom_seeds(analysis: &WallpaperAnalysis, scheme: SchemeType) -> Vec<Rgb> {
    // Collect `(color, weight)` candidates from detailed clusters (falling back to dominant_colors
    // for synthetic analyses in unit tests).
    let raw: Vec<(Rgb, f32)> = if !analysis.clusters.is_empty() {
        analysis
            .clusters
            .iter()
            .map(|c| {
                let col = if scheme == SchemeType::Vibrant {
                    c.centroid
                } else {
                    c.representative
                };
                (col, c.weight)
            })
            .collect()
    } else if !analysis.dominant_colors.is_empty() {
        analysis
            .dominant_colors
            .iter()
            .map(|d| (d.rgb, d.weight))
            .collect()
    } else {
        vec![
            (analysis.primary_accent, 0.7),
            (analysis.secondary_accent, 0.3),
        ]
    };

    let mut ranked: Vec<(Rgb, f32)> = match scheme {
        SchemeType::Vibrant => score_vibrant(&raw),
        SchemeType::Faithful | SchemeType::Soft => score_faithful_count(&raw),
        SchemeType::Dysfunctional => score_dysfunctional(&raw),
        SchemeType::Muted => score_muted(&raw),
        _ => raw,
    };

    ranked.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    let mut seeds: Vec<Rgb> = ranked.into_iter().map(|(c, _)| c).collect();

    if seeds.is_empty() {
        seeds.push(analysis.primary_accent);
    }
    while seeds.len() < 5 {
        let base = seeds[0];
        let offset = (seeds.len() as f32) * 60.0;
        seeds.push(base.shift_hue_hsl(offset));
    }
    seeds.truncate(5);
    seeds
}

/// Dominance-aware vibrant scoring: picks the most vivid representative inside the wallpaper's
/// most-used color families (normalizing chroma at 0.14 so red's wider OKLCH gamut can never
/// steal priority from a dominant blue, green, teal, yellow, or purple wallpaper).
fn score_vibrant(input: &[(Rgb, f32)]) -> Vec<(Rgb, f32)> {
    const MIN_CHROMA: f32 = 0.018;
    let chromatic: Vec<(Rgb, f32, OkLch)> = input
        .iter()
        .map(|&(c, w)| (c, w, c.to_oklch()))
        .filter(|(_, _, lch)| lch.c >= MIN_CHROMA && lch.l >= 0.08 && lch.l <= 0.96)
        .collect();

    if chromatic.is_empty() {
        return input.to_vec();
    }

    let total_w: f32 = chromatic.iter().map(|(_, w, _)| *w).sum();

    chromatic
        .iter()
        .map(|&(c, w, lch)| {
            // Circular ±18° hue-window pixel coverage (most-used hue leads)
            let win_w: f32 = chromatic
                .iter()
                .filter(|(_, _, olch)| hue_distance_deg(lch.h, olch.h) <= 18.0)
                .map(|(_, ow, _)| *ow)
                .sum();
            let prop = if total_w > 0.0 { win_w / total_w } else { w };

            // Cap chroma normalization at 0.14 so red (0.25) has zero advantage over blue/teal/green
            let c_norm = (lch.c / 0.14).min(1.0);
            let l_factor = if lch.l < 0.30 {
                ((lch.l - 0.08) / 0.22).clamp(0.15, 1.0).powi(2)
            } else if lch.l > 0.88 {
                ((0.97 - lch.l) / 0.09).clamp(0.18, 1.0)
            } else {
                1.0
            };

            // Dominant hue drives ranking; within the dominant hue, richer well-lit tones win
            let score = prop * (0.65 + 0.35 * c_norm) * l_factor * (0.75 + 0.25 * (w * 6.0).min(1.0));
            (c, score)
        })
        .collect()
}

/// Dominance-first count scoring (`Faithful` & `Soft`): ranks chromatic hues strictly by
/// circular ±18° pixel coverage (so the literally most-used color in the wallpaper always wins),
/// then selects the clearest mid-tone representative inside each hue family.
fn score_faithful_count(input: &[(Rgb, f32)]) -> Vec<(Rgb, f32)> {
    const MIN_CHROMA: f32 = 0.018;
    let chromatic: Vec<(Rgb, f32, OkLch)> = input
        .iter()
        .map(|&(c, w)| (c, w, c.to_oklch()))
        .filter(|(_, _, lch)| lch.c >= MIN_CHROMA && lch.l >= 0.08 && lch.l <= 0.96)
        .collect();

    if chromatic.is_empty() {
        return input.to_vec();
    }

    let total_w: f32 = chromatic.iter().map(|(_, w, _)| *w).sum();

    // Rank clusters by their hue window's total pixel coverage first, then pick clearest tone inside
    let mut out = Vec::with_capacity(chromatic.len());
    for &(c, w, lch) in &chromatic {
        let win_w: f32 = chromatic
            .iter()
            .filter(|(_, _, olch)| hue_distance_deg(lch.h, olch.h) <= 18.0)
            .map(|(_, ow, _)| *ow)
            .sum();
        let prop = if total_w > 0.0 { win_w / total_w } else { w };
        let l_mult = if lch.l < 0.30 {
            0.40
        } else if lch.l > 0.90 {
            0.55
        } else {
            1.0
        };
        let c_norm = (lch.c / 0.14).min(1.0);
        // Dominant hue coverage dominates (10,000x); tone clarity breaks ties inside that hue
        let score = prop * 10_000.0 + (w * 600.0 + c_norm * 200.0) * l_mult;
        out.push((c, score));
    }
    out
}

/// Promotes the 2nd most-used contrasting hue family (>= 45° away from the most-used hue,
/// ranked by pixel coverage rather than raw red chroma). Falls back to a split-complementary
/// accent only when the wallpaper is strictly single-hue.
fn score_dysfunctional(input: &[(Rgb, f32)]) -> Vec<(Rgb, f32)> {
    const MIN_CHROMA: f32 = 0.018;
    const MIN_HUE_DIST: f32 = 45.0;
    const MIN_WEIGHT_RATIO: f32 = 0.025;

    let mut families: [Vec<(Rgb, f32, OkLch)>; 12] = Default::default();
    let mut total_chromatic = 0.0f32;

    for &(c, w) in input {
        let lch = c.to_oklch();
        if lch.c >= MIN_CHROMA && lch.l >= 0.08 && lch.l <= 0.96 {
            families[hue_family(lch.h)].push((c, w, lch));
            total_chromatic += w;
        }
    }
    if total_chromatic <= 0.0 {
        return input.to_vec();
    }

    let mut fam_totals: Vec<(usize, f32)> = families
        .iter()
        .enumerate()
        .filter(|(_, entries)| !entries.is_empty())
        .map(|(fam, entries)| (fam, entries.iter().map(|(_, w, _)| *w).sum()))
        .collect();
    fam_totals.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));

    let dom_fam = fam_totals[0].0;
    let dom_center = family_center_hue(dom_fam);
    let min_weight = total_chromatic * MIN_WEIGHT_RATIO;

    let mut distant: Vec<(usize, f32)> = Vec::new();
    let mut close: Vec<usize> = vec![dom_fam];

    for &(fam, weight) in fam_totals.iter().skip(1) {
        let hdiff = hue_distance_deg(dom_center, family_center_hue(fam));
        if hdiff >= MIN_HUE_DIST && weight >= min_weight {
            // Rank distant families by actual pixel usage (with capped chroma tie-break)
            let max_c_norm = families[fam]
                .iter()
                .map(|(_, _, lch)| (lch.c / 0.14).min(1.0))
                .fold(0.0f32, f32::max);
            distant.push((fam, weight * (0.80 + 0.20 * max_c_norm)));
        } else {
            close.push(fam);
        }
    }

    distant.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));

    let mut out = Vec::new();
    if !distant.is_empty() {
        for (rank, &(fam, _)) in distant.iter().enumerate() {
            let bonus = (distant.len() - rank) as f32 * 10_000.0;
            for &(c, w, lch) in &families[fam] {
                let l_mult = if lch.l < 0.30 { 0.40 } else { 1.0 };
                let c_norm = (lch.c / 0.14).min(1.0);
                out.push((c, bonus + (w * 600.0 + c_norm * 200.0) * l_mult));
            }
        }
        for fam in close {
            for &(c, w, lch) in &families[fam] {
                out.push((c, w * 100.0 + (lch.c / 0.14).min(1.0) * 10.0));
            }
        }
    } else {
        // Monochromatic / single-hue wallpaper: synthesize a split-complementary primary (+150°)
        // while keeping the wallpaper's original hue as secondary/tertiary.
        let base = score_faithful_count(input)
            .into_iter()
            .max_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal))
            .map(|(c, _)| c)
            .unwrap_or(input[0].0);
        out.push((base.shift_hue_hsl(150.0), 100_000.0));
        out.push((base, 50_000.0));
        out.push((base.shift_hue_hsl(-60.0), 25_000.0));
    }
    out
}

/// Noctalia `scoreMuted`: pure pixel count without chroma filtering.
fn score_muted(input: &[(Rgb, f32)]) -> Vec<(Rgb, f32)> {
    input.to_vec()
}

fn find_error_color(palette: &[Rgb]) -> Rgb {
    for &c in palette {
        let (h, s, l) = c.to_hsl();
        if (h <= 30.0 || h >= 330.0) && s > 0.40 && l > 0.30 && l < 0.70 {
            return c;
        }
    }
    Rgb::new(0xfd, 0x46, 0x63)
}

/// Ensures `fg` meets `min_contrast` against `bg` by stepping HSL lightness in `dir`
/// (`+1.0` lighter, `-1.0` darker, or auto-selected based on `bg` luminance).
fn ensure_contrast_hsl(fg: Rgb, bg: Rgb, min_contrast: f32, dir: i8) -> Rgb {
    if fg.contrast_ratio(bg) >= min_contrast {
        return fg;
    }
    let (h, s, mut l) = fg.to_hsl();
    let step = if dir > 0 {
        0.025
    } else if dir < 0 {
        -0.025
    } else if bg.relative_luminance() < 0.25 {
        0.025
    } else {
        -0.025
    };

    for _ in 0..38 {
        l = (l + step).clamp(0.02, 0.98);
        let cand = Rgb::from_hsl(h, s, l);
        if cand.contrast_ratio(bg) >= min_contrast {
            return cand;
        }
    }
    Rgb::from_hsl(h, s, l)
}

fn build_noctalia_custom_roles(
    palette: &[Rgb],
    scheme: SchemeType,
    is_dark: bool,
) -> ColorRoles {
    let primary_seed = palette.first().copied().unwrap_or(Rgb::new(0x5d, 0x65, 0xf5));
    let (primary_h, _, _) = primary_seed.to_hsl();

    let (secondary_seed, tertiary_seed) = if scheme == SchemeType::Muted {
        (
            primary_seed.shift_hue_hsl(15.0),
            primary_seed.shift_hue_hsl(30.0),
        )
    } else {
        let mut sec = primary_seed.shift_hue_hsl(30.0);
        if let Some(&c1) = palette.get(1) {
            let (sh, _, _) = c1.to_hsl();
            if hue_distance_deg(primary_h, sh) > 30.0 {
                sec = c1;
            }
        }
        let (sec_h, _, _) = sec.to_hsl();
        let mut ter = primary_seed.shift_hue_hsl(60.0);
        if let Some(&c2) = palette.get(2) {
            let (th, _, _) = c2.to_hsl();
            if hue_distance_deg(primary_h, th) > 30.0 && hue_distance_deg(sec_h, th) > 30.0 {
                ter = c2;
            }
        }
        (sec, ter)
    };

    let error_raw = find_error_color(palette);
    let (ph, ps, pl) = primary_seed.to_hsl();
    let (sh, ss, sl) = secondary_seed.to_hsl();
    let (th, ts, tl) = tertiary_seed.to_hsl();

    // Shift cyan slightly toward blue for calmer dark surfaces (exact Noctalia heuristic)
    let surf_hue = if (160.0..=200.0).contains(&ph) {
        (ph + 10.0).rem_euclid(360.0)
    } else {
        ph
    };
    let hue_band_sat_cap = if !(60.0..=300.0).contains(&surf_hue) {
        0.24
    } else if surf_hue < 120.0 {
        0.28
    } else {
        0.38
    };

    let (primary_adj, secondary_adj, tertiary_adj, surf_s_dark, surf_s_light) = match scheme {
        SchemeType::Vibrant => {
            if is_dark {
                (
                    Rgb::from_hsl(ph, ps.max(0.82), pl.clamp(0.64, 0.75)),
                    Rgb::from_hsl(sh, ss.max(0.70), sl.clamp(0.60, 0.73)),
                    Rgb::from_hsl(th, ts.max(0.62), tl.clamp(0.60, 0.73)),
                    ps.min(hue_band_sat_cap).max(0.18),
                    ps.min(0.28).max(0.14),
                )
            } else {
                (
                    Rgb::from_hsl(ph, ps.max(0.78), pl.clamp(0.32, 0.46)),
                    Rgb::from_hsl(sh, ss.max(0.66), sl.clamp(0.28, 0.42)),
                    Rgb::from_hsl(th, ts.max(0.58), tl.clamp(0.26, 0.39)),
                    0.0,
                    ps.min(0.28).max(0.14),
                )
            }
        }
        SchemeType::Faithful | SchemeType::Dysfunctional => {
            if is_dark {
                (
                    Rgb::from_hsl(ph, ps.clamp(0.58, 0.80), pl.clamp(0.66, 0.76)),
                    Rgb::from_hsl(sh, ss.clamp(0.48, 0.70), sl.clamp(0.62, 0.74)),
                    Rgb::from_hsl(th, ts.clamp(0.45, 0.65), tl.clamp(0.62, 0.74)),
                    ps.min(hue_band_sat_cap * 0.72),
                    ps.min(0.20),
                )
            } else {
                (
                    Rgb::from_hsl(ph, ps.clamp(0.58, 0.80), pl.clamp(0.30, 0.44)),
                    Rgb::from_hsl(sh, ss.clamp(0.48, 0.70), sl.clamp(0.26, 0.40)),
                    Rgb::from_hsl(th, ts.clamp(0.45, 0.65), tl.clamp(0.24, 0.38)),
                    0.0,
                    ps.min(0.20),
                )
            }
        }
        SchemeType::Soft => {
            if is_dark {
                (
                    Rgb::from_hsl(ph, ps.clamp(0.30, 0.52), pl.clamp(0.68, 0.78)),
                    Rgb::from_hsl(sh, ss.clamp(0.24, 0.44), sl.clamp(0.64, 0.75)),
                    Rgb::from_hsl(th, ts.clamp(0.20, 0.38), tl.clamp(0.64, 0.75)),
                    ps.min(0.16),
                    ps.min(0.14),
                )
            } else {
                (
                    Rgb::from_hsl(ph, ps.clamp(0.30, 0.52), pl.clamp(0.32, 0.45)),
                    Rgb::from_hsl(sh, ss.clamp(0.24, 0.44), sl.clamp(0.28, 0.41)),
                    Rgb::from_hsl(th, ts.clamp(0.20, 0.38), tl.clamp(0.26, 0.38)),
                    0.0,
                    ps.min(0.14),
                )
            }
        }
        SchemeType::Muted => {
            if is_dark {
                (
                    Rgb::from_hsl(ph, ps.min(0.15), pl.clamp(0.66, 0.76)),
                    Rgb::from_hsl(sh, ss.min(0.12), sl.clamp(0.62, 0.72)),
                    Rgb::from_hsl(th, ts.min(0.10), tl.clamp(0.62, 0.72)),
                    0.08,
                    0.07,
                )
            } else {
                (
                    Rgb::from_hsl(ph, ps.min(0.15), pl.clamp(0.30, 0.44)),
                    Rgb::from_hsl(sh, ss.min(0.12), sl.clamp(0.26, 0.40)),
                    Rgb::from_hsl(th, ts.min(0.10), tl.clamp(0.24, 0.36)),
                    0.0,
                    0.07,
                )
            }
        }
        _ => unreachable!(),
    };

    let (surface, surface_variant, on_surface, on_surface_variant, outline, fg_hint) = if is_dark {
        let surf_l = if scheme == SchemeType::Soft { 0.12 } else { 0.105 };
        let var_l = if scheme == SchemeType::Soft { 0.17 } else { 0.155 };
        let s = Rgb::from_hsl(surf_hue, surf_s_dark, surf_l);
        let sv = Rgb::from_hsl(surf_hue, (surf_s_dark * 1.12).min(0.42), var_l);
        let text_s = if scheme == SchemeType::Muted { 0.03 } else { 0.06 };
        let on_s = ensure_contrast_hsl(Rgb::from_hsl(surf_hue, text_s, 0.93), s, 7.0, 1);
        let on_sv = ensure_contrast_hsl(Rgb::from_hsl(surf_hue, text_s, 0.72), sv, 4.5, 1);
        let out = ensure_contrast_hsl(
            Rgb::from_hsl(surf_hue, (surf_s_dark * 0.75).max(0.05), 0.34),
            s,
            3.0,
            1,
        );
        (s, sv, on_s, on_sv, out, Rgb::from_hsl(ph, 0.18, 0.11))
    } else {
        let surf_l = if scheme == SchemeType::Soft { 0.94 } else { 0.95 };
        let var_l = if scheme == SchemeType::Soft { 0.87 } else { 0.88 };
        let s = Rgb::from_hsl(surf_hue, surf_s_light, surf_l);
        let sv = Rgb::from_hsl(surf_hue, (surf_s_light * 1.15).min(0.32), var_l);
        let text_s = if scheme == SchemeType::Muted { 0.03 } else { 0.06 };
        let on_s = ensure_contrast_hsl(Rgb::from_hsl(surf_hue, text_s, 0.11), s, 7.0, -1);
        let on_sv = ensure_contrast_hsl(Rgb::from_hsl(surf_hue, text_s, 0.34), sv, 4.5, -1);
        let out = ensure_contrast_hsl(
            Rgb::from_hsl(surf_hue, (surf_s_light * 0.9).max(0.06), 0.62),
            s,
            3.0,
            -1,
        );
        (s, sv, on_s, on_sv, out, Rgb::from_hsl(ph, 0.10, 0.98))
    };

    let dir = if is_dark { 1 } else { -1 };
    let primary = ensure_contrast_hsl(primary_adj, surface, 4.5, dir);
    let secondary = ensure_contrast_hsl(secondary_adj, surface, 4.5, dir);
    let tertiary = ensure_contrast_hsl(tertiary_adj, surface, 4.5, dir);
    let error = ensure_contrast_hsl(error_raw, surface, 4.5, dir);

    let on_primary = ensure_contrast_hsl(fg_hint, primary, 4.5, -dir);
    let on_secondary = ensure_contrast_hsl(fg_hint, secondary, 4.5, -dir);
    let on_tertiary = ensure_contrast_hsl(fg_hint, tertiary, 4.5, -dir);
    let on_error = ensure_contrast_hsl(fg_hint, error, 4.5, -dir);

    ColorRoles {
        primary: primary.to_hex(),
        on_primary: on_primary.to_hex(),
        secondary: secondary.to_hex(),
        on_secondary: on_secondary.to_hex(),
        tertiary: tertiary.to_hex(),
        on_tertiary: on_tertiary.to_hex(),
        error: error.to_hex(),
        on_error: on_error.to_hex(),
        surface: surface.to_hex(),
        on_surface: on_surface.to_hex(),
        surface_variant: surface_variant.to_hex(),
        on_surface_variant: on_surface_variant.to_hex(),
        outline: outline.to_hex(),
        hover: tertiary.to_hex(),
        on_hover: on_tertiary.to_hex(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::palette::PaletteRegistry;
    use crate::wallpaper::{ExtractedColor, WallpaperCluster};
    use std::path::PathBuf;

    fn sample_analysis() -> WallpaperAnalysis {
        let blue = Rgb::from_hex("#3584e4").unwrap();
        let orange = Rgb::from_hex("#e66100").unwrap();
        let bg = Rgb::from_hex("#1a1b26").unwrap();
        WallpaperAnalysis {
            path: PathBuf::from("test.png"),
            dominant_colors: vec![
                ExtractedColor { rgb: blue, weight: 0.45 },
                ExtractedColor { rgb: bg, weight: 0.40 },
                ExtractedColor { rgb: orange, weight: 0.15 },
            ],
            clusters: vec![
                WallpaperCluster { centroid: bg, representative: bg, weight: 0.40 },
                WallpaperCluster { centroid: blue, representative: blue, weight: 0.45 },
                WallpaperCluster { centroid: orange, representative: orange, weight: 0.15 },
            ],
            primary_accent: blue,
            secondary_accent: orange,
            surface_tone: bg,
            is_dark: true,
        }
    }

    #[test]
    fn matches_blue_wallpaper_to_blue_accent_theme() {
        let reg = PaletteRegistry::load_all();
        let blue = Rgb::from_hex("#3584e4").unwrap();
        let bg = Rgb::from_hex("#1a1b26").unwrap();
        let analysis = WallpaperAnalysis {
            path: PathBuf::from("test.png"),
            dominant_colors: vec![
                ExtractedColor { rgb: blue, weight: 0.5 },
                ExtractedColor { rgb: bg, weight: 0.5 },
            ],
            clusters: vec![
                WallpaperCluster { centroid: blue, representative: blue, weight: 0.5 },
                WallpaperCluster { centroid: bg, representative: bg, weight: 0.5 },
            ],
            primary_accent: blue,
            secondary_accent: Rgb::from_hex("#7aa2f7").unwrap(),
            surface_tone: bg,
            is_dark: true,
        };

        let ranked = rank_palettes(reg.all(), &analysis, ThemeVariant::Dark, SourceFilter::Official);
        assert!(!ranked.is_empty());
        assert_eq!(ranked[0].palette.name, "Tokyo-Night");
    }

    #[test]
    fn generates_distinct_wcag_compliant_scheme_types() {
        let analysis = sample_analysis();

        for &scheme in SchemeType::ALL {
            let pal = generate_wallpaper_palette(&analysis, scheme);
            for roles in [&pal.dark, &pal.light] {
                let ratio = roles.primary_rgb().contrast_ratio(roles.surface_rgb());
                assert!(
                    ratio >= 4.4,
                    "Scheme {:?} primary/surface contrast too low: {ratio:.2}",
                    scheme
                );
                let on_ratio = roles
                    .primary_rgb()
                    .contrast_ratio(Rgb::from_hex(&roles.on_primary).unwrap());
                assert!(
                    on_ratio >= 4.4,
                    "Scheme {:?} primary/on_primary contrast too low: {on_ratio:.2}",
                    scheme
                );
            }
        }

        // Monochrome must be strictly achromatic (#ffffff dark primary / #000000 light primary)
        let mono = generate_wallpaper_palette(&analysis, SchemeType::Monochrome);
        assert_eq!(mono.dark.primary, "#ffffff");
        assert_eq!(mono.light.primary, "#000000");

        // Rainbow surface must be pure neutral gray (chroma == 0)
        let rainbow = generate_wallpaper_palette(&analysis, SchemeType::Rainbow);
        let rb_surf = rainbow.dark.surface_rgb();
        assert!((rb_surf.r as i16 - rb_surf.g as i16).abs() <= 1);
        assert!((rb_surf.g as i16 - rb_surf.b as i16).abs() <= 1);

        // Vibrant must have higher chroma than Soft and Muted
        let vibrant = generate_wallpaper_palette(&analysis, SchemeType::Vibrant);
        let soft = generate_wallpaper_palette(&analysis, SchemeType::Soft);
        let muted = generate_wallpaper_palette(&analysis, SchemeType::Muted);
        assert!(vibrant.dark.primary_rgb().to_oklch().c > soft.dark.primary_rgb().to_oklch().c);
        assert!(soft.dark.primary_rgb().to_oklch().c > muted.dark.primary_rgb().to_oklch().c);

        // Dysfunctional should promote the contrasting orange cluster over dominant blue
        let dys = generate_wallpaper_palette(&analysis, SchemeType::Dysfunctional);
        let faithful = generate_wallpaper_palette(&analysis, SchemeType::Faithful);
        assert!(
            hue_distance_deg(
                dys.dark.primary_rgb().to_oklch().h,
                faithful.dark.primary_rgb().to_oklch().h
            ) >= 45.0
        );
    }

    #[test]
    fn small_bright_red_accent_does_not_hijack_dominant_blue_or_green_schemes() {
        let slate_teal = Rgb::from_hex("#234952").unwrap(); // moody dominant teal (C ~ 0.04)
        let dark_teal = Rgb::from_hex("#142b30").unwrap();  // 45% background teal (C ~ 0.025)
        let bright_red = Rgb::from_hex("#e02020").unwrap(); // tiny 4% vivid red speck (C ~ 0.23)

        let analysis = WallpaperAnalysis {
            path: PathBuf::from("teal_with_red_dot.png"),
            dominant_colors: vec![
                ExtractedColor { rgb: dark_teal, weight: 0.48 },
                ExtractedColor { rgb: slate_teal, weight: 0.48 },
                ExtractedColor { rgb: bright_red, weight: 0.04 },
            ],
            clusters: vec![
                WallpaperCluster { centroid: dark_teal, representative: dark_teal, weight: 0.48 },
                WallpaperCluster { centroid: slate_teal, representative: slate_teal, weight: 0.48 },
                WallpaperCluster { centroid: bright_red, representative: bright_red, weight: 0.04 },
            ],
            primary_accent: slate_teal,
            secondary_accent: bright_red,
            surface_tone: dark_teal,
            is_dark: true,
        };

        let teal_hue = slate_teal.to_oklch().h;
        for scheme in [
            SchemeType::TonalSpot,
            SchemeType::Content,
            SchemeType::Rainbow,
            SchemeType::Vibrant,
            SchemeType::Faithful,
            SchemeType::Soft,
            SchemeType::Muted,
        ] {
            let pal = generate_wallpaper_palette(&analysis, scheme);
            let p_hue = pal.dark.primary_rgb().to_oklch().h;
            assert!(
                hue_distance_deg(p_hue, teal_hue) < 35.0,
                "Scheme {:?} was hijacked away from dominant teal ({:.0}°) to {:.0}° ({})",
                scheme,
                teal_hue,
                p_hue,
                pal.dark.primary
            );
        }
    }
}
