use crate::color::{hue_distance_deg, Rgb};
use crate::config::{AppConfig, AppearanceMode, ThemeVariant, APP_ID, APP_NAME};
use crate::desktop::{self, DesktopEnv, DesktopKind};
use crate::palette::{ColorRoles, Palette};
use crate::templates::{apply_enabled_templates, TemplateRegistry};
use anyhow::{anyhow, Context, Result};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const THEME_CSS_FILENAME: &str = "kroma.css";
const IMPORT_LINE: &str = "@import url(\"kroma.css\");";
const SHELL_THEME_NAME: &str = "Kroma";
const SERVICE_NAME: &str = "kroma-watcher.service";

const DESKTOP_ENTRY: &str = include_str!("../assets/kroma.desktop");
const APP_ICON_SVG: &str = include_str!("../assets/kroma.svg");
const APP_ICON_128_PNG: &[u8] = include_bytes!("../assets/kroma-128.png");
const APP_ICON_256_PNG: &[u8] = include_bytes!("../assets/kroma-256.png");

#[derive(Debug, Clone)]
pub struct ApplySummary {
    pub theme_name: String,
    pub variant: ThemeVariant,
    pub gnome_accent: &'static str,
    pub templates_applied: Vec<String>,
    pub template_errors: Vec<(String, String)>,
}

pub fn resolve_variant(config: &AppConfig, wallpaper_is_dark: Option<bool>) -> ThemeVariant {
    match config.appearance_mode {
        AppearanceMode::Dark => ThemeVariant::Dark,
        AppearanceMode::Light => ThemeVariant::Light,
        AppearanceMode::Auto => {
            if config.detect_mode_from_wallpaper {
                if let Some(is_dark) = wallpaper_is_dark {
                    return if is_dark {
                        ThemeVariant::Dark
                    } else {
                        ThemeVariant::Light
                    };
                }
            }
            if desktop::current_system_prefers_dark() {
                ThemeVariant::Dark
            } else {
                ThemeVariant::Light
            }
        }
    }
}

/// Applies a palette universally across Linux desktops & window managers:
/// - GTK4 / Libadwaita (`kroma.css` + `settings.ini`)
/// - GTK3 (`kroma.css` + `settings.ini`)
/// - DE native settings (GNOME/Portal `gsettings`, KDE `plasma-apply-colorscheme`, XFCE `xfconf-query`, Cinnamon/MATE `gsettings`)
/// - Optional GNOME Shell `Kroma` user theme (only on GNOME)
/// - All enabled official & community `kroma.*` application & compositor templates
pub fn apply_palette(
    palette: &Palette,
    variant: ThemeVariant,
    wallpaper_path: Option<&Path>,
    config: &AppConfig,
) -> Result<ApplySummary> {
    let roles = palette.roles(variant);
    let de = DesktopEnv::detect();
    let is_dark = variant == ThemeVariant::Dark;
    let desired_gtk_theme = if is_dark { "adw-gtk3-dark" } else { "adw-gtk3" };
    let has_adw_gtk3 = theme_exists(desired_gtk_theme);

    if config.apply_gtk4 {
        let dir = dirs::config_dir()
            .ok_or_else(|| anyhow!("Could not determine XDG config directory"))?
            .join("gtk-4.0");
        write_gtk_files(&dir, &render_gtk4_css(palette, variant, roles))?;
        let _ = update_gtk_settings_ini(&dir.join("settings.ini"), is_dark, None);
    }

    if config.apply_gtk3 {
        let dir = dirs::config_dir()
            .ok_or_else(|| anyhow!("Could not determine XDG config directory"))?
            .join("gtk-3.0");
        write_gtk_files(&dir, &render_gtk3_css(palette, variant, roles))?;
        let _ = update_gtk_settings_ini(
            &dir.join("settings.ini"),
            is_dark,
            has_adw_gtk3.then_some(desired_gtk_theme),
        );

        if has_adw_gtk3 {
            let _ = gsettings_set("org.gnome.desktop.interface", "gtk-theme", desired_gtk_theme);
            if de.kind == DesktopKind::Cinnamon {
                let _ = gsettings_set("org.cinnamon.desktop.interface", "gtk-theme", desired_gtk_theme);
            } else if de.kind == DesktopKind::Mate {
                let _ = gsettings_set("org.mate.interface", "gtk-theme", desired_gtk_theme);
            } else if de.kind == DesktopKind::Xfce && desktop::has_bin("xfconf-query") {
                let _ = Command::new("xfconf-query")
                    .args(["-c", "xsettings", "-p", "/Net/ThemeName", "-s", desired_gtk_theme])
                    .status();
            }
        }
    }

    // XDG Desktop Portal / GNOME color-scheme (works on GNOME AND xdg-desktop-portal-gtk on Hyprland/Sway/Niri/i3!)
    let scheme_val = if is_dark { "prefer-dark" } else { "default" };
    let _ = gsettings_set("org.gnome.desktop.interface", "color-scheme", scheme_val);

    let gnome_accent = closest_gnome_accent(roles.primary_rgb());
    if config.apply_gnome_accent && de.is_gnome_family() {
        let _ = gsettings_set("org.gnome.desktop.interface", "accent-color", gnome_accent);
    }

    if config.apply_gnome_shell && de.is_gnome_family() {
        if write_gnome_shell_theme(palette, variant, roles).is_ok() {
            let _ = set_gnome_shell_user_theme(SHELL_THEME_NAME);
        }
    }

    // Reuse cached process-wide TemplateRegistry (zero re-decompression)
    let tpl_report = apply_enabled_templates(
        TemplateRegistry::global(),
        palette,
        variant,
        wallpaper_path,
        config,
    );

    // On KDE Plasma, activate Kroma color scheme live if the kcolorscheme template was applied
    if de.is_kde()
        && config.is_template_enabled("kcolorscheme")
        && desktop::has_bin("plasma-apply-colorscheme")
    {
        let _ = Command::new("plasma-apply-colorscheme")
            .arg("kroma")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    }

    Ok(ApplySummary {
        theme_name: palette.name.clone(),
        variant,
        gnome_accent,
        templates_applied: tpl_report.applied,
        template_errors: tpl_report.errors,
    })
}

/// Removes Kroma's generated CSS (`kroma.css`, legacy `noctalia.css`, extensions) and `@import`
/// directive from a single GTK config directory (`"gtk-4.0"` or `"gtk-3.0"`).
/// Returns the number of theme files/directories removed.
pub fn reset_gtk_theme_dir(sub: &str) -> usize {
    let mut removed = 0;
    if let Some(cfg_dir) = dirs::config_dir() {
        let dir = cfg_dir.join(sub);
        for fname in [THEME_CSS_FILENAME, "noctalia.css", "kroma-extensions.css"] {
            let p = dir.join(fname);
            if p.exists() || p.symlink_metadata().is_ok() {
                if fs::remove_file(&p).is_ok() {
                    removed += 1;
                }
            }
        }
        let ext_dir = dir.join("kroma-extensions");
        if ext_dir.exists() && fs::remove_dir_all(&ext_dir).is_ok() {
            removed += 1;
        }
        let gtk_css = dir.join("gtk.css");
        if let Ok(content) = fs::read_to_string(&gtk_css) {
            let cleaned: Vec<&str> = content
                .lines()
                .filter(|l| !l.contains(THEME_CSS_FILENAME) && !l.contains("noctalia.css"))
                .collect();
            let new_content = cleaned.join("\n").trim().to_string();
            if new_content.is_empty() {
                if fs::remove_file(&gtk_css).is_ok() {
                    removed += 1;
                }
            } else {
                let _ = fs::write(&gtk_css, format!("{new_content}\n"));
            }
        }
    }
    removed
}

/// Restores default GNOME / Adwaita styling by removing `kroma.css` (and any legacy `noctalia.css`) overrides.
pub fn reset_gnome_theme() -> Result<()> {
    let _ = reset_gtk_theme_dir("gtk-4.0");
    let _ = reset_gtk_theme_dir("gtk-3.0");
    let _ = gsettings_set("org.gnome.desktop.interface", "accent-color", "blue");
    let _ = disable_gnome_shell_theme();

    Ok(())
}

/// Resets the GNOME Shell User Theme back to default and removes Kroma's generated shell CSS.
/// Returns the number of Kroma shell theme directories removed.
pub fn disable_gnome_shell_theme() -> usize {
    let mut removed = 0;
    let _ = set_gnome_shell_user_theme("");
    if let Some(data_dir) = dirs::data_local_dir() {
        let kroma_dir = data_dir.join("themes").join(SHELL_THEME_NAME);
        if kroma_dir.exists() && fs::remove_dir_all(&kroma_dir).is_ok() {
            removed += 1;
        }
    }
    if let Some(home) = dirs::home_dir() {
        let legacy_dir = home.join(".themes").join(SHELL_THEME_NAME);
        if legacy_dir.exists() && fs::remove_dir_all(&legacy_dir).is_ok() {
            removed += 1;
        }
    }
    removed
}

/// Returns true if GNOME Shell's `User Themes` extension (system or per-user) is installed.
pub fn is_user_theme_extension_installed() -> bool {
    find_user_theme_schema_dir().is_some()
        || has_gsettings_schema("org.gnome.shell.extensions.user-theme")
}

pub fn set_desktop_wallpaper(path: &Path) -> Result<String> {
    desktop::set_wallpaper(path)
}

/// Non-destructively updates `[Settings]` keys inside `~/.config/gtk-{3,4}.0/settings.ini`
/// so GTK apps honor Dark/Light mode & theme name on any WM (Hyprland, Sway, Niri, i3, KDE, etc.).
pub fn update_gtk_settings_ini(
    path: &Path,
    prefer_dark: bool,
    gtk_theme: Option<&str>,
) -> Result<()> {
    let existing = fs::read_to_string(path).unwrap_or_default();
    let mut lines: Vec<String> = existing.lines().map(str::to_string).collect();

    if !lines.iter().any(|l| l.trim() == "[Settings]") {
        lines.insert(0, "[Settings]".to_string());
    }

    set_ini_key(
        &mut lines,
        "gtk-application-prefer-dark-theme",
        if prefer_dark { "1" } else { "0" },
    );
    if let Some(theme) = gtk_theme {
        set_ini_key(&mut lines, "gtk-theme-name", theme);
    }

    fs::write(path, format!("{}\n", lines.join("\n")))?;
    Ok(())
}

pub fn set_ini_key(lines: &mut Vec<String>, key: &str, value: &str) {
    let entry = format!("{key}={value}");
    for line in lines.iter_mut() {
        let trimmed = line.trim();
        if let Some((k, _)) = trimmed.split_once('=') {
            if k.trim().eq_ignore_ascii_case(key) {
                *line = entry;
                return;
            }
        }
    }
    lines.push(entry);
}

pub fn closest_gnome_accent(color: Rgb) -> &'static str {
    const GNOME_ACCENTS: &[(&str, Rgb)] = &[
        ("blue", Rgb::new(0x35, 0x84, 0xe4)),
        ("teal", Rgb::new(0x21, 0x90, 0xa4)),
        ("green", Rgb::new(0x3a, 0x94, 0x4a)),
        ("yellow", Rgb::new(0xc8, 0x88, 0x00)),
        ("orange", Rgb::new(0xed, 0x5b, 0x00)),
        ("red", Rgb::new(0xe6, 0x2d, 0x42)),
        ("pink", Rgb::new(0xd5, 0x61, 0x99)),
        ("purple", Rgb::new(0x91, 0x41, 0xac)),
        ("slate", Rgb::new(0x6f, 0x83, 0x96)),
    ];

    let lch = color.to_oklch();
    if lch.c < 0.032 {
        return "slate";
    }
    let target_lab = color.to_oklab();

    GNOME_ACCENTS
        .iter()
        .filter(|(name, _)| *name != "slate")
        .min_by(|(_, a), (_, b)| {
            let score = |candidate: Rgb| {
                let c_lch = candidate.to_oklch();
                let hue_d = hue_distance_deg(lch.h, c_lch.h) / 180.0;
                let lab_d = target_lab.distance(candidate.to_oklab());
                hue_d * 0.80 + lab_d * 0.20
            };
            score(*a)
                .partial_cmp(&score(*b))
                .unwrap_or(std::cmp::Ordering::Equal)
        })
        .map(|(name, _)| *name)
        .unwrap_or("blue")
}

/// Renders GTK4 + Libadwaita 1.6+ CSS (`kroma.css`).
pub fn render_gtk4_css(palette: &Palette, variant: ThemeVariant, roles: &ColorRoles) -> String {
    let sec_container = roles.secondary_container_rgb();
    let on_sec_container = sec_container.best_on_color();
    let ter_container = roles.tertiary_container_rgb();
    let on_ter_container = ter_container.best_on_color();
    let mode_label = match variant {
        ThemeVariant::Dark => "dark",
        ThemeVariant::Light => "light",
    };

    format!(
        r#"/*
 * GTK4 & Libadwaita Colors — {name} ({mode_label})
 * Generated by {app} (Adaptive GNOME Theme Switcher)
 */

@define-color accent_color {primary};
@define-color accent_bg_color {primary};
@define-color accent_fg_color {on_primary};

@define-color destructive_bg_color {error};
@define-color destructive_fg_color {on_error};

@define-color error_bg_color {error};
@define-color error_fg_color {on_error};

@define-color window_bg_color {surface};
@define-color window_fg_color {on_surface};

@define-color view_bg_color {surface};
@define-color view_fg_color {on_surface};

@define-color headerbar_bg_color {surface};
@define-color headerbar_fg_color {on_surface};
@define-color headerbar_backdrop_color @window_bg_color;

@define-color popover_bg_color {surface_variant};
@define-color popover_fg_color {on_surface};

@define-color card_bg_color {surface_variant};
@define-color card_fg_color {on_surface};

@define-color dialog_bg_color {surface};
@define-color dialog_fg_color {on_surface};

@define-color overview_bg_color {surface_variant};
@define-color overview_fg_color {on_surface};

@define-color sidebar_bg_color {surface_variant};
@define-color sidebar_fg_color {on_surface};
@define-color sidebar_backdrop_color @window_bg_color;
@define-color sidebar_border_color @window_bg_color;

@define-color secondary_sidebar_bg_color {surface};
@define-color secondary_sidebar_fg_color {on_surface};

@define-color theme_selected_bg_color @accent_bg_color;
@define-color theme_selected_fg_color @accent_fg_color;

@define-color theme_unfocused_fg_color @window_fg_color;
@define-color theme_unfocused_text_color @view_fg_color;
@define-color theme_unfocused_bg_color @window_bg_color;
@define-color theme_unfocused_base_color @window_bg_color;
@define-color theme_unfocused_selected_bg_color @accent_bg_color;
@define-color theme_unfocused_selected_fg_color @accent_fg_color;

:root {{
    --accent-color: {primary};
    --accent-bg-color: {primary};
    --accent-fg-color: {on_primary};
    --accent-standalone-color: {primary};

    --destructive-bg-color: {error};
    --destructive-fg-color: {on_error};

    --error-bg-color: {error};
    --error-fg-color: {on_error};
    --error-color: {error};

    --window-bg-color: {surface};
    --window-fg-color: {on_surface};

    --view-bg-color: {surface};
    --view-fg-color: {on_surface};

    --headerbar-bg-color: {surface};
    --headerbar-fg-color: {on_surface};
    --headerbar-backdrop-color: {surface};

    --popover-bg-color: {surface_variant};
    --popover-fg-color: {on_surface};

    --card-bg-color: {surface_variant};
    --card-fg-color: {on_surface};

    --dialog-bg-color: {surface};
    --dialog-fg-color: {on_surface};

    --overview-bg-color: {surface_variant};
    --overview-fg-color: {on_surface};

    --sidebar-bg-color: {surface_variant};
    --sidebar-fg-color: {on_surface};
    --sidebar-backdrop-color: {surface};
    --sidebar-border-color: {outline};

    --secondary-sidebar-bg-color: {surface};
    --secondary-sidebar-fg-color: {on_surface};

    --warning-bg-color: {ter_container};
    --warning-fg-color: {on_ter_container};
    --warning-color: {tertiary};

    --success-color: {secondary};
    --success-bg-color: {sec_container};
    --success-fg-color: {on_sec_container};

    --shade-color: rgba(0, 0, 0, 0.36);
}}
"#,
        app = APP_NAME,
        name = palette.name,
        primary = roles.primary,
        on_primary = roles.on_primary,
        secondary = roles.secondary,
        tertiary = roles.tertiary,
        error = roles.error,
        on_error = roles.on_error,
        surface = roles.surface,
        on_surface = roles.on_surface,
        surface_variant = roles.surface_variant,
        outline = roles.outline,
        sec_container = sec_container.to_hex(),
        on_sec_container = on_sec_container.to_hex(),
        ter_container = ter_container.to_hex(),
        on_ter_container = on_ter_container.to_hex(),
    )
}

/// Renders GTK3 CSS (`kroma.css`).
pub fn render_gtk3_css(palette: &Palette, variant: ThemeVariant, roles: &ColorRoles) -> String {
    let mode_label = match variant {
        ThemeVariant::Dark => "dark",
        ThemeVariant::Light => "light",
    };

    format!(
        r#"/*
 * GTK3 Colors — {name} ({mode_label})
 * Generated by {app} (Adaptive GNOME Theme Switcher)
 */

@define-color accent_color {primary};
@define-color accent_bg_color {primary};
@define-color accent_fg_color {on_primary};

@define-color destructive_bg_color {error};
@define-color destructive_fg_color {on_error};

@define-color error_bg_color {error};
@define-color error_fg_color {on_error};

@define-color window_bg_color {surface};
@define-color window_fg_color {on_surface};

@define-color view_bg_color {surface};
@define-color view_fg_color {on_surface};

@define-color headerbar_bg_color {surface_variant};
@define-color headerbar_fg_color {on_surface};
@define-color headerbar_backdrop_color @window_bg_color;

@define-color popover_bg_color {surface_variant};
@define-color popover_fg_color {on_surface};

@define-color card_bg_color {surface_variant};
@define-color card_fg_color {on_surface};

@define-color dialog_bg_color {surface};
@define-color dialog_fg_color {on_surface};

@define-color overview_bg_color {surface_variant};
@define-color overview_fg_color {on_surface};

@define-color sidebar_bg_color {surface_variant};
@define-color sidebar_fg_color {on_surface};
@define-color sidebar_backdrop_color @window_bg_color;
@define-color sidebar_border_color @window_bg_color;

@define-color secondary_sidebar_bg_color {surface};
@define-color secondary_sidebar_fg_color {on_surface};

@define-color theme_bg_color @window_bg_color;
@define-color theme_fg_color @window_fg_color;
@define-color theme_base_color @view_bg_color;
@define-color theme_text_color @view_fg_color;
@define-color theme_selected_bg_color @accent_bg_color;
@define-color theme_selected_fg_color @accent_fg_color;

@define-color theme_unfocused_fg_color @window_fg_color;
@define-color theme_unfocused_text_color @view_fg_color;
@define-color theme_unfocused_bg_color @window_bg_color;
@define-color theme_unfocused_base_color @window_bg_color;
@define-color theme_unfocused_selected_bg_color @accent_bg_color;
@define-color theme_unfocused_selected_fg_color @accent_fg_color;
"#,
        app = APP_NAME,
        name = palette.name,
        primary = roles.primary,
        on_primary = roles.on_primary,
        error = roles.error,
        on_error = roles.on_error,
        surface = roles.surface,
        on_surface = roles.on_surface,
        surface_variant = roles.surface_variant,
    )
}

fn write_gtk_files(dir: &Path, kroma_css: &str) -> Result<()> {
    fs::create_dir_all(dir)?;
    fs::write(dir.join(THEME_CSS_FILENAME), kroma_css)?;

    // Clean up legacy noctalia.css file if present so imports don't conflict
    let legacy = dir.join("noctalia.css");
    if legacy.exists() {
        let _ = fs::remove_file(&legacy);
    }

    let gtk_css_path = dir.join("gtk.css");
    let existing = fs::read_to_string(&gtk_css_path).unwrap_or_default();
    let cleaned_lines: Vec<&str> = existing
        .lines()
        .filter(|l| !l.contains("noctalia.css") && !l.contains(THEME_CSS_FILENAME))
        .collect();
    let remainder = cleaned_lines.join("\n").trim().to_string();
    let updated = if remainder.is_empty() {
        format!("{IMPORT_LINE}\n")
    } else {
        format!("{IMPORT_LINE}\n\n{remainder}\n")
    };
    if updated != existing {
        fs::write(&gtk_css_path, updated)?;
    }
    Ok(())
}

/// Renders a complete, GNOME 46–51 compatible `gnome-shell.css` layered cleanly on top of
/// GNOME Shell's built-in `gnome-shell-dark.css` or `gnome-shell-light.css` gresource.
pub fn render_gnome_shell_css(
    palette: &Palette,
    variant: ThemeVariant,
    roles: &ColorRoles,
) -> String {
    let is_dark = variant == ThemeVariant::Dark;
    let base_import = if is_dark {
        "resource:///org/gnome/shell/theme/gnome-shell-dark.css"
    } else {
        "resource:///org/gnome/shell/theme/gnome-shell-light.css"
    };
    let mode_label = if is_dark { "dark" } else { "light" };

    let surf = roles.surface_rgb();
    let surf_var = roles.surface_variant_rgb();
    let on_surf = Rgb::from_hex(&roles.on_surface).unwrap_or_else(|_| surf.best_on_color());
    let on_surf_var =
        Rgb::from_hex(&roles.on_surface_variant).unwrap_or_else(|_| on_surf.mix(surf, 0.30));
    let prim = roles.primary_rgb();
    let sec = roles.secondary_rgb();
    let ter = roles.tertiary_rgb();
    let err = Rgb::from_hex(&roles.error).unwrap_or(Rgb::new(237, 130, 150));
    let outline = Rgb::from_hex(&roles.outline).unwrap_or_else(|_| surf_var.mix(on_surf, 0.25));

    let black = Rgb::new(0, 0, 0);
    let white = Rgb::new(255, 255, 255);

    let overview_bg = if is_dark {
        surf.mix(black, 0.22).to_hex()
    } else {
        surf.mix(on_surf, 0.06).to_hex()
    };
    let surf_high = if is_dark {
        surf_var.mix(on_surf, 0.09)
    } else {
        surf_var.mix(on_surf, 0.06)
    };
    let surf_highest = if is_dark {
        surf_var.mix(on_surf, 0.16)
    } else {
        surf_var.mix(on_surf, 0.11)
    };
    let prim_hover = if is_dark {
        prim.mix(white, 0.10)
    } else {
        prim.mix(black, 0.10)
    };
    let prim_active = if is_dark {
        prim.mix(white, 0.18)
    } else {
        prim.mix(black, 0.18)
    };
    let err_hover = if is_dark {
        err.mix(white, 0.10)
    } else {
        err.mix(black, 0.10)
    };

    let panel_bg = surf.to_rgba_css(if is_dark { 0.92 } else { 0.94 });
    let popup_bg = surf_var.to_rgba_css(0.97);
    let dash_bg = surf_var.to_rgba_css(if is_dark { 0.88 } else { 0.90 });
    let osd_bg = surf_var.to_rgba_css(0.94);
    let border_subtle = outline.to_rgba_css(if is_dark { 0.42 } else { 0.36 });
    let border_strong = outline.to_rgba_css(if is_dark { 0.65 } else { 0.55 });
    let prim_tint_18 = prim.to_rgba_css(0.18);
    let prim_tint_28 = prim.to_rgba_css(0.28);
    let prim_ring = prim.to_rgba_css(0.65);
    let hover_overlay = on_surf.to_rgba_css(if is_dark { 0.10 } else { 0.07 });
    let active_overlay = on_surf.to_rgba_css(if is_dark { 0.16 } else { 0.12 });
    let slider_track = on_surf.to_rgba_css(if is_dark { 0.18 } else { 0.16 });
    let switch_off = on_surf.to_rgba_css(if is_dark { 0.22 } else { 0.20 });

    format!(
        r#"/*
 * GNOME Shell Theme — {name} ({mode_label})
 * Generated by {app} (Adaptive Linux Theme Switcher)
 */

@import url("{base_import}");

/* ── Global Stage & Text Selection ───────────────────────────────────────── */

stage {{
    color: {on_surface};
}}

StEntry {{
    background-color: {surface};
    color: {on_surface};
    border: 1px solid {border_subtle};
    selection-background-color: {prim_tint_28};
    selected-color: {on_surface};
}}

StEntry:hover {{
    background-color: {surf_high};
    border-color: {border_strong};
}}

StEntry:focus {{
    border-color: {primary};
    box-shadow: inset 0 0 0 1px {prim_ring};
}}

/* ── Top Panel ───────────────────────────────────────────────────────────── */

#panel {{
    background-color: {panel_bg};
    color: {on_surface};
    border-bottom: 1px solid {border_subtle};
}}

#panel.overview,
#panel.unlock-screen,
#panel.login-screen {{
    background-color: transparent;
    border-bottom-color: transparent;
}}

#panel .panel-button {{
    color: {on_surface};
    border-radius: 999px;
}}

#panel .panel-button:hover,
#panel .panel-button:focus {{
    background-color: {hover_overlay};
    color: {on_surface};
    box-shadow: none;
}}

#panel .panel-button:active,
#panel .panel-button:checked,
#panel .panel-button:overview {{
    background-color: {prim_tint_28};
    color: {primary};
    box-shadow: none;
}}

#panel .panel-button.clock-display .clock {{
    color: {on_surface};
}}

#panel .panel-button.clock-display:checked .clock,
#panel .panel-button.clock-display:active .clock {{
    background-color: {prim_tint_28};
    color: {primary};
}}

#panel .workspace-dot {{
    background-color: {on_surf_var};
}}

#panel .workspace-dot:active,
#panel .workspace-dot.active {{
    background-color: {primary};
}}

/* ── Popups & Menus ──────────────────────────────────────────────────────── */

.popup-menu-content,
.candidate-popup-content {{
    background-color: {popup_bg};
    color: {on_surface};
    border: 1px solid {border_subtle};
    border-radius: 20px;
}}

.popup-menu-item {{
    color: {on_surface};
    border-radius: 12px;
}}

.popup-menu-item:hover,
.popup-menu-item:focus,
.popup-menu-item.selected {{
    background-color: {hover_overlay};
    color: {on_surface};
}}

.popup-menu-item:active {{
    background-color: {prim_tint_28};
    color: {primary};
}}

.popup-menu-item:checked {{
    background-color: {surface};
    color: {primary};
}}

.popup-menu-item .popup-menu-ornament {{
    color: {primary};
}}

.popup-sub-menu {{
    background-color: {surface};
    color: {on_surface};
    border-radius: 14px;
    border: 1px solid {border_subtle};
}}

.popup-separator-menu-item .popup-separator-menu-item-separator {{
    background-color: {border_subtle};
}}

/* ── Quick Settings ──────────────────────────────────────────────────────── */

.quick-settings {{
    background-color: {popup_bg};
    color: {on_surface};
}}

.quick-toggle,
.quick-toggle-has-menu,
.quick-settings-system-item .icon-button,
.quick-settings-system-item .power-item {{
    background-color: {surface};
    color: {on_surface};
}}

.quick-toggle:hover,
.quick-toggle-has-menu .quick-toggle:hover,
.quick-toggle-has-menu .quick-toggle-menu-button:hover,
.quick-settings-system-item .icon-button:hover {{
    background-color: {surf_high};
    color: {on_surface};
}}

.quick-toggle:active,
.quick-settings-system-item .icon-button:active {{
    background-color: {surf_highest};
}}

.quick-toggle:checked,
.quick-toggle-has-menu .quick-toggle:checked,
.quick-toggle-has-menu .quick-toggle-menu-button:checked {{
    background-color: {primary};
    color: {on_primary};
}}

.quick-toggle:checked:hover,
.quick-toggle-has-menu .quick-toggle:checked:hover,
.quick-toggle-has-menu .quick-toggle-menu-button:checked:hover {{
    background-color: {prim_hover};
    color: {on_primary};
}}

.quick-toggle:checked:active,
.quick-toggle-has-menu .quick-toggle:checked:active {{
    background-color: {prim_active};
    color: {on_primary};
}}

.quick-toggle-has-menu .quick-toggle-menu-button {{
    border-left-color: {border_subtle};
}}

.quick-toggle-menu {{
    background-color: {surface};
    color: {on_surface};
    border: 1px solid {border_subtle};
    border-radius: 22px;
}}

.quick-toggle-menu .header .icon {{
    background-color: {surf_var};
    color: {on_surface};
}}

.quick-toggle-menu .header .icon.active {{
    background-color: {primary};
    color: {on_primary};
}}

.quick-toggle-menu .header .subtitle {{
    color: {on_surf_var};
}}

/* ── Sliders, Switches & Checkboxes ──────────────────────────────────────── */

.slider {{
    color: {on_surface};
    -barlevel-background-color: {slider_track};
    -barlevel-active-background-color: {primary};
    -barlevel-overdrive-color: {error};
}}

.toggle-switch {{
    background-color: {switch_off};
    color: {on_surface};
}}

.toggle-switch:checked {{
    background-color: {primary};
    color: {on_primary};
}}

.check-box:checked StBin {{
    background-color: {primary};
    border-color: {primary};
}}

/* ── Calendar, Date Menu & Notifications ─────────────────────────────────── */

.datemenu-today-button:hover,
.datemenu-today-button:focus {{
    background-color: {hover_overlay};
    border-radius: 12px;
}}

.calendar .calendar-month-label {{
    color: {on_surface};
}}

.calendar .calendar-day-heading {{
    color: {on_surf_var};
}}

.calendar .calendar-day {{
    color: {on_surface};
}}

.calendar .calendar-other-month {{
    color: {on_surf_var};
}}

.calendar .calendar-day:hover,
.calendar .calendar-day:focus {{
    background-color: {hover_overlay};
}}

.calendar .calendar-day.calendar-today,
.calendar .calendar-day.calendar-today:hover,
.calendar .calendar-day.calendar-today:focus {{
    background-color: {primary};
    color: {on_primary};
}}

.calendar .calendar-day-with-events {{
    color: {tertiary};
}}

.world-clocks-button,
.weather-button,
.events-button {{
    background-color: {surface};
    color: {on_surface};
    border: 1px solid {border_subtle};
    border-radius: 16px;
}}

.world-clocks-button:hover,
.weather-button:hover,
.events-button:hover {{
    background-color: {surf_high};
}}

.message {{
    background-color: {surface};
    color: {on_surface};
    border: 1px solid {border_subtle};
    border-radius: 16px;
}}

.message:hover,
.message:focus {{
    background-color: {surf_high};
}}

.message .message-header .message-header-content .event-time,
.message .message-body {{
    color: {on_surf_var};
}}

.message .message-header .message-close-button,
.message .message-header .message-expand-button,
.message-notification-group .message-collapse-button {{
    background-color: {surf_var};
    color: {on_surface};
}}

.message .message-header .message-close-button:hover,
.message .message-header .message-expand-button:hover {{
    background-color: {surf_highest};
}}

.notification-banner {{
    background-color: {popup_bg};
    color: {on_surface};
    border: 1px solid {border_subtle};
}}

.notification-button {{
    background-color: {surface};
    color: {on_surface};
}}

.notification-button:hover,
.notification-button:focus {{
    background-color: {prim_tint_28};
    color: {primary};
}}

.message-list-clear-button {{
    background-color: {surface};
    color: {on_surface};
}}

.message-list-clear-button:hover {{
    background-color: {surf_high};
}}

/* ── Overview, Search, Dash & Workspaces ─────────────────────────────────── */

#overviewGroup {{
    background-color: {overview_bg};
}}

.search-entry {{
    background-color: {surf_var};
    color: {on_surface};
    border: 1px solid {border_subtle};
    border-radius: 999px;
}}

.search-entry:hover {{
    background-color: {surf_high};
}}

.search-entry:focus {{
    background-color: {surf_var};
    border-color: {primary};
    box-shadow: inset 0 0 0 1px {prim_ring};
}}

.search-entry .search-entry-icon {{
    color: {on_surf_var};
}}

#dash .dash-background {{
    background-color: {dash_bg};
    border: 1px solid {border_subtle};
}}

.dash-label,
.window-caption,
.screenshot-ui-tooltip {{
    background-color: {popup_bg};
    color: {on_surface};
    border: 1px solid {border_subtle};
}}

.app-well-app-running-dot {{
    background-color: {primary};
}}

.app-well-app:hover .overview-icon,
.app-well-app:focus .overview-icon,
.app-well-app:selected .overview-icon,
.grid-search-result:hover .overview-icon,
.grid-search-result:focus .overview-icon,
.list-search-result:hover,
.list-search-result:focus,
.search-provider-icon:hover,
.search-provider-icon:focus {{
    background-color: {prim_tint_18};
}}

.app-folder-dialog {{
    background-color: {popup_bg};
    border: 1px solid {border_subtle};
}}

.workspace-thumbnail-indicator {{
    border: 3px solid {primary};
    border-radius: 8px;
}}

.page-indicator .page-indicator-icon {{
    background-color: {on_surf_var};
}}

.page-indicator:checked .page-indicator-icon {{
    background-color: {primary};
}}

/* ── OSD, Alt-Tab Switcher, Modal Dialogs & Screenshot UI ────────────────── */

.osd-window {{
    background-color: {osd_bg};
    color: {on_surface};
    border: 1px solid {border_subtle};
}}

.osd-window .level {{
    -barlevel-background-color: {slider_track};
    -barlevel-active-background-color: {primary};
    -barlevel-overdrive-color: {error};
}}

.switcher-list,
.workspace-switcher,
.resize-popup,
.screenshot-ui-panel {{
    background-color: {popup_bg};
    color: {on_surface};
    border: 1px solid {border_subtle};
}}

.switcher-list .item-box:hover {{
    background-color: {hover_overlay};
}}

.switcher-list .item-box:selected,
.switcher-list .item-box:focus {{
    background-color: {prim_tint_28};
    color: {on_surface};
}}

.modal-dialog {{
    background-color: {popup_bg};
    color: {on_surface};
    border: 1px solid {border_subtle};
}}

.button,
.icon-button,
.modal-dialog .modal-dialog-button-box .modal-dialog-button {{
    background-color: {surface};
    color: {on_surface};
}}

.button:hover,
.icon-button:hover,
.modal-dialog .modal-dialog-button-box .modal-dialog-button:hover {{
    background-color: {surf_high};
}}

.button:active,
.icon-button:active {{
    background-color: {active_overlay};
}}

.button.default,
.icon-button.default,
.modal-dialog .modal-dialog-button-box .modal-dialog-button:default {{
    background-color: {primary};
    color: {on_primary};
}}

.button.default:hover,
.icon-button.default:hover,
.modal-dialog .modal-dialog-button-box .modal-dialog-button:default:hover {{
    background-color: {prim_hover};
    color: {on_primary};
}}

.button.destructive-action,
.modal-dialog .modal-dialog-button-box .modal-dialog-button.destructive-action {{
    background-color: {error};
    color: {on_error};
}}

.button.destructive-action:hover {{
    background-color: {err_hover};
    color: {on_error};
}}

.screenshot-ui-type-button:checked,
.screenshot-ui-show-pointer-button:checked {{
    background-color: {primary};
    color: {on_primary};
}}

.screenshot-ui-capture-button-circle {{
    background-color: {primary};
}}

.screenshot-ui-capture-button-circle:hover {{
    background-color: {prim_hover};
}}

.ws-switcher-indicator:active {{
    background-color: {primary};
}}

.secondary-accent-hint {{
    color: {secondary};
}}
"#,
        app = APP_NAME,
        name = palette.name,
        primary = roles.primary,
        on_primary = roles.on_primary,
        secondary = sec.to_hex(),
        tertiary = ter.to_hex(),
        error = err.to_hex(),
        on_error = roles.on_error,
        surface = roles.surface,
        on_surface = on_surf.to_hex(),
        on_surf_var = on_surf_var.to_hex(),
        surf_var = surf_var.to_hex(),
        surf_high = surf_high.to_hex(),
        surf_highest = surf_highest.to_hex(),
        prim_hover = prim_hover.to_hex(),
        prim_active = prim_active.to_hex(),
        err_hover = err_hover.to_hex(),
    )
}

fn write_gnome_shell_theme(
    palette: &Palette,
    variant: ThemeVariant,
    roles: &ColorRoles,
) -> Result<()> {
    let theme_root = dirs::data_local_dir()
        .ok_or_else(|| anyhow!("Could not locate ~/.local/share"))?
        .join("themes")
        .join(SHELL_THEME_NAME);
    let shell_dir = theme_root.join("gnome-shell");
    fs::create_dir_all(&shell_dir)?;

    let css = render_gnome_shell_css(palette, variant, roles);
    fs::write(shell_dir.join("gnome-shell.css"), &css)?;

    let index_theme = format!(
        "[Desktop Entry]\n\
         Type=X-GNOME-Metatheme\n\
         Name={SHELL_THEME_NAME}\n\
         Comment=Adaptive GNOME Shell theme generated by {APP_NAME}\n\
         Encoding=UTF-8\n\n\
         [X-GNOME-Metatheme]\n\
         Name={SHELL_THEME_NAME}\n\
         ShellTheme={SHELL_THEME_NAME}\n"
    );
    fs::write(theme_root.join("index.theme"), &index_theme)?;

    // Mirror into ~/.themes/Kroma if the user already has a ~/.themes directory
    if let Some(home) = dirs::home_dir() {
        let dot_themes = home.join(".themes");
        if dot_themes.is_dir() {
            let mirror_root = dot_themes.join(SHELL_THEME_NAME);
            let mirror_shell = mirror_root.join("gnome-shell");
            if fs::create_dir_all(&mirror_shell).is_ok() {
                let _ = fs::write(mirror_shell.join("gnome-shell.css"), &css);
                let _ = fs::write(mirror_root.join("index.theme"), &index_theme);
            }
        }
    }

    Ok(())
}

fn find_user_theme_schema_dir() -> Option<PathBuf> {
    const EXT_UUID: &str = "user-theme@gnome-shell-extensions.gcampax.github.com";
    let mut candidates = Vec::new();
    if let Some(data_dir) = dirs::data_local_dir() {
        candidates.push(
            data_dir
                .join("gnome-shell/extensions")
                .join(EXT_UUID)
                .join("schemas"),
        );
    }
    candidates.push(
        PathBuf::from("/usr/share/gnome-shell/extensions")
            .join(EXT_UUID)
            .join("schemas"),
    );
    candidates.push(
        PathBuf::from("/usr/local/share/gnome-shell/extensions")
            .join(EXT_UUID)
            .join("schemas"),
    );
    candidates
        .into_iter()
        .find(|d| d.join("gschemas.compiled").exists())
}

/// Applies (or clears) the GNOME Shell User Theme live, supporting system-installed schemas,
/// per-user `~/.local/share/gnome-shell/extensions/user-theme.../schemas`, and `dconf` fallback.
fn set_gnome_shell_user_theme(name: &str) -> bool {
    let run_set = |val: &str| -> bool {
        if let Some(schema_dir) = find_user_theme_schema_dir() {
            if Command::new("gsettings")
                .args([
                    "--schemadir",
                    &schema_dir.to_string_lossy(),
                    "set",
                    "org.gnome.shell.extensions.user-theme",
                    "name",
                    val,
                ])
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .map(|s| s.success())
                .unwrap_or(false)
            {
                return true;
            }
        }
        if has_gsettings_schema("org.gnome.shell.extensions.user-theme")
            && gsettings_set("org.gnome.shell.extensions.user-theme", "name", val).is_ok()
        {
            return true;
        }
        if desktop::has_bin("dconf") {
            let escaped = val.replace('\'', "\\'");
            return Command::new("dconf")
                .args([
                    "write",
                    "/org/gnome/shell/extensions/user-theme/name",
                    &format!("'{escaped}'"),
                ])
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .map(|s| s.success())
                .unwrap_or(false);
        }
        false
    };

    if !name.is_empty() {
        // Bounce through empty string so GNOME Shell forces an immediate CSS reload
        let _ = run_set("");
    }
    run_set(name)
}

/// Returns the persistent executable path (`$APPIMAGE` when running as an AppImage,
/// otherwise `std::env::current_exe()`).
pub fn preferred_exec_path() -> Result<PathBuf> {
    if let Some(appimage) = std::env::var_os("APPIMAGE").filter(|v| !v.is_empty()) {
        return Ok(PathBuf::from(appimage));
    }
    std::env::current_exe().context("Could not determine current executable path")
}

/// Installs `dev.kroma.ThemeSwitcher.desktop`, scalable SVG & PNG icons, removes legacy
/// `dev.xone.ThemeSwitcher.*` entries, and refreshes icon & desktop caches.
pub fn install_desktop_integration() -> Result<PathBuf> {
    let exe = preferred_exec_path()?;
    install_desktop_integration_for(&exe)
}

pub fn install_desktop_integration_for(exe: &Path) -> Result<PathBuf> {
    let exe_str = exe.display().to_string();
    let data_dir = dirs::data_local_dir().ok_or_else(|| anyhow!("No XDG data dir"))?;

    let apps_dir = data_dir.join("applications");
    let hicolor_dir = data_dir.join("icons/hicolor");
    let scalable_dir = hicolor_dir.join("scalable/apps");
    fs::create_dir_all(&apps_dir)?;
    fs::create_dir_all(&scalable_dir)?;

    let desktop_path = apps_dir.join(format!("{APP_ID}.desktop"));
    let rendered = DESKTOP_ENTRY.replace("Exec=kroma", &format!("Exec={exe_str}"));
    fs::write(&desktop_path, rendered)?;

    // Clean up legacy Xone desktop entries and icons so there are no duplicate launchers
    for old_desktop in ["xone.desktop", "dev.xone.ThemeSwitcher.desktop"] {
        let p = apps_dir.join(old_desktop);
        if p.exists() {
            let _ = fs::remove_file(&p);
        }
    }
    for old_icon in [
        scalable_dir.join("xone.svg"),
        scalable_dir.join("dev.xone.ThemeSwitcher.svg"),
        hicolor_dir.join("128x128/apps/dev.xone.ThemeSwitcher.png"),
        hicolor_dir.join("256x256/apps/dev.xone.ThemeSwitcher.png"),
    ] {
        if old_icon.exists() {
            let _ = fs::remove_file(&old_icon);
        }
    }

    let svg_id_path = scalable_dir.join(format!("{APP_ID}.svg"));
    fs::write(&svg_id_path, APP_ICON_SVG)?;
    fs::write(scalable_dir.join("kroma.svg"), APP_ICON_SVG)?;

    for (size, png_bytes) in [(128u32, APP_ICON_128_PNG), (256u32, APP_ICON_256_PNG)] {
        let png_dir = hicolor_dir.join(format!("{size}x{size}/apps"));
        if fs::create_dir_all(&png_dir).is_ok() {
            let out_png = png_dir.join(format!("{APP_ID}.png"));
            let _ = fs::write(&out_png, png_bytes);
        }
    }

    for cache_bin in ["gtk4-update-icon-cache", "gtk-update-icon-cache"] {
        if desktop::has_bin(cache_bin) {
            let _ = Command::new(cache_bin)
                .args(["-f", "-t", &hicolor_dir.to_string_lossy()])
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status();
            break;
        }
    }
    if desktop::has_bin("update-desktop-database") {
        let _ = Command::new("update-desktop-database")
            .arg(&apps_dir)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    }
    for sycoca in ["kbuildsycoca6", "kbuildsycoca5"] {
        if desktop::has_bin(sycoca) {
            let _ = Command::new(sycoca)
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status();
            break;
        }
    }

    Ok(desktop_path)
}

pub fn systemd_service_path() -> Option<PathBuf> {
    dirs::config_dir().map(|c| c.join(format!("systemd/user/{SERVICE_NAME}")))
}

pub fn is_watcher_service_enabled() -> bool {
    Command::new("systemctl")
        .args(["--user", "is-enabled", SERVICE_NAME])
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

pub fn set_watcher_service_enabled(enable: bool) -> Result<()> {
    let service_path =
        systemd_service_path().ok_or_else(|| anyhow!("Could not locate ~/.config/systemd/user"))?;
    if let Some(parent) = service_path.parent() {
        fs::create_dir_all(parent)?;
    }

    // Disable legacy xone-watcher.service if present
    let _ = Command::new("systemctl")
        .args(["--user", "disable", "--now", "xone-watcher.service"])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();

    if enable {
        let exe = preferred_exec_path()?;
        let unit = format!(
            r#"[Unit]
Description=Kroma — Adaptive Wallpaper Theme Watcher
After=graphical-session.target

[Service]
Type=simple
ExecStart={exe} watch
Restart=on-failure
RestartSec=3

[Install]
WantedBy=graphical-session.target
"#,
            exe = exe.display()
        );
        fs::write(&service_path, unit)?;
        let _ = Command::new("systemctl")
            .args(["--user", "daemon-reload"])
            .status();
        let status = Command::new("systemctl")
            .args(["--user", "enable", "--now", SERVICE_NAME])
            .status()
            .context("Failed to run systemctl --user")?;
        if !status.success() {
            return Err(anyhow!("systemctl --user enable {SERVICE_NAME} failed"));
        }
    } else {
        let _ = Command::new("systemctl")
            .args(["--user", "disable", "--now", SERVICE_NAME])
            .status();
    }
    Ok(())
}

fn theme_exists(name: &str) -> bool {
    let candidates = [
        PathBuf::from("/usr/share/themes").join(name),
        PathBuf::from("/usr/local/share/themes").join(name),
        dirs::data_local_dir()
            .unwrap_or_default()
            .join("themes")
            .join(name),
        dirs::home_dir()
            .unwrap_or_default()
            .join(".themes")
            .join(name),
    ];
    candidates.iter().any(|p| p.exists())
}

fn has_gsettings_schema(schema: &str) -> bool {
    Command::new("gsettings")
        .args(["list-schemas"])
        .output()
        .map(|o| {
            String::from_utf8_lossy(&o.stdout)
                .lines()
                .any(|l| l.trim() == schema)
        })
        .unwrap_or(false)
}

fn gsettings_set(schema: &str, key: &str, value: &str) -> Result<()> {
    let out = Command::new("gsettings")
        .args(["set", schema, key, value])
        .output()
        .context("Failed to execute gsettings")?;
    if !out.status.success() {
        return Err(anyhow!(
            "gsettings set {schema} {key} {value} failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_noctalia_accents_to_gnome_accents() {
        assert_eq!(closest_gnome_accent(Rgb::from_hex("#7aa2f7").unwrap()), "blue");
        assert_eq!(closest_gnome_accent(Rgb::from_hex("#37f499").unwrap()), "green");
        assert_eq!(closest_gnome_accent(Rgb::from_hex("#cba6f7").unwrap()), "purple");
        assert_eq!(closest_gnome_accent(Rgb::from_hex("#fb4934").unwrap()), "red");
        assert_eq!(closest_gnome_accent(Rgb::from_hex("#80848a").unwrap()), "slate");
    }

    #[test]
    fn renders_complete_gnome_shell_css_for_dark_and_light() {
        let reg = crate::palette::PaletteRegistry::load_all();
        let tokyo = reg.find_by_name("Tokyo-Night").unwrap();

        for (variant, expected_import) in [
            (
                ThemeVariant::Dark,
                "@import url(\"resource:///org/gnome/shell/theme/gnome-shell-dark.css\");",
            ),
            (
                ThemeVariant::Light,
                "@import url(\"resource:///org/gnome/shell/theme/gnome-shell-light.css\");",
            ),
        ] {
            let css = render_gnome_shell_css(tokyo, variant, tokyo.roles(variant));
            assert!(css.contains(expected_import), "Missing base import: {expected_import}");
            assert!(css.contains("#panel {"));
            assert!(css.contains(".popup-menu-content"));
            assert!(css.contains(".quick-toggle:checked"));
            assert!(css.contains(".calendar .calendar-day.calendar-today"));
            assert!(css.contains("#dash .dash-background"));
            assert!(css.contains("#overviewGroup"));
            assert!(css.contains(".osd-window"));
            assert!(css.contains(".modal-dialog"));
            assert_eq!(
                css.matches('{').count(),
                css.matches('}').count(),
                "Unbalanced CSS braces in GNOME Shell theme"
            );
        }
    }
}
