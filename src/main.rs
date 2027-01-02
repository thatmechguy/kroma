mod color;
mod config;
mod desktop;
mod gnome;
mod matcher;
mod palette;
mod templates;
mod ui;
mod updater;
mod wallhaven;
mod wallpaper;
mod watcher;

use anyhow::{anyhow, Result};
use clap::{Parser, Subcommand, ValueEnum};
use config::{AppConfig, AppearanceMode, SchemeType, SourceFilter};
use desktop::DesktopEnv;
use gnome::{
    apply_palette, install_desktop_integration, reset_gnome_theme, resolve_variant,
    set_desktop_wallpaper, set_watcher_service_enabled,
};
use matcher::{generate_wallpaper_palette, rank_palettes};
use palette::{sync_community_palettes, PaletteRegistry};
use std::path::PathBuf;
use templates::{undo_template, TemplateRegistry, TemplateSource};
use wallhaven::{download_wallpaper, WallhavenQuery};
use wallpaper::analyze_wallpaper;

#[derive(Parser)]
#[command(
    name = "kroma",
    version,
    about = "Kroma — Universal standalone Linux adaptive theme switcher (GNOME, KDE Plasma, XFCE, Cinnamon, MATE, COSMIC, Hyprland, Sway, Niri, i3, and more)"
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Clone, Copy, ValueEnum)]
enum CliSource {
    All,
    Official,
    Community,
    Custom,
}

impl From<CliSource> for SourceFilter {
    fn from(s: CliSource) -> Self {
        match s {
            CliSource::All => SourceFilter::All,
            CliSource::Official => SourceFilter::Official,
            CliSource::Community => SourceFilter::Community,
            CliSource::Custom => SourceFilter::Custom,
        }
    }
}

#[derive(Clone, Copy, ValueEnum)]
enum CliScheme {
    TonalSpot,
    Content,
    FruitSalad,
    Rainbow,
    Monochrome,
    Vibrant,
    #[value(alias = "fidelity")]
    Faithful,
    Soft,
    #[value(alias = "expressive")]
    Dysfunctional,
    #[value(alias = "neutral")]
    Muted,
}

impl From<CliScheme> for SchemeType {
    fn from(s: CliScheme) -> Self {
        match s {
            CliScheme::TonalSpot => SchemeType::TonalSpot,
            CliScheme::Content => SchemeType::Content,
            CliScheme::FruitSalad => SchemeType::FruitSalad,
            CliScheme::Rainbow => SchemeType::Rainbow,
            CliScheme::Monochrome => SchemeType::Monochrome,
            CliScheme::Vibrant => SchemeType::Vibrant,
            CliScheme::Faithful => SchemeType::Faithful,
            CliScheme::Soft => SchemeType::Soft,
            CliScheme::Dysfunctional => SchemeType::Dysfunctional,
            CliScheme::Muted => SchemeType::Muted,
        }
    }
}

#[derive(Clone, Copy, ValueEnum)]
enum CliTemplateSource {
    All,
    Official,
    Community,
}

#[derive(Clone, Copy, ValueEnum)]
enum CliMode {
    Auto,
    Dark,
    Light,
}

impl From<CliMode> for AppearanceMode {
    fn from(m: CliMode) -> Self {
        match m {
            CliMode::Auto => AppearanceMode::Auto,
            CliMode::Dark => AppearanceMode::Dark,
            CliMode::Light => AppearanceMode::Light,
        }
    }
}

#[derive(Subcommand)]
enum Commands {
    /// Launch the standalone Libadwaita GUI (default when no subcommand is passed)
    Gui,

    /// Analyze current (or specified) wallpaper and apply the best-matching theme or adaptive scheme
    Sync {
        #[arg(short, long)]
        wallpaper: Option<PathBuf>,

        #[arg(long)]
        set_wallpaper: bool,

        #[arg(short, long, value_enum)]
        source: Option<CliSource>,

        #[arg(short, long, value_enum)]
        mode: Option<CliMode>,

        #[arg(long)]
        adaptive: bool,

        #[arg(long, value_enum)]
        scheme: Option<CliScheme>,

        #[arg(long)]
        dry_run: bool,
    },

    /// Apply a specific Noctalia palette by name (along with all enabled kroma.* app templates)
    Apply {
        theme: String,

        #[arg(short, long, value_enum)]
        mode: Option<CliMode>,
    },

    /// Search, download, and apply wallpapers from Wallhaven.cc
    Wallhaven {
        #[command(subcommand)]
        action: WallhavenCommands,
    },

    /// Manage official and community kroma.* application templates
    Templates {
        #[command(subcommand)]
        action: TemplateCommands,
    },

    /// Show detected desktop environment / window manager, wallpaper, and active theme info
    Info,

    /// Watch desktop wallpaper changes in real time and switch themes automatically
    Watch,

    /// List available official, community, and custom Noctalia palettes (with match scores for current wallpaper)
    List {
        #[arg(short, long, value_enum, default_value = "all")]
        source: CliSource,

        #[arg(long)]
        search: Option<String>,
    },

    /// Download/update community palettes live from https://api.noctalia.dev/palettes
    Fetch {
        #[arg(long)]
        force: bool,
    },

    /// Remove Kroma CSS overrides and restore default GNOME / Adwaita theme
    Reset,

    /// Install desktop launcher entry, Kroma icon, and optionally enable the background systemd watcher
    Install {
        #[arg(long)]
        enable_watcher: bool,
    },

    /// Check GitHub Releases and update Kroma in place (AppImage or native binary)
    Update {
        /// Only check if a newer release is available without downloading
        #[arg(long)]
        check: bool,
    },
}

#[derive(Subcommand)]
enum WallhavenCommands {
    Search {
        query: Option<String>,

        #[arg(long, default_value = "toplist")]
        sorting: String,

        #[arg(long, default_value = "1920x1080")]
        atleast: String,

        #[arg(long)]
        color: Option<String>,

        #[arg(long, default_value_t = 1)]
        page: u32,
    },

    Random {
        query: Option<String>,

        #[arg(long, default_value = "1920x1080")]
        atleast: String,

        #[arg(long)]
        adaptive: bool,

        #[arg(long, value_enum)]
        scheme: Option<CliScheme>,

        #[arg(long)]
        color: Option<String>,
    },
}

#[derive(Subcommand)]
enum TemplateCommands {
    List {
        #[arg(short, long, value_enum, default_value = "all")]
        source: CliTemplateSource,

        #[arg(short, long)]
        category: Option<String>,

        #[arg(long)]
        enabled: bool,
    },

    Enable {
        template: String,
    },

    Disable {
        template: String,
    },

    Apply,
}

fn main() -> Result<()> {
    let cli = Cli::parse();

    match cli.command.unwrap_or(Commands::Gui) {
        Commands::Gui => {
            let code = ui::run_gui();
            if code != 0 {
                std::process::exit(code);
            }
            Ok(())
        }
        Commands::Sync {
            wallpaper,
            set_wallpaper,
            source,
            mode,
            adaptive,
            scheme,
            dry_run,
        } => {
            let mut cfg = AppConfig::load();
            if let Some(s) = source {
                cfg.source_filter = s.into();
            }
            if let Some(m) = mode {
                cfg.appearance_mode = m.into();
            }
            if let Some(sc) = scheme {
                cfg.scheme_type = sc.into();
            }

            let wp_path = match wallpaper {
                Some(p) => {
                    if set_wallpaper && !dry_run {
                        let backend = set_desktop_wallpaper(&p)?;
                        println!("Set wallpaper via {backend}");
                    }
                    p
                }
                None => desktop::current_wallpaper()?,
            };

            let analysis = analyze_wallpaper(&wp_path)?;
            let variant = resolve_variant(&cfg, Some(analysis.is_dark));

            println!("Wallpaper: {}", wp_path.display());
            println!(
                "Extracted: primary {} | secondary {} | surface {} ({})",
                analysis.primary_accent.to_hex(),
                analysis.secondary_accent.to_hex(),
                analysis.surface_tone.to_hex(),
                if analysis.is_dark { "dark mood" } else { "light mood" }
            );

            if adaptive || scheme.is_some() {
                let pal = generate_wallpaper_palette(&analysis, cfg.scheme_type);
                if dry_run {
                    let r = pal.roles(variant);
                    println!(
                        "[dry-run] {} -> primary {}, secondary {}, tertiary {}, surface {}, variant {}",
                        pal.name, r.primary, r.secondary, r.tertiary, r.surface, r.surface_variant
                    );
                    return Ok(());
                }
                let summary = apply_palette(&pal, variant, Some(&wp_path), &cfg)?;
                cfg.active_theme = Some(pal.name);
                cfg.active_variant = Some(variant);
                cfg.save()?;
                print_apply_summary(&summary, None);
                return Ok(());
            }

            let registry = PaletteRegistry::load_all();
            let ranked = rank_palettes(registry.all(), &analysis, variant, cfg.source_filter);
            if ranked.is_empty() {
                return Err(anyhow!("No palettes matched the selected filter"));
            }

            println!("Top Noctalia matches:");
            for (i, m) in ranked.iter().take(5).enumerate() {
                let r = m.palette.roles(variant);
                println!(
                    "  {}. {:<28} {:5.1}%  [{:<9}]  primary {}  surface {}",
                    i + 1,
                    m.palette.name,
                    m.score,
                    m.palette.source.label(),
                    r.primary,
                    r.surface
                );
            }

            if dry_run {
                return Ok(());
            }

            let best = &ranked[0];
            let summary = apply_palette(best.palette, variant, Some(&wp_path), &cfg)?;
            cfg.active_theme = Some(best.palette.name.clone());
            cfg.active_variant = Some(variant);
            cfg.save()?;
            print_apply_summary(&summary, Some(best.score));
            Ok(())
        }
        Commands::Apply { theme, mode } => {
            let mut cfg = AppConfig::load();
            if let Some(m) = mode {
                cfg.appearance_mode = m.into();
            }
            let registry = PaletteRegistry::load_all();
            let palette = registry.find_by_name(&theme).ok_or_else(|| {
                anyhow!("Theme '{theme}' not found. Run `kroma list` to see available themes.")
            })?;
            let wp_path = desktop::current_wallpaper().ok();
            let variant = resolve_variant(&cfg, None);
            let summary = apply_palette(palette, variant, wp_path.as_deref(), &cfg)?;
            cfg.active_theme = Some(palette.name.clone());
            cfg.active_variant = Some(variant);
            cfg.save()?;
            print_apply_summary(&summary, None);
            Ok(())
        }
        Commands::Wallhaven { action } => handle_wallhaven_cli(action),
        Commands::Templates { action } => handle_templates_cli(action),
        Commands::Info => {
            let de = DesktopEnv::detect();
            let cfg = AppConfig::load();
            println!("Desktop:   {}", de.display_label());
            println!(
                "Wallpaper: {}",
                desktop::current_wallpaper()
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|e| format!("(not detected: {e})"))
            );
            println!(
                "Theme:     {}",
                cfg.active_theme.as_deref().unwrap_or("Default")
            );
            println!("Scheme:    {}", cfg.scheme_type.label());
            println!("Templates: {} enabled", cfg.enabled_templates.len());
            Ok(())
        }
        Commands::Watch => watcher::run_daemon_watcher(),
        Commands::List { source, search } => {
            let cfg = AppConfig::load();
            let registry = PaletteRegistry::load_all();
            let (official, community, custom) = registry.counts();
            println!(
                "Noctalia Palettes: {} total ({} official, {} community, {} custom)",
                official + community + custom,
                official,
                community,
                custom
            );

            let filter: SourceFilter = source.into();
            let wp_analysis = desktop::current_wallpaper()
                .ok()
                .and_then(|p| analyze_wallpaper(&p).ok());
            let variant = resolve_variant(&cfg, wp_analysis.as_ref().map(|w| w.is_dark));

            let q = search.unwrap_or_default().to_lowercase();
            if let Some(analysis) = wp_analysis.as_ref() {
                for m in rank_palettes(registry.all(), analysis, variant, filter) {
                    if !q.is_empty() && !m.palette.name.to_lowercase().contains(&q) {
                        continue;
                    }
                    let r = m.palette.roles(variant);
                    println!(
                        "  {:<30} {:5.1}%  [{:<9}]  primary {}  surface {}",
                        m.palette.name,
                        m.score,
                        m.palette.source.label(),
                        r.primary,
                        r.surface
                    );
                }
            } else {
                for p in registry
                    .all()
                    .iter()
                    .filter(|p| p.source.matches_filter(filter))
                {
                    if !q.is_empty() && !p.name.to_lowercase().contains(&q) {
                        continue;
                    }
                    let r = p.roles(variant);
                    println!(
                        "  {:<30} [{:<9}]  primary {}  surface {}",
                        p.name,
                        p.source.label(),
                        r.primary,
                        r.surface
                    );
                }
            }
            Ok(())
        }
        Commands::Fetch { force } => {
            println!("Syncing community palettes from https://api.noctalia.dev/palettes ...");
            let report = sync_community_palettes(force)?;
            println!(
                "Done: {} palettes in Noctalia catalog, {} newly downloaded/updated.",
                report.catalog_total, report.downloaded_new
            );
            Ok(())
        }
        Commands::Reset => {
            reset_gnome_theme()?;
            let mut cfg = AppConfig::load();
            cfg.active_theme = None;
            cfg.save()?;
            println!("Reset GNOME theme overrides to default Adwaita.");
            Ok(())
        }
        Commands::Install { enable_watcher } => {
            let desktop = install_desktop_integration()?;
            println!("Installed desktop launcher: {}", desktop.display());
            if enable_watcher {
                set_watcher_service_enabled(true)?;
                println!("Enabled and started systemd user service: kroma-watcher.service");
            }
            Ok(())
        }
        Commands::Update { check } => {
            println!("Checking GitHub Releases for Kroma updates...");
            let info = updater::check_for_update()?;
            println!(
                "Installed: v{} | Latest: {} ({})",
                info.current_version,
                info.tag_name,
                if info.is_appimage {
                    "AppImage"
                } else {
                    "Linux x86_64 binary"
                }
            );
            if !info.has_update {
                println!("Kroma is already up to date.");
                return Ok(());
            }
            if check {
                println!("Update available: {}", info.release_url);
                return Ok(());
            }
            println!(
                "Downloading {}...",
                info.asset_name.as_deref().unwrap_or("release")
            );
            let res = updater::perform_update(&info)?;
            println!(
                "Updated Kroma to {} at {}",
                res.installed_version,
                res.target_path.display()
            );
            Ok(())
        }
    }
}

fn handle_wallhaven_cli(action: WallhavenCommands) -> Result<()> {
    let mut cfg = AppConfig::load();
    match action {
        WallhavenCommands::Search {
            query,
            sorting,
            atleast,
            color,
            page,
        } => {
            let q = WallhavenQuery {
                q: query.unwrap_or_default(),
                sorting,
                atleast: if atleast.is_empty() {
                    None
                } else {
                    Some(atleast)
                },
                color,
                page,
                api_key: cfg.wallhaven_api_key.clone(),
                ..Default::default()
            };
            let res = wallhaven::search(&q)?;
            println!(
                "Wallhaven Page {}/{} ({} total matches):",
                res.meta.current_page, res.meta.last_page, res.meta.total
            );
            for wp in &res.data {
                println!(
                    "  {:<8} {:<11} [{:<7}]  {}  {}",
                    wp.id,
                    wp.resolution,
                    wp.category,
                    wp.colors.first().map(String::as_str).unwrap_or("-"),
                    wp.path
                );
            }
            Ok(())
        }
        WallhavenCommands::Random {
            query,
            atleast,
            adaptive,
            scheme,
            color,
        } => {
            if let Some(sc) = scheme {
                cfg.scheme_type = sc.into();
            }
            let q = WallhavenQuery {
                q: query.unwrap_or_default(),
                sorting: "random".to_string(),
                atleast: Some(atleast),
                color,
                api_key: cfg.wallhaven_api_key.clone(),
                ..Default::default()
            };
            let res = wallhaven::search(&q)?;
            let wp = res
                .data
                .first()
                .ok_or_else(|| anyhow!("No Wallhaven wallpapers found for query"))?;

            println!(
                "Downloading wallhaven-{} ({}) from {}...",
                wp.id, wp.resolution, wp.path
            );
            let local_path = download_wallpaper(wp)?;
            let backend = set_desktop_wallpaper(&local_path)?;
            println!("Set wallpaper via {backend}");
            let analysis = analyze_wallpaper(&local_path)?;
            let variant = resolve_variant(&cfg, Some(analysis.is_dark));

            if adaptive || scheme.is_some() {
                let pal = generate_wallpaper_palette(&analysis, cfg.scheme_type);
                let summary = apply_palette(&pal, variant, Some(&local_path), &cfg)?;
                cfg.active_theme = Some(pal.name);
                cfg.active_variant = Some(variant);
                cfg.save()?;
                print_apply_summary(&summary, None);
            } else {
                let registry = PaletteRegistry::load_all();
                let ranked = rank_palettes(registry.all(), &analysis, variant, cfg.source_filter);
                let best = ranked
                    .first()
                    .ok_or_else(|| anyhow!("No matching palette"))?;
                let summary = apply_palette(best.palette, variant, Some(&local_path), &cfg)?;
                cfg.active_theme = Some(best.palette.name.clone());
                cfg.active_variant = Some(variant);
                cfg.save()?;
                print_apply_summary(&summary, Some(best.score));
            }
            Ok(())
        }
    }
}

fn handle_templates_cli(action: TemplateCommands) -> Result<()> {
    let tpl_reg = TemplateRegistry::global();
    let mut cfg = AppConfig::load();

    match action {
        TemplateCommands::List {
            source,
            category,
            enabled,
        } => {
            let (official, community) = tpl_reg.counts();
            let enabled_count = templates::count_enabled(tpl_reg, &cfg);
            println!(
                "Kroma Application Templates: {} total ({} official, {} community, {} enabled)",
                official + community,
                official,
                community,
                enabled_count
            );

            let cat_filter = category.map(|c| c.to_lowercase());
            for tpl in tpl_reg.all() {
                match source {
                    CliTemplateSource::All => {}
                    CliTemplateSource::Official if tpl.source != TemplateSource::Official => continue,
                    CliTemplateSource::Community if tpl.source != TemplateSource::Community => {
                        continue
                    }
                    _ => {}
                }
                if let Some(cf) = &cat_filter {
                    if tpl.category.to_lowercase() != *cf {
                        continue;
                    }
                }
                let is_on = cfg.is_template_enabled(&tpl.id);
                if enabled && !is_on {
                    continue;
                }
                println!(
                    "  [{}] {:<24} {:<24} [{:<9}] {:<10} -> {}",
                    if is_on { "x" } else { " " },
                    tpl.id,
                    tpl.name,
                    tpl.source.label(),
                    tpl.category_label(),
                    tpl.primary_output_preview()
                );
            }
            Ok(())
        }
        TemplateCommands::Enable { template } => {
            let tpl = tpl_reg.find(&template).ok_or_else(|| {
                anyhow!("Template '{template}' not found. Run `kroma templates list` to see available templates.")
            })?;
            cfg.set_template_enabled(&tpl.id, true);
            cfg.save()?;
            println!("Enabled template '{}' [{}].", tpl.name, tpl.source.label());
            Ok(())
        }
        TemplateCommands::Disable { template } => {
            let tpl = tpl_reg.find(&template).ok_or_else(|| {
                anyhow!("Template '{template}' not found. Run `kroma templates list` to see available templates.")
            })?;
            cfg.set_template_enabled(&tpl.id, false);
            cfg.save()?;
            let removed = undo_template(tpl).unwrap_or(0);
            if removed > 0 {
                println!(
                    "Disabled template '{}' (removed {} theme file{}).",
                    tpl.name,
                    removed,
                    if removed == 1 { "" } else { "s" }
                );
            } else {
                println!("Disabled template '{}'.", tpl.name);
            }
            Ok(())
        }
        TemplateCommands::Apply => {
            let pal_reg = PaletteRegistry::load_all();
            let wp_path = desktop::current_wallpaper().ok();
            let theme_name = cfg.active_theme.as_deref().unwrap_or("Noctalia");
            let pal = pal_reg
                .find_by_name(theme_name)
                .ok_or_else(|| anyhow!("Active theme '{theme_name}' not found"))?;
            let variant = resolve_variant(&cfg, None);
            let summary = apply_palette(pal, variant, wp_path.as_deref(), &cfg)?;
            print_apply_summary(&summary, None);
            Ok(())
        }
    }
}

fn print_apply_summary(summary: &gnome::ApplySummary, score: Option<f32>) {
    match score {
        Some(sc) => println!(
            "Applied '{}' ({:?}, {:.1}% match, GNOME accent: {})",
            summary.theme_name, summary.variant, sc, summary.gnome_accent
        ),
        None => println!(
            "Applied '{}' ({:?}, GNOME accent: {})",
            summary.theme_name, summary.variant, summary.gnome_accent
        ),
    }
    if !summary.templates_applied.is_empty() {
        println!(
            "Updated {} app templates: {}",
            summary.templates_applied.len(),
            summary.templates_applied.join(", ")
        );
    }
    for (name, err) in &summary.template_errors {
        eprintln!("  [warn] Template '{name}': {err}");
    }
}
