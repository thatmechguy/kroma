use crate::config::AppConfig;
use crate::wallpaper::{gsettings_get, parse_file_uri, resolve_slideshow_if_xml};
use anyhow::{anyhow, Context, Result};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionType {
    Wayland,
    X11,
    Unknown,
}

impl SessionType {
    pub fn label(self) -> &'static str {
        match self {
            Self::Wayland => "Wayland",
            Self::X11 => "X11",
            Self::Unknown => "Linux",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DesktopKind {
    Gnome,
    KdePlasma,
    Xfce,
    Cinnamon,
    Mate,
    Cosmic,
    Budgie,
    Lxqt,
    Hyprland,
    Sway,
    Niri,
    Labwc,
    WaylandWm,
    X11Wm,
    Unknown,
}

#[derive(Debug, Clone)]
pub struct DesktopEnv {
    pub kind: DesktopKind,
    pub session: SessionType,
    pub raw_name: String,
}

impl DesktopEnv {
    pub fn detect() -> Self {
        let non_empty_env = |k: &str| {
            env::var(k)
                .ok()
                .map(|v| !v.trim().is_empty())
                .unwrap_or(false)
        };

        let session = if non_empty_env("WAYLAND_DISPLAY")
            || env::var("XDG_SESSION_TYPE")
                .map(|v| v.eq_ignore_ascii_case("wayland"))
                .unwrap_or(false)
        {
            SessionType::Wayland
        } else if non_empty_env("DISPLAY")
            || env::var("XDG_SESSION_TYPE")
                .map(|v| v.eq_ignore_ascii_case("x11"))
                .unwrap_or(false)
        {
            SessionType::X11
        } else {
            SessionType::Unknown
        };

        let xdg = env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
        let sess = env::var("DESKTOP_SESSION").unwrap_or_default();
        // Prefer XDG_CURRENT_DESKTOP when set; only fall back to DESKTOP_SESSION when empty
        let primary_name = if !xdg.trim().is_empty() { &xdg } else { &sess };
        let lower = primary_name.to_lowercase();

        let (kind, raw_name) = if non_empty_env("HYPRLAND_INSTANCE_SIGNATURE")
            || lower.contains("hyprland")
        {
            (DesktopKind::Hyprland, "Hyprland".to_string())
        } else if non_empty_env("NIRI_SOCKET") || lower.contains("niri") {
            (DesktopKind::Niri, "Niri".to_string())
        } else if non_empty_env("SWAYSOCK") || lower.contains("sway") {
            (DesktopKind::Sway, "Sway".to_string())
        } else if lower.contains("labwc") {
            (DesktopKind::Labwc, "Labwc".to_string())
        } else if lower.contains("kde") || lower.contains("plasma") {
            (DesktopKind::KdePlasma, "KDE Plasma".to_string())
        } else if lower.contains("cinnamon") {
            (DesktopKind::Cinnamon, "Cinnamon".to_string())
        } else if lower.contains("mate") {
            (DesktopKind::Mate, "MATE".to_string())
        } else if lower.contains("xfce") {
            (DesktopKind::Xfce, "XFCE".to_string())
        } else if lower.contains("cosmic") {
            (DesktopKind::Cosmic, "COSMIC".to_string())
        } else if lower.contains("budgie") {
            (DesktopKind::Budgie, "Budgie".to_string())
        } else if lower.contains("lxqt") {
            (DesktopKind::Lxqt, "LXQt".to_string())
        } else if lower.contains("gnome") {
            (DesktopKind::Gnome, "GNOME".to_string())
        } else if !primary_name.trim().is_empty() {
            let clean = primary_name
                .split(':')
                .next()
                .unwrap_or(primary_name)
                .trim()
                .to_string();
            let k = match session {
                SessionType::Wayland => DesktopKind::WaylandWm,
                SessionType::X11 => DesktopKind::X11Wm,
                SessionType::Unknown => DesktopKind::Unknown,
            };
            (k, clean)
        } else {
            match session {
                SessionType::Wayland => (DesktopKind::WaylandWm, "Wayland WM".to_string()),
                SessionType::X11 => (DesktopKind::X11Wm, "X11 WM".to_string()),
                SessionType::Unknown => (DesktopKind::Unknown, "Linux Desktop".to_string()),
            }
        };

        Self {
            kind,
            session,
            raw_name,
        }
    }

    pub fn display_label(&self) -> String {
        format!("{} ({})", self.raw_name, self.session.label())
    }

    pub fn is_gnome_family(&self) -> bool {
        matches!(self.kind, DesktopKind::Gnome | DesktopKind::Budgie)
    }

    pub fn is_kde(&self) -> bool {
        self.kind == DesktopKind::KdePlasma
    }
}

/// Detects dark/light system preference across GNOME, KDE Plasma, XFCE, Cinnamon, GTK settings.ini,
/// and Wayland/X11 WMs.
pub fn current_system_prefers_dark() -> bool {
    let de = DesktopEnv::detect();

    // 1. KDE Plasma kdeglobals check
    if de.is_kde() {
        if let Some(cfg) = dirs::config_dir() {
            if let Ok(content) = fs::read_to_string(cfg.join("kdeglobals")) {
                for line in content.lines() {
                    let trimmed = line.trim();
                    if let Some(scheme) = trimmed.strip_prefix("ColorScheme=") {
                        let lower = scheme.to_lowercase();
                        if lower.contains("light") {
                            return false;
                        }
                        if lower.contains("dark") {
                            return true;
                        }
                    }
                }
            }
        }
    }

    // 2. XDG / GNOME / Portal gsettings check (also honored by xdg-desktop-portal-gtk on WMs!)
    if let Ok(scheme) = gsettings_get("org.gnome.desktop.interface", "color-scheme") {
        if scheme.contains("prefer-dark") {
            return true;
        }
        if scheme.contains("prefer-light") {
            return false;
        }
    }

    // 3. Cinnamon / MATE / XFCE theme name hint
    if de.kind == DesktopKind::Cinnamon {
        if let Ok(t) = gsettings_get("org.cinnamon.desktop.interface", "gtk-theme") {
            return t.to_lowercase().contains("dark");
        }
    }
    if de.kind == DesktopKind::Xfce {
        if let Ok(out) = Command::new("xfconf-query")
            .args(["-c", "xsettings", "-p", "/Net/ThemeName"])
            .output()
        {
            if out.status.success() {
                let s = String::from_utf8_lossy(&out.stdout).to_lowercase();
                if !s.trim().is_empty() {
                    return s.contains("dark");
                }
            }
        }
    }

    // 4. GTK 4 / GTK 3 settings.ini fallback (universal on Hyprland, Sway, Niri, i3, etc.)
    if let Some(cfg) = dirs::config_dir() {
        for sub in ["gtk-4.0/settings.ini", "gtk-3.0/settings.ini"] {
            if let Ok(content) = fs::read_to_string(cfg.join(sub)) {
                for line in content.lines() {
                    let l = line.trim().replace(' ', "");
                    if l.eq_ignore_ascii_case("gtk-application-prefer-dark-theme=1")
                        || l.eq_ignore_ascii_case("gtk-application-prefer-dark-theme=true")
                    {
                        return true;
                    }
                    if l.eq_ignore_ascii_case("gtk-application-prefer-dark-theme=0")
                        || l.eq_ignore_ascii_case("gtk-application-prefer-dark-theme=false")
                    {
                        return false;
                    }
                }
            }
        }
    }

    true
}

/// Reads the current desktop wallpaper across any supported DE or WM (GNOME, KDE Plasma, XFCE,
/// Cinnamon, MATE, COSMIC, Hyprland/hyprpaper, swww/awww, Sway/swaybg, Waypaper, Nitrogen, feh,
/// and Kroma's saved `last_wallpaper` fallback).
pub fn current_wallpaper() -> Result<PathBuf> {
    let de = DesktopEnv::detect();

    // 1. Try the active DE/WM's primary native backend first
    let primary = match de.kind {
        DesktopKind::Gnome | DesktopKind::Budgie => read_gnome_wallpaper(),
        DesktopKind::KdePlasma => read_kde_wallpaper(),
        DesktopKind::Xfce => read_xfce_wallpaper(),
        DesktopKind::Cinnamon => read_cinnamon_wallpaper(),
        DesktopKind::Mate => read_mate_wallpaper(),
        DesktopKind::Cosmic => read_cosmic_wallpaper(),
        DesktopKind::Hyprland => read_swww_wallpaper()
            .or_else(read_hyprpaper_wallpaper)
            .or_else(read_waypaper_wallpaper)
            .or_else(read_swaybg_proc_wallpaper),
        DesktopKind::Sway => read_swww_wallpaper()
            .or_else(read_sway_wallpaper)
            .or_else(read_swaybg_proc_wallpaper)
            .or_else(read_waypaper_wallpaper),
        DesktopKind::Niri | DesktopKind::Labwc | DesktopKind::WaylandWm => read_swww_wallpaper()
            .or_else(read_waypaper_wallpaper)
            .or_else(read_swaybg_proc_wallpaper)
            .or_else(read_hyprpaper_wallpaper),
        DesktopKind::X11Wm | DesktopKind::Lxqt => read_feh_wallpaper()
            .or_else(read_nitrogen_wallpaper)
            .or_else(read_xfce_wallpaper),
        DesktopKind::Unknown => None,
    };

    if let Some(p) = primary {
        return resolve_slideshow_if_xml(&p);
    }

    // 2. Universal fallback cascade (handles users running swww/feh/waypaper inside any DE/WM)
    let fallbacks: &[fn() -> Option<PathBuf>] = &[
        read_swww_wallpaper,
        read_waypaper_wallpaper,
        read_hyprpaper_wallpaper,
        read_swaybg_proc_wallpaper,
        read_feh_wallpaper,
        read_nitrogen_wallpaper,
        read_gnome_wallpaper,
        read_kde_wallpaper,
        read_xfce_wallpaper,
        read_cinnamon_wallpaper,
        read_mate_wallpaper,
        read_cosmic_wallpaper,
    ];

    for reader in fallbacks {
        if let Some(p) = reader() {
            return resolve_slideshow_if_xml(&p);
        }
    }

    // 3. Kroma's own persisted last_wallpaper
    if let Some(saved) = AppConfig::load().last_wallpaper {
        let p = PathBuf::from(saved);
        if p.exists() {
            return Ok(p);
        }
    }

    Err(anyhow!(
        "Could not detect an existing wallpaper on {}. Pick one manually or fetch from Wallhaven.",
        de.display_label()
    ))
}

/// Sets the desktop wallpaper using the native backend for the active DE/WM (or available
/// Wayland/X11 wallpaper daemon) and returns the backend name used.
pub fn set_wallpaper(path: &Path) -> Result<String> {
    let abs = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    if !abs.exists() {
        return Err(anyhow!("Wallpaper file does not exist: {}", abs.display()));
    }

    let de = DesktopEnv::detect();
    let backend = match de.kind {
        DesktopKind::Gnome | DesktopKind::Budgie => {
            set_gnome_wallpaper_native(&abs)?;
            "GNOME gsettings".to_string()
        }
        DesktopKind::Cinnamon => {
            let uri = file_uri(&abs);
            gsettings_set("org.cinnamon.desktop.background", "picture-uri", &uri)?;
            "Cinnamon gsettings".to_string()
        }
        DesktopKind::Mate => {
            gsettings_set(
                "org.mate.background",
                "picture-filename",
                &abs.to_string_lossy(),
            )?;
            "MATE gsettings".to_string()
        }
        DesktopKind::KdePlasma => set_kde_wallpaper(&abs)?,
        DesktopKind::Xfce => set_xfce_wallpaper(&abs)?,
        DesktopKind::Cosmic => set_cosmic_wallpaper(&abs)?,
        DesktopKind::Hyprland
        | DesktopKind::Sway
        | DesktopKind::Niri
        | DesktopKind::Labwc
        | DesktopKind::WaylandWm => set_wayland_wm_wallpaper(&abs, de.kind)?,
        DesktopKind::X11Wm | DesktopKind::Lxqt => set_x11_wm_wallpaper(&abs)?,
        DesktopKind::Unknown => {
            if de.session == SessionType::Wayland {
                set_wayland_wm_wallpaper(&abs, de.kind)?
            } else if de.session == SessionType::X11 {
                set_x11_wm_wallpaper(&abs)?
            } else {
                set_gnome_wallpaper_native(&abs)?;
                "gsettings".to_string()
            }
        }
    };

    // Remember last wallpaper in config as a universal fallback
    let mut cfg = AppConfig::load();
    cfg.last_wallpaper = Some(abs.to_string_lossy().into_owned());
    let _ = cfg.save();

    Ok(backend)
}

// =============================================================================
// WALLPAPER READERS
// =============================================================================

fn read_gnome_wallpaper() -> Option<PathBuf> {
    let prefer_dark = gsettings_get("org.gnome.desktop.interface", "color-scheme")
        .map(|s| s.contains("prefer-dark"))
        .unwrap_or(true);
    let keys = if prefer_dark {
        ["picture-uri-dark", "picture-uri"]
    } else {
        ["picture-uri", "picture-uri-dark"]
    };
    for key in keys {
        if let Ok(raw) = gsettings_get("org.gnome.desktop.background", key) {
            if let Some(p) = parse_file_uri(&raw) {
                if p.exists() {
                    return Some(p);
                }
            }
        }
    }
    None
}

fn read_cinnamon_wallpaper() -> Option<PathBuf> {
    let raw = gsettings_get("org.cinnamon.desktop.background", "picture-uri").ok()?;
    let p = parse_file_uri(&raw)?;
    p.exists().then_some(p)
}

fn read_mate_wallpaper() -> Option<PathBuf> {
    let raw = gsettings_get("org.mate.background", "picture-filename").ok()?;
    let p = parse_file_uri(&raw)?;
    p.exists().then_some(p)
}

fn read_kde_wallpaper() -> Option<PathBuf> {
    let cfg = dirs::config_dir()?.join("plasma-org.kde.plasma.desktop-appletsrc");
    let content = fs::read_to_string(cfg).ok()?;
    for line in content.lines() {
        let trimmed = line.trim();
        if let Some(val) = trimmed.strip_prefix("Image=") {
            if let Some(p) = parse_file_uri(val) {
                if p.is_file() {
                    return Some(p);
                }
                // Plasma Image= can point to a wallpaper package directory containing contents/images/
                if p.is_dir() {
                    if let Some(img) = find_first_image_in_dir(&p.join("contents/images"))
                        .or_else(|| find_first_image_in_dir(&p))
                    {
                        return Some(img);
                    }
                }
            }
        }
    }
    None
}

fn read_xfce_wallpaper() -> Option<PathBuf> {
    let out = Command::new("xfconf-query")
        .args(["-c", "xfce4-desktop", "-l"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    for prop in String::from_utf8_lossy(&out.stdout).lines() {
        if prop.ends_with("/last-image") {
            if let Ok(val_out) = Command::new("xfconf-query")
                .args(["-c", "xfce4-desktop", "-p", prop.trim()])
                .output()
            {
                if val_out.status.success() {
                    let s = String::from_utf8_lossy(&val_out.stdout).trim().to_string();
                    let p = PathBuf::from(s);
                    if p.is_file() {
                        return Some(p);
                    }
                }
            }
        }
    }
    None
}

fn read_cosmic_wallpaper() -> Option<PathBuf> {
    let cfg = dirs::config_dir()?.join("cosmic/com.system76.CosmicBackground/v1/all");
    let content = fs::read_to_string(cfg).ok()?;
    // Look for Path("/path/to/wallpaper")
    let start = content.find("Path(\"")?;
    let rest = &content[start + 6..];
    let end = rest.find('"')?;
    let p = PathBuf::from(&rest[..end]);
    p.is_file().then_some(p)
}

fn read_swww_wallpaper() -> Option<PathBuf> {
    for bin in ["swww", "awww"] {
        let Ok(out) = Command::new(bin).arg("query").output() else {
            continue;
        };
        if !out.status.success() {
            continue;
        }
        for line in String::from_utf8_lossy(&out.stdout).lines() {
            if let Some(idx) = line.find("image:") {
                let candidate = line[idx + 6..].trim();
                let p = PathBuf::from(candidate);
                if p.is_file() {
                    return Some(p);
                }
            }
        }
    }
    None
}

fn read_hyprpaper_wallpaper() -> Option<PathBuf> {
    if let Ok(out) = Command::new("hyprctl")
        .args(["hyprpaper", "listactive"])
        .output()
    {
        if out.status.success() {
            for line in String::from_utf8_lossy(&out.stdout).lines() {
                if let Some((_, rhs)) = line.split_once('=') {
                    let p = expand_tilde(rhs.trim());
                    if p.is_file() {
                        return Some(p);
                    }
                }
            }
        }
    }

    let conf = dirs::config_dir()?.join("hypr/hyprpaper.conf");
    let content = fs::read_to_string(conf).ok()?;
    for line in content.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("wallpaper") {
            if let Some((_, val)) = rest.split_once('=') {
                let path_part = val.split(',').next_back().unwrap_or(val).trim();
                let p = expand_tilde(path_part);
                if p.is_file() {
                    return Some(p);
                }
            }
        }
    }
    None
}

fn read_sway_wallpaper() -> Option<PathBuf> {
    let conf = dirs::config_dir()?.join("sway/config");
    let content = fs::read_to_string(conf).ok()?;
    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('#') {
            continue;
        }
        if trimmed.starts_with("output ") && trimmed.contains(" bg ") {
            if let Some(idx) = trimmed.find(" bg ") {
                let after = trimmed[idx + 4..].trim();
                let token = extract_first_shell_token(after);
                let p = expand_tilde(&token);
                if p.is_file() {
                    return Some(p);
                }
            }
        }
    }
    None
}

fn read_swaybg_proc_wallpaper() -> Option<PathBuf> {
    let out = Command::new("pgrep").args(["-a", "swaybg"]).output().ok()?;
    if !out.status.success() {
        return None;
    }
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        let tokens: Vec<&str> = line.split_whitespace().collect();
        for w in tokens.windows(2) {
            if w[0] == "-i" || w[0] == "--image" {
                let p = expand_tilde(w[1].trim_matches('\'').trim_matches('"'));
                if p.is_file() {
                    return Some(p);
                }
            }
        }
    }
    None
}

fn read_waypaper_wallpaper() -> Option<PathBuf> {
    let conf = dirs::config_dir()?.join("waypaper/config.ini");
    let content = fs::read_to_string(conf).ok()?;
    for line in content.lines() {
        let trimmed = line.trim();
        if let Some(val) = trimmed.strip_prefix("wallpaper") {
            if let Some((_, rhs)) = val.split_once('=') {
                let p = expand_tilde(rhs.trim());
                if p.is_file() {
                    return Some(p);
                }
            }
        }
    }
    None
}

fn read_feh_wallpaper() -> Option<PathBuf> {
    let fehbg = dirs::home_dir()?.join(".fehbg");
    let content = fs::read_to_string(fehbg).ok()?;
    for line in content.lines() {
        if line.contains("feh ") {
            // Find quoted path like '/path/to/img.jpg'
            for quote in ['\'', '"'] {
                if let Some(first) = line.find(quote) {
                    if let Some(last) = line[first + 1..].find(quote) {
                        let p = PathBuf::from(&line[first + 1..first + 1 + last]);
                        if p.is_file() {
                            return Some(p);
                        }
                    }
                }
            }
        }
    }
    None
}

fn read_nitrogen_wallpaper() -> Option<PathBuf> {
    let cfg = dirs::config_dir()?.join("nitrogen/bg-saved.cfg");
    let content = fs::read_to_string(cfg).ok()?;
    for line in content.lines() {
        if let Some(val) = line.trim().strip_prefix("file=") {
            let p = expand_tilde(val.trim());
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

// =============================================================================
// WALLPAPER SETTERS
// =============================================================================

fn set_gnome_wallpaper_native(abs: &Path) -> Result<()> {
    let uri = file_uri(abs);
    gsettings_set("org.gnome.desktop.background", "picture-uri", &uri)?;
    gsettings_set("org.gnome.desktop.background", "picture-uri-dark", &uri)?;
    Ok(())
}

fn set_kde_wallpaper(abs: &Path) -> Result<String> {
    let abs_str = abs.to_string_lossy();
    if has_bin("plasma-apply-wallpaperimage") {
        let status = Command::new("plasma-apply-wallpaperimage")
            .arg(&*abs_str)
            .status()
            .context("Failed to execute plasma-apply-wallpaperimage")?;
        if status.success() {
            return Ok("KDE plasma-apply-wallpaperimage".to_string());
        }
    }

    let script = format!(
        "var allDesktops = desktops(); for (var i = 0; i < allDesktops.length; i++) {{ var d = allDesktops[i]; d.wallpaperPlugin = 'org.kde.image'; d.currentConfigGroup = ['Wallpaper', 'org.kde.image', 'General']; d.writeConfig('Image', '{}'); }}",
        file_uri(abs)
    );
    for qdbus in ["qdbus6", "qdbus-qt6", "qdbus"] {
        if has_bin(qdbus) {
            let status = Command::new(qdbus)
                .args([
                    "org.kde.plasmashell",
                    "/PlasmaShell",
                    "org.kde.PlasmaShell.evaluateScript",
                    &script,
                ])
                .status();
            if matches!(status, Ok(s) if s.success()) {
                return Ok(format!("KDE {qdbus}"));
            }
        }
    }
    Err(anyhow!(
        "Could not set KDE wallpaper (neither plasma-apply-wallpaperimage nor qdbus succeeded)"
    ))
}

fn set_xfce_wallpaper(abs: &Path) -> Result<String> {
    let out = Command::new("xfconf-query")
        .args(["-c", "xfce4-desktop", "-l"])
        .output()
        .context("Failed to query xfconf-query")?;
    if !out.status.success() {
        return Err(anyhow!("xfconf-query failed"));
    }
    let abs_str = abs.to_string_lossy();
    let mut updated = 0usize;
    for prop in String::from_utf8_lossy(&out.stdout).lines() {
        if prop.ends_with("/last-image") {
            let _ = Command::new("xfconf-query")
                .args(["-c", "xfce4-desktop", "-p", prop.trim(), "-s", &abs_str])
                .status();
            updated += 1;
        }
    }
    if updated > 0 {
        Ok("XFCE xfconf-query".to_string())
    } else {
        Err(anyhow!("No XFCE desktop last-image properties found"))
    }
}

fn set_cosmic_wallpaper(abs: &Path) -> Result<String> {
    if let Some(cfg) = dirs::config_dir() {
        let dir = cfg.join("cosmic/com.system76.CosmicBackground/v1");
        fs::create_dir_all(&dir)?;
        let ron = format!(
            "(\n    output: \"all\",\n    source: Path(\"{}\"),\n    filter_by_theme: false,\n    rotation_frequency: 300,\n    filter_method: Lanczos,\n    scaling_mode: Zoom,\n    sampling_method: Alphanumeric,\n)\n",
            abs.to_string_lossy()
        );
        fs::write(dir.join("all"), ron)?;
        return Ok("COSMIC Background".to_string());
    }
    set_wayland_wm_wallpaper(abs, DesktopKind::Cosmic)
}

fn set_wayland_wm_wallpaper(abs: &Path, kind: DesktopKind) -> Result<String> {
    let abs_str = abs.to_string_lossy();

    // 1. swww / awww (works across Hyprland, Niri, Sway, River, Labwc, etc. with smooth transitions)
    for (cli, daemon) in [("swww", "swww-daemon"), ("awww", "awww-daemon")] {
        if has_bin(cli) {
            // Ensure daemon is running if query fails
            let running = Command::new(cli)
                .arg("query")
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .map(|s| s.success())
                .unwrap_or(false);
            if !running && has_bin(daemon) {
                let _ = Command::new(daemon)
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn();
                std::thread::sleep(std::time::Duration::from_millis(250));
            }
            let status = Command::new(cli)
                .args([
                    "img",
                    &abs_str,
                    "--transition-type",
                    "grow",
                    "--transition-fps",
                    "60",
                    "--transition-duration",
                    "0.7",
                ])
                .status();
            if matches!(status, Ok(s) if s.success()) {
                return Ok(cli.to_string());
            }
        }
    }

    // 2. Hyprland hyprpaper
    if kind == DesktopKind::Hyprland && has_bin("hyprctl") {
        let _ = Command::new("hyprctl")
            .args(["hyprpaper", "preload", &abs_str])
            .status();
        let status = Command::new("hyprctl")
            .args(["hyprpaper", "wallpaper", &format!(",{abs_str}")])
            .status();
        if matches!(status, Ok(s) if s.success()) {
            return Ok("hyprpaper".to_string());
        }
    }

    // 3. Sway IPC
    if kind == DesktopKind::Sway && has_bin("swaymsg") {
        let status = Command::new("swaymsg")
            .args(["output", "*", "bg", &abs_str, "fill"])
            .status();
        if matches!(status, Ok(s) if s.success()) {
            return Ok("swaymsg".to_string());
        }
    }

    // 4. swaybg (universal wlr-layer-shell wallpaper setter)
    if has_bin("swaybg") {
        let _ = Command::new("pkill")
            .args(["-x", "swaybg"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        Command::new("swaybg")
            .args(["-i", &abs_str, "-m", "fill"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .context("Failed to launch swaybg")?;
        return Ok("swaybg".to_string());
    }

    // 5. wbg
    if has_bin("wbg") {
        let _ = Command::new("pkill")
            .args(["-x", "wbg"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        Command::new("wbg")
            .arg(&*abs_str)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .context("Failed to launch wbg")?;
        return Ok("wbg".to_string());
    }

    Err(anyhow!(
        "No Wayland wallpaper setter found. Install `swww`, `swaybg`, or `hyprpaper`."
    ))
}

fn set_x11_wm_wallpaper(abs: &Path) -> Result<String> {
    let abs_str = abs.to_string_lossy();
    if has_bin("feh") {
        let status = Command::new("feh").args(["--bg-fill", &abs_str]).status()?;
        if status.success() {
            return Ok("feh".to_string());
        }
    }
    if has_bin("nitrogen") {
        let status = Command::new("nitrogen")
            .args(["--set-zoom-fill", "--save", &abs_str])
            .status()?;
        if status.success() {
            return Ok("nitrogen".to_string());
        }
    }
    if has_bin("xwallpaper") {
        let status = Command::new("xwallpaper")
            .args(["--zoom", &abs_str])
            .status()?;
        if status.success() {
            return Ok("xwallpaper".to_string());
        }
    }
    if has_bin("hsetroot") {
        let status = Command::new("hsetroot")
            .args(["-cover", &abs_str])
            .status()?;
        if status.success() {
            return Ok("hsetroot".to_string());
        }
    }
    Err(anyhow!(
        "No X11 wallpaper setter found. Install `feh`, `nitrogen`, `xwallpaper`, or `hsetroot`."
    ))
}

// =============================================================================
// HELPERS
// =============================================================================

pub fn has_bin(name: &str) -> bool {
    let Some(path_var) = env::var_os("PATH") else {
        return false;
    };
    env::split_paths(&path_var).any(|dir| dir.join(name).is_file())
}

pub fn gsettings_set(schema: &str, key: &str, value: &str) -> Result<()> {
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

pub fn file_uri(abs: &Path) -> String {
    format!("file://{}", percent_encode_file_path(&abs.to_string_lossy()))
}

fn percent_encode_file_path(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for b in path.bytes() {
        match b {
            b'A'..=b'Z'
            | b'a'..=b'z'
            | b'0'..=b'9'
            | b'/'
            | b'-'
            | b'_'
            | b'.'
            | b'~' => out.push(b as char),
            _ => out.push_str(&format!("%{:02X}", b)),
        }
    }
    out
}

fn expand_tilde(s: &str) -> PathBuf {
    let trimmed = s.trim();
    if let Some(rest) = trimmed.strip_prefix("~/") {
        if let Some(home) = dirs::home_dir() {
            return home.join(rest);
        }
    }
    PathBuf::from(trimmed)
}

fn extract_first_shell_token(s: &str) -> String {
    let trimmed = s.trim();
    if let Some(rest) = trimmed.strip_prefix('"') {
        if let Some(end) = rest.find('"') {
            return rest[..end].to_string();
        }
    }
    if let Some(rest) = trimmed.strip_prefix('\'') {
        if let Some(end) = rest.find('\'') {
            return rest[..end].to_string();
        }
    }
    trimmed
        .split_whitespace()
        .next()
        .unwrap_or_default()
        .to_string()
}

fn find_first_image_in_dir(dir: &Path) -> Option<PathBuf> {
    let entries = fs::read_dir(dir).ok()?;
    for entry in entries.flatten() {
        let p = entry.path();
        if let Some(ext) = p.extension().and_then(|e| e.to_str()) {
            let e = ext.to_ascii_lowercase();
            if matches!(e.as_str(), "png" | "jpg" | "jpeg" | "webp" | "jxl") {
                return Some(p);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_desktop_without_panicking() {
        let de = DesktopEnv::detect();
        assert!(!de.display_label().is_empty());
    }

    #[test]
    fn extracts_quoted_and_unquoted_sway_tokens() {
        assert_eq!(
            extract_first_shell_token("\"/home/u/my wall.png\" fill"),
            "/home/u/my wall.png"
        );
        assert_eq!(extract_first_shell_token("~/wall.jpg fill"), "~/wall.jpg");
    }
}
