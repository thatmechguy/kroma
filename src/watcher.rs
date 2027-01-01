use crate::config::AppConfig;
use crate::desktop::{self, DesktopEnv, DesktopKind};
use crate::gnome::{apply_palette, resolve_variant};
use crate::matcher::rank_palettes;
use crate::palette::PaletteRegistry;
use crate::wallpaper::analyze_wallpaper;
use anyhow::Result;
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Headless universal wallpaper watcher daemon supporting GNOME, Cinnamon, MATE, XFCE,
/// KDE Plasma, COSMIC, Hyprland, Sway, Niri, Labwc, and X11 WMs.
pub fn run_daemon_watcher() -> Result<()> {
    let de = DesktopEnv::detect();
    println!(
        "Kroma watcher started on {} — monitoring wallpaper changes...",
        de.display_label()
    );

    if let Err(err) = sync_once_and_log() {
        eprintln!("[kroma] Initial sync skipped: {err}");
    }

    let stop = Arc::new(AtomicBool::new(false));
    watch_loop(stop, |_new_path| {
        if let Err(err) = sync_once_and_log() {
            eprintln!("[kroma] Failed to sync wallpaper theme: {err}");
        }
    });
    Ok(())
}

fn sync_once_and_log() -> Result<()> {
    let mut config = AppConfig::load();
    let registry = PaletteRegistry::load_all();
    let wp_path = desktop::current_wallpaper()?;
    let analysis = analyze_wallpaper(&wp_path)?;
    let variant = resolve_variant(&config, Some(analysis.is_dark));

    let ranked = rank_palettes(registry.all(), &analysis, variant, config.source_filter);
    let best = ranked
        .first()
        .ok_or_else(|| anyhow::anyhow!("No palettes matched current filter"))?;

    let summary = apply_palette(best.palette, variant, Some(&wp_path), &config)?;
    config.active_theme = Some(best.palette.name.clone());
    config.active_variant = Some(variant);
    config.last_wallpaper = Some(wp_path.to_string_lossy().into_owned());
    let _ = config.save();

    println!(
        "[kroma] Wallpaper '{}' -> '{}' ({}, {:.1}% match, +{} app templates)",
        wp_path.display(),
        summary.theme_name,
        best.palette.source.label(),
        best.score,
        summary.templates_applied.len()
    );
    Ok(())
}

/// Event-driven background wallpaper watcher used by the GUI across any DE or WM.
pub struct BackgroundWatcher {
    stop_flag: Arc<AtomicBool>,
}

impl BackgroundWatcher {
    pub fn spawn<F>(on_wallpaper_change: F) -> Self
    where
        F: Fn(PathBuf) + Send + 'static,
    {
        let stop_flag = Arc::new(AtomicBool::new(false));
        let flag_clone = Arc::clone(&stop_flag);
        std::thread::spawn(move || watch_loop(flag_clone, on_wallpaper_change));
        Self { stop_flag }
    }
}

impl Drop for BackgroundWatcher {
    fn drop(&mut self) {
        self.stop_flag.store(true, Ordering::Relaxed);
    }
}

fn watch_loop<F>(stop_flag: Arc<AtomicBool>, on_change: F)
where
    F: Fn(PathBuf),
{
    let de = DesktopEnv::detect();

    // 1. Prefer true zero-CPU event-driven monitors where supported by the DE
    let gsettings_schema = match de.kind {
        DesktopKind::Gnome | DesktopKind::Budgie => Some(("org.gnome.desktop.background", "picture-uri")),
        DesktopKind::Cinnamon => Some(("org.cinnamon.desktop.background", "picture-uri")),
        DesktopKind::Mate => Some(("org.mate.background", "picture-filename")),
        _ => None,
    };

    if let Some((schema, needle)) = gsettings_schema {
        if run_line_monitor("gsettings", &["monitor", schema], needle, &stop_flag, &on_change) {
            return;
        }
    }

    if de.kind == DesktopKind::Xfce && desktop::has_bin("xfconf-query") {
        if run_line_monitor(
            "xfconf-query",
            &["-c", "xfce4-desktop", "-m"],
            "last-image",
            &stop_flag,
            &on_change,
        ) {
            return;
        }
    }

    // 2. Lightweight universal fallback for KDE Plasma, COSMIC, Hyprland, Sway, Niri, Labwc, i3, etc.
    let mut last_path = desktop::current_wallpaper().ok();
    while !stop_flag.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_secs(2));
        if stop_flag.load(Ordering::Relaxed) {
            break;
        }
        if let Ok(path) = desktop::current_wallpaper() {
            if last_path.as_ref() != Some(&path) {
                last_path = Some(path.clone());
                on_change(path);
            }
        }
    }
}

fn run_line_monitor<F>(
    bin: &str,
    args: &[&str],
    filter_needle: &str,
    stop_flag: &Arc<AtomicBool>,
    on_change: &F,
) -> bool
where
    F: Fn(PathBuf),
{
    let Ok(mut child) = Command::new(bin)
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    else {
        return false;
    };

    let Some(stdout) = child.stdout.take() else {
        let _ = child.kill();
        return false;
    };

    let reader = BufReader::new(stdout);
    let mut last_path = desktop::current_wallpaper().ok();
    let mut last_trigger = Instant::now() - Duration::from_secs(5);

    for line in reader.lines().map_while(Result::ok) {
        if stop_flag.load(Ordering::Relaxed) {
            break;
        }
        if !line.contains(filter_needle) {
            continue;
        }
        if last_trigger.elapsed() < Duration::from_millis(450) {
            continue;
        }
        std::thread::sleep(Duration::from_millis(160));
        last_trigger = Instant::now();

        if let Ok(path) = desktop::current_wallpaper() {
            if last_path.as_ref() != Some(&path) {
                last_path = Some(path.clone());
                on_change(path);
            }
        }
    }

    let _ = child.kill();
    let _ = child.wait();
    true
}
