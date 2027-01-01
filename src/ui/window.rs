use crate::config::{AppConfig, AppearanceMode, SchemeType, SourceFilter, ThemeVariant, APP_ID};
use crate::desktop::{self, DesktopEnv};
use crate::gnome::{
    apply_palette, disable_gnome_shell_theme, install_desktop_integration,
    is_user_theme_extension_installed, is_watcher_service_enabled, render_gtk4_css,
    reset_gnome_theme, resolve_variant, set_desktop_wallpaper, set_watcher_service_enabled,
    ApplySummary,
};
use crate::matcher::{generate_wallpaper_palette, rank_palettes};
use crate::palette::{sync_community_palettes, Palette, PaletteRegistry, PaletteSource, SyncReport};
use crate::templates::{
    apply_single_template, count_enabled, detect_installed_template_ids, undo_template,
    RenderContext, TemplateRegistry, TemplateSource,
};
use crate::updater::{
    self, UpdateInfo, UpdateResult, CURRENT_VERSION,
};
use crate::wallhaven::{
    self, cached_full_path, cached_thumbnail_path, download_preview, download_thumbnail,
    download_wallpaper, WallhavenQuery, WallhavenSearchResult, WallhavenWallpaper,
};
use crate::wallpaper::{analyze_wallpaper, decode_to_temp_png_if_jxl, WallpaperAnalysis};
use crate::watcher::BackgroundWatcher;

use adw::prelude::*;
use gtk4 as gtk;
use gtk::gdk;
use gtk::glib;
use libadwaita as adw;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;

const BASE_APP_CSS: &str = r#"
.kroma-hero {
    border-radius: 18px;
    padding: 20px;
    background-color: var(--card-bg-color, @card_bg_color);
    border: 1px solid alpha(currentColor, 0.09);
}

.kroma-thumb-frame {
    border-radius: 12px;
    overflow: hidden;
    border: 1px solid alpha(currentColor, 0.14);
}

.kroma-swatch {
    min-width: 26px;
    min-height: 26px;
    border-radius: 999px;
    border: 2px solid alpha(currentColor, 0.18);
}

.kroma-scheme-swatch {
    min-width: 22px;
    min-height: 22px;
    border-radius: 6px;
    border: 1px solid alpha(currentColor, 0.18);
}

.kroma-card {
    border-radius: 16px;
    padding: 12px;
    border: 2px solid transparent;
    transition: all 150ms ease;
}

.kroma-card:hover {
    border-color: alpha(@accent_bg_color, 0.55);
}

.kroma-card-active {
    border-color: @accent_bg_color;
}

.kroma-wh-card {
    border-radius: 16px;
    padding: 10px;
    background-color: var(--card-bg-color, @card_bg_color);
    border: 1px solid alpha(currentColor, 0.09);
}

.kroma-pill {
    font-size: 11px;
    font-weight: 700;
    padding: 2px 8px;
    border-radius: 999px;
}

.kroma-pill-official {
    background-color: alpha(@accent_bg_color, 0.22);
    color: @accent_color;
}

.kroma-pill-community {
    background-color: alpha(currentColor, 0.10);
}

.kroma-pill-custom {
    background-color: alpha(@success_color, 0.22);
}

.kroma-pill-installed {
    background-color: alpha(@success_color, 0.20);
    color: @success_color;
}

.kroma-pill-score {
    background-color: alpha(@accent_bg_color, 0.16);
    color: @accent_color;
}

.kroma-mini-dot {
    min-width: 14px;
    min-height: 14px;
    border-radius: 999px;
}

.kroma-mini-bar {
    min-height: 8px;
    border-radius: 999px;
}

.kroma-filter-btn {
    border-radius: 999px;
    padding: 4px 12px;
    font-weight: 600;
}

.kroma-tpl-row {
    padding: 10px 14px;
}

.kroma-thumb-btn {
    padding: 0;
    border-radius: 12px;
    border: 2px solid transparent;
    background: transparent;
    transition: border-color 150ms ease, opacity 150ms ease;
}

.kroma-thumb-btn:hover {
    border-color: alpha(@accent_bg_color, 0.78);
}

.kroma-preview-stage {
    background-color: rgba(10, 11, 15, 0.94);
    border-radius: 14px;
    border: 1px solid alpha(currentColor, 0.10);
}

.kroma-preview-loading {
    background-color: rgba(16, 18, 24, 0.84);
    color: #f4f6fb;
    border-radius: 999px;
    padding: 6px 14px;
    border: 1px solid rgba(255, 255, 255, 0.14);
}

.kroma-preview-bar {
    padding: 12px 16px;
    border-top: 1px solid alpha(currentColor, 0.10);
}
"#;

#[derive(Clone, Copy, PartialEq, Eq)]
enum SortOrder {
    BestMatch,
    Alphabetical,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TemplateSourceFilter {
    All,
    Official,
    Community,
    EnabledOnly,
}

/// Event-driven worker -> GTK main-thread messages (zero polling timers, 0.00% idle CPU).
enum UiEvent {
    WallpaperChanged(PathBuf),
    ThemeApplied {
        result: Result<ApplySummary, String>,
        score: Option<f32>,
    },
    SingleTemplateApplied {
        name: String,
        theme_name: String,
        result: Result<(), String>,
    },
    PalettesSynced(Result<SyncReport, String>),
    WallhavenSearchDone(Result<WallhavenSearchResult, String>),
    WallhavenThumbReady {
        generation: u64,
        index: usize,
        path: PathBuf,
    },
    WallhavenDownloaded {
        result: Result<PathBuf, String>,
        use_adaptive: bool,
    },
    WallhavenPreviewReady {
        token: u64,
        result: Result<PathBuf, String>,
    },
    WallhavenSavedOnly {
        id: String,
        result: Result<PathBuf, String>,
    },
    UpdateChecked(Result<UpdateInfo, String>),
    UpdateCompleted(Result<UpdateResult, String>),
}

thread_local! {
    static UI_DISPATCH: RefCell<Option<Rc<dyn Fn(UiEvent)>>> = RefCell::new(None);
}

fn post_ui_event(event: UiEvent) {
    glib::MainContext::default().invoke(move || {
        UI_DISPATCH.with(|slot| {
            if let Some(handler) = slot.borrow().as_ref() {
                handler(event);
            }
        });
    });
}

struct WallhavenPreviewSession {
    token: u64,
    current_index: usize,
    title_widget: adw::WindowTitle,
    picture: gtk::Picture,
    loading_box: gtk::Box,
    loading_spinner: gtk::Spinner,
    swatches_box: gtk::Box,
    prev_btn: gtk::Button,
    next_btn: gtk::Button,
}

struct UpdateDialogSession {
    status_label: gtk::Label,
    spinner: gtk::Spinner,
    action_btn: gtk::Button,
    restart_btn: gtk::Button,
    updated_path: Rc<RefCell<Option<PathBuf>>>,
}

struct AppState {
    config: AppConfig,
    registry: PaletteRegistry,
    /// Lazily populated when the App Theming tab is first opened (saves RAM & startup time).
    installed_template_ids: Option<HashSet<String>>,
    wallpaper: Option<WallpaperAnalysis>,
    dynamic_palette: Option<Palette>,

    // Lazy dirty flags so hidden tabs never waste CPU/RAM rebuilding widgets
    themes_dirty: bool,
    templates_dirty: bool,
    templates_initialized: bool,

    theme_search: String,
    sort_order: SortOrder,
    tpl_source_filter: TemplateSourceFilter,
    tpl_category_filter: String,
    tpl_search: String,
    tpl_installed_only: bool,

    // Wallhaven state
    wh_query: WallhavenQuery,
    wh_filter_by_theme_color: bool,
    wh_results: Vec<WallhavenWallpaper>,
    wh_thumb_pics: Vec<gtk::Picture>,
    wh_generation: u64,
    wh_last_page: u32,
    wh_total: u64,
    wh_loaded_once: bool,
    wh_fetching: bool,
    wh_preview: Option<WallhavenPreviewSession>,
    wh_preview_token: u64,
    update_dialog: Option<UpdateDialogSession>,
    update_checking: bool,

    live_theme_provider: gtk::CssProvider,
    hero_swatch_provider: gtk::CssProvider,
    dynamic_card_provider: gtk::CssProvider,
    wh_color_provider: gtk::CssProvider,
    preview_color_provider: gtk::CssProvider,
    _watcher: Option<BackgroundWatcher>,
}

struct UiRefs {
    window: adw::ApplicationWindow,
    toast_overlay: adw::ToastOverlay,
    view_stack: adw::ViewStack,

    // Wallpaper / Overview section
    wallpaper_picture: gtk::Picture,
    wallpaper_name_label: gtk::Label,
    wallpaper_meta_label: gtk::Label,
    swatch_box: gtk::Box,
    top_match_label: gtk::Label,
    apply_best_btn: gtk::Button,
    apply_adaptive_btn: gtk::Button,
    scheme_desc_label: gtk::Label,
    scheme_preview_box: gtk::Box,
    active_summary_title: gtk::Label,
    active_summary_subtitle: gtk::Label,

    // Wallhaven section
    wh_scroll: gtk::ScrolledWindow,
    wh_search_entry: gtk::SearchEntry,
    wh_spinner: gtk::Spinner,
    wh_status_label: gtk::Label,
    wh_prev_btn: gtk::Button,
    wh_next_btn: gtk::Button,
    wh_bottom_page_label: gtk::Label,
    wh_bottom_prev_btn: gtk::Button,
    wh_bottom_next_btn: gtk::Button,
    wh_flow_box: gtk::FlowBox,

    // Themes section
    flow_box: gtk::FlowBox,
    theme_count_label: gtk::Label,
    btn_all: gtk::ToggleButton,
    btn_official: gtk::ToggleButton,
    btn_community: gtk::ToggleButton,
    btn_custom: gtk::ToggleButton,

    // App Theming (Templates) section
    tpl_summary_label: gtk::Label,
    tpl_count_label: gtk::Label,
    tpl_list_box: gtk::ListBox,
    tpl_btn_all: gtk::ToggleButton,
    tpl_btn_official: gtk::ToggleButton,
    tpl_btn_community: gtk::ToggleButton,
    tpl_btn_enabled: gtk::ToggleButton,
    cat_dropdown: gtk::DropDown,
    cat_keys: RefCell<Vec<String>>,
}

pub fn build_main_window(app: &adw::Application) {
    let display = gdk::Display::default().expect("Could not connect to a display");

    let base_provider = gtk::CssProvider::new();
    base_provider.load_from_string(BASE_APP_CSS);
    gtk::style_context_add_provider_for_display(
        &display,
        &base_provider,
        gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
    );

    let live_theme_provider = gtk::CssProvider::new();
    gtk::style_context_add_provider_for_display(
        &display,
        &live_theme_provider,
        gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 1,
    );

    let hero_swatch_provider = gtk::CssProvider::new();
    gtk::style_context_add_provider_for_display(
        &display,
        &hero_swatch_provider,
        gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 2,
    );

    let dynamic_card_provider = gtk::CssProvider::new();
    gtk::style_context_add_provider_for_display(
        &display,
        &dynamic_card_provider,
        gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 3,
    );

    let wh_color_provider = gtk::CssProvider::new();
    gtk::style_context_add_provider_for_display(
        &display,
        &wh_color_provider,
        gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 4,
    );

    let preview_color_provider = gtk::CssProvider::new();
    gtk::style_context_add_provider_for_display(
        &display,
        &preview_color_provider,
        gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 5,
    );

    let config = AppConfig::load();
    let registry = PaletteRegistry::load_all();
    let de = DesktopEnv::detect();

    let wallpaper = desktop::current_wallpaper()
        .ok()
        .and_then(|p| analyze_wallpaper(&p).ok());
    let dynamic_palette = wallpaper
        .as_ref()
        .map(|w| generate_wallpaper_palette(w, config.scheme_type));

    let mut wh_query = WallhavenQuery::default();
    wh_query.api_key = config.wallhaven_api_key.clone();

    let state = Rc::new(RefCell::new(AppState {
        config,
        registry,
        installed_template_ids: None,
        wallpaper,
        dynamic_palette,
        themes_dirty: true,
        templates_dirty: true,
        templates_initialized: false,
        theme_search: String::new(),
        sort_order: SortOrder::BestMatch,
        tpl_source_filter: TemplateSourceFilter::All,
        tpl_category_filter: "all".to_string(),
        tpl_search: String::new(),
        tpl_installed_only: false,
        wh_query,
        wh_filter_by_theme_color: false,
        wh_results: Vec::new(),
        wh_thumb_pics: Vec::new(),
        wh_generation: 0,
        wh_last_page: 1,
        wh_total: 0,
        wh_loaded_once: false,
        wh_fetching: false,
        wh_preview: None,
        wh_preview_token: 0,
        update_dialog: None,
        update_checking: false,
        live_theme_provider,
        hero_swatch_provider,
        dynamic_card_provider,
        wh_color_provider,
        preview_color_provider,
        _watcher: None,
    }));

    let window = adw::ApplicationWindow::builder()
        .application(app)
        .title("Kroma — Adaptive Linux Theme Switcher")
        .icon_name(APP_ID)
        .default_width(1120)
        .default_height(780)
        .build();

    let toast_overlay = adw::ToastOverlay::new();
    let toolbar_view = adw::ToolbarView::new();
    let view_stack = adw::ViewStack::new();

    // --- Header Bar ---
    let header = adw::HeaderBar::new();
    let view_switcher = adw::ViewSwitcher::builder()
        .stack(&view_stack)
        .policy(adw::ViewSwitcherPolicy::Wide)
        .build();
    header.set_title_widget(Some(&view_switcher));

    let sync_btn = gtk::Button::builder()
        .label("Match Wallpaper")
        .css_classes(["suggested-action", "pill"])
        .tooltip_text("Extract colors from current GNOME wallpaper and apply best matching palette")
        .build();
    header.pack_start(&sync_btn);

    let mode_strings = gtk::StringList::new(&["Auto", "Dark", "Light"]);
    let mode_dropdown = gtk::DropDown::builder()
        .model(&mode_strings)
        .tooltip_text("Color scheme variant")
        .build();
    let init_mode_idx = match state.borrow().config.appearance_mode {
        AppearanceMode::Auto => 0,
        AppearanceMode::Dark => 1,
        AppearanceMode::Light => 2,
    };
    mode_dropdown.set_selected(init_mode_idx);
    header.pack_end(&mode_dropdown);

    let menu_popover = gtk::Popover::new();
    let menu_box = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(8)
        .margin_top(10)
        .margin_bottom(10)
        .margin_start(12)
        .margin_end(12)
        .width_request(250)
        .build();

    let sync_api_btn = gtk::Button::builder()
        .label("Sync Community Themes (API)")
        .build();
    let check_update_menu_btn = gtk::Button::builder()
        .label(format!("Check for Updates (v{CURRENT_VERSION})"))
        .build();
    let install_desktop_btn = gtk::Button::builder()
        .label("Install App Launcher (.desktop)")
        .build();
    let reset_btn = gtk::Button::builder()
        .label("Reset Desktop Theme to Default")
        .css_classes(["destructive-action"])
        .build();

    menu_box.append(&sync_api_btn);
    menu_box.append(&check_update_menu_btn);
    menu_box.append(&install_desktop_btn);
    menu_box.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
    menu_box.append(&reset_btn);
    menu_popover.set_child(Some(&menu_box));

    let menu_btn = gtk::MenuButton::builder()
        .icon_name("open-menu-symbolic")
        .popover(&menu_popover)
        .tooltip_text("Actions")
        .build();
    header.pack_end(&menu_btn);

    let update_header_btn = gtk::Button::builder()
        .icon_name("software-update-available-symbolic")
        .tooltip_text(format!("Check for Kroma updates (current: v{CURRENT_VERSION})"))
        .build();
    header.pack_end(&update_header_btn);

    toolbar_view.add_top_bar(&header);

    // =========================================================================
    // SECTION 1: WALLPAPER & OVERVIEW
    // =========================================================================
    let overview_scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vexpand(true)
        .build();
    let overview_clamp = adw::Clamp::builder()
        .maximum_size(1040)
        .margin_top(20)
        .margin_bottom(28)
        .margin_start(20)
        .margin_end(20)
        .build();
    let overview_box = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(18)
        .build();

    // Wallpaper Hero Card
    let hero_box = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(22)
        .css_classes(["kroma-hero"])
        .build();

    let wallpaper_picture = gtk::Picture::builder()
        .width_request(280)
        .height_request(164)
        .can_shrink(true)
        .content_fit(gtk::ContentFit::Cover)
        .css_classes(["kroma-thumb-frame"])
        .build();

    let wallpaper_preview_btn = gtk::Button::builder()
        .has_frame(false)
        .child(&wallpaper_picture)
        .valign(gtk::Align::Center)
        .tooltip_text("Click to preview current wallpaper")
        .css_classes(["kroma-thumb-btn"])
        .build();
    wallpaper_preview_btn.set_cursor_from_name(Some("pointer"));

    let hero_info = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(8)
        .hexpand(true)
        .valign(gtk::Align::Center)
        .build();

    hero_info.append(
        &gtk::Label::builder()
            .label(format!("CURRENT WALLPAPER · {}", de.display_label().to_uppercase()))
            .xalign(0.0)
            .css_classes(["caption-heading", "dim-label"])
            .build(),
    );

    let wallpaper_name_label = gtk::Label::builder()
        .label("Detecting wallpaper...")
        .xalign(0.0)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .css_classes(["title-2"])
        .build();

    let wallpaper_meta_label = gtk::Label::builder()
        .label("")
        .xalign(0.0)
        .ellipsize(gtk::pango::EllipsizeMode::Middle)
        .css_classes(["caption", "dim-label"])
        .build();

    let swatch_box = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(8)
        .margin_top(2)
        .build();

    let top_match_label = gtk::Label::builder()
        .label("")
        .xalign(0.0)
        .margin_top(4)
        .css_classes(["heading"])
        .build();

    let hero_actions = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(10)
        .margin_top(6)
        .build();

    let apply_best_btn = gtk::Button::builder()
        .label("Apply Best Match")
        .css_classes(["suggested-action", "pill"])
        .build();
    let pick_wp_btn = gtk::Button::builder()
        .label("Local File…")
        .css_classes(["pill"])
        .build();
    let jump_wh_btn = gtk::Button::builder()
        .label("Browse Wallhaven")
        .css_classes(["pill"])
        .build();

    hero_actions.append(&apply_best_btn);
    hero_actions.append(&pick_wp_btn);
    hero_actions.append(&jump_wh_btn);

    hero_info.append(&wallpaper_name_label);
    hero_info.append(&wallpaper_meta_label);
    hero_info.append(&swatch_box);
    hero_info.append(&top_match_label);
    hero_info.append(&hero_actions);

    hero_box.append(&wallpaper_preview_btn);
    hero_box.append(&hero_info);
    overview_box.append(&hero_box);

    // Dynamic Scheme Type Card
    let scheme_card = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(18)
        .css_classes(["kroma-hero"])
        .build();

    let scheme_left = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(6)
        .hexpand(true)
        .valign(gtk::Align::Center)
        .build();

    scheme_left.append(
        &gtk::Label::builder()
            .label("DYNAMIC SCHEME TYPE (MATERIAL YOU)")
            .xalign(0.0)
            .css_classes(["caption-heading", "dim-label"])
            .build(),
    );

    let scheme_title_row = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(12)
        .build();

    let scheme_labels: Vec<&str> = SchemeType::ALL.iter().map(|s| s.label()).collect();
    let scheme_model = gtk::StringList::new(&scheme_labels);
    let scheme_dropdown = gtk::DropDown::builder()
        .model(&scheme_model)
        .selected(state.borrow().config.scheme_type.index())
        .valign(gtk::Align::Center)
        .build();

    let scheme_preview_box = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(6)
        .valign(gtk::Align::Center)
        .build();

    scheme_title_row.append(&scheme_dropdown);
    scheme_title_row.append(&scheme_preview_box);
    scheme_left.append(&scheme_title_row);

    let scheme_desc_label = gtk::Label::builder()
        .label(state.borrow().config.scheme_type.description())
        .xalign(0.0)
        .css_classes(["caption", "dim-label"])
        .build();
    scheme_left.append(&scheme_desc_label);

    let apply_adaptive_btn = gtk::Button::builder()
        .label("Apply Adaptive Scheme")
        .valign(gtk::Align::Center)
        .css_classes(["suggested-action", "pill"])
        .build();

    scheme_card.append(&scheme_left);
    scheme_card.append(&apply_adaptive_btn);
    overview_box.append(&scheme_card);

    // Active Configuration Card
    let active_card = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(16)
        .css_classes(["kroma-hero"])
        .build();

    let active_text_box = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(4)
        .hexpand(true)
        .valign(gtk::Align::Center)
        .build();
    active_text_box.append(
        &gtk::Label::builder()
            .label("ACTIVE CONFIGURATION")
            .xalign(0.0)
            .css_classes(["caption-heading", "dim-label"])
            .build(),
    );
    let active_summary_title = gtk::Label::builder()
        .label("Default GNOME / Adwaita")
        .xalign(0.0)
        .css_classes(["title-3"])
        .build();
    let active_summary_subtitle = gtk::Label::builder()
        .label("")
        .xalign(0.0)
        .css_classes(["caption", "dim-label"])
        .build();
    active_text_box.append(&active_summary_title);
    active_text_box.append(&active_summary_subtitle);

    let jump_themes_btn = gtk::Button::builder()
        .label("Browse Themes")
        .valign(gtk::Align::Center)
        .css_classes(["pill"])
        .build();
    let jump_apps_btn = gtk::Button::builder()
        .label("App Templates")
        .valign(gtk::Align::Center)
        .css_classes(["pill"])
        .build();

    active_card.append(&active_text_box);
    active_card.append(&jump_themes_btn);
    active_card.append(&jump_apps_btn);
    overview_box.append(&active_card);

    // PreferencesGroup
    let prefs_group = adw::PreferencesGroup::builder()
        .title("Wallpaper Automation & Desktop Integration")
        .description(format!(
            "Detected: {} — Kroma applies GTK, Qt/KDE, compositor, and kroma.* app templates",
            de.display_label()
        ))
        .build();

    let auto_watch_row = adw::SwitchRow::builder()
        .title("Auto-Switch on Wallpaper Change")
        .subtitle("Automatically match and apply the closest theme while Kroma is running")
        .active(state.borrow().config.auto_watch)
        .build();
    let brightness_row = adw::SwitchRow::builder()
        .title("Auto Dark / Light from Wallpaper Brightness")
        .subtitle("When Appearance Mode is Auto, select Dark or Light based on wallpaper luminance")
        .active(state.borrow().config.detect_mode_from_wallpaper)
        .build();
    let daemon_row = adw::SwitchRow::builder()
        .title("Background Autostart Watcher (systemd)")
        .subtitle("Run kroma-watcher.service in the background even when closed")
        .active(is_watcher_service_enabled())
        .build();
    let gnome_accent_row = adw::SwitchRow::builder()
        .title("Sync Native GNOME Accent Color")
        .subtitle("Map the active primary color to GNOME's system accent-color")
        .active(state.borrow().config.apply_gnome_accent)
        .build();
    let shell_subtitle = if is_user_theme_extension_installed() {
        "Apply Kroma theme to top bar, Quick Settings, calendar, dash & overview (User Themes detected)"
    } else {
        "Write ~/.local/share/themes/Kroma/gnome-shell/gnome-shell.css (install & enable GNOME 'User Themes' extension to activate)"
    };
    let gnome_shell_row = adw::SwitchRow::builder()
        .title("GNOME Shell Theme (Kroma)")
        .subtitle(shell_subtitle)
        .active(state.borrow().config.apply_gnome_shell)
        .build();
    let wh_apikey_row = adw::PasswordEntryRow::builder()
        .title("Wallhaven API Key (Optional)")
        .text(
            state
                .borrow()
                .config
                .wallhaven_api_key
                .as_deref()
                .unwrap_or(""),
        )
        .build();

    prefs_group.add(&auto_watch_row);
    prefs_group.add(&brightness_row);
    prefs_group.add(&daemon_row);
    if de.is_gnome_family() {
        prefs_group.add(&gnome_accent_row);
        prefs_group.add(&gnome_shell_row);
    }
    prefs_group.add(&wh_apikey_row);
    overview_box.append(&prefs_group);

    overview_clamp.set_child(Some(&overview_box));
    overview_scroll.set_child(Some(&overview_clamp));
    let overview_page = view_stack.add_titled(&overview_scroll, Some("wallpaper"), "Wallpaper");
    overview_page.set_icon_name(Some("image-x-generic-symbolic"));

    // =========================================================================
    // SECTION 2: WALLHAVEN WALLPAPER BROWSER
    // =========================================================================
    let wh_scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vexpand(true)
        .build();
    let wh_clamp = adw::Clamp::builder()
        .maximum_size(1200)
        .margin_top(18)
        .margin_bottom(28)
        .margin_start(18)
        .margin_end(18)
        .build();
    let wh_box = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(14)
        .build();

    let wh_search_row = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(10)
        .build();

    let wh_search_entry = gtk::SearchEntry::builder()
        .placeholder_text("Search Wallhaven (e.g. cyberpunk, forest, minimal, nord, space, anime)…")
        .hexpand(true)
        .build();
    let wh_fetch_btn = gtk::Button::builder()
        .label("Search")
        .css_classes(["suggested-action", "pill"])
        .build();
    let wh_random_btn = gtk::Button::builder()
        .label("Random")
        .icon_name("media-playlist-shuffle-symbolic")
        .css_classes(["pill"])
        .build();

    wh_search_row.append(&wh_search_entry);
    wh_search_row.append(&wh_fetch_btn);
    wh_search_row.append(&wh_random_btn);
    wh_box.append(&wh_search_row);

    let wh_filter_row = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(8)
        .build();

    let wh_sort_model = gtk::StringList::new(&[
        "Sort: Toplist",
        "Sort: Favorites",
        "Sort: Views",
        "Sort: Latest",
        "Sort: Random",
        "Sort: Relevance",
    ]);
    let wh_sort_dd = gtk::DropDown::builder().model(&wh_sort_model).build();

    let wh_cat_model = gtk::StringList::new(&[
        "General + Anime",
        "General",
        "Anime",
        "All Categories",
        "People",
    ]);
    let wh_cat_dd = gtk::DropDown::builder().model(&wh_cat_model).build();

    let wh_res_model =
        gtk::StringList::new(&["1080p+", "1440p+", "4K (2160p+)", "Any Resolution"]);
    let wh_res_dd = gtk::DropDown::builder().model(&wh_res_model).build();

    let wh_range_model =
        gtk::StringList::new(&["1 Month", "1 Week", "3 Months", "1 Year", "3 Days"]);
    let wh_range_dd = gtk::DropDown::builder().model(&wh_range_model).build();

    let wh_color_toggle = gtk::ToggleButton::builder()
        .label("Match Theme Color")
        .css_classes(["kroma-filter-btn"])
        .build();

    wh_filter_row.append(&wh_sort_dd);
    wh_filter_row.append(&wh_cat_dd);
    wh_filter_row.append(&wh_res_dd);
    wh_filter_row.append(&wh_range_dd);
    wh_filter_row.append(&wh_color_toggle);
    wh_box.append(&wh_filter_row);

    let wh_status_row = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(10)
        .build();

    let wh_spinner = gtk::Spinner::new();
    let wh_status_label = gtk::Label::builder()
        .label("Click Search or open this tab to fetch wallpapers from Wallhaven.cc")
        .xalign(0.0)
        .hexpand(true)
        .css_classes(["caption", "dim-label"])
        .build();
    let wh_prev_btn = gtk::Button::builder()
        .label("Previous")
        .sensitive(false)
        .css_classes(["pill"])
        .build();
    let wh_next_btn = gtk::Button::builder()
        .label("Next")
        .sensitive(false)
        .css_classes(["pill"])
        .build();

    wh_status_row.append(&wh_spinner);
    wh_status_row.append(&wh_status_label);
    wh_status_row.append(&wh_prev_btn);
    wh_status_row.append(&wh_next_btn);
    wh_box.append(&wh_status_row);

    let wh_flow_box = gtk::FlowBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .homogeneous(true)
        .row_spacing(14)
        .column_spacing(14)
        .min_children_per_line(2)
        .max_children_per_line(3)
        .valign(gtk::Align::Start)
        .build();
    wh_box.append(&wh_flow_box);

    let wh_bottom_row = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(12)
        .halign(gtk::Align::Center)
        .margin_top(6)
        .build();

    let wh_bottom_prev_btn = gtk::Button::builder()
        .label("Previous")
        .sensitive(false)
        .css_classes(["pill"])
        .build();
    let wh_bottom_page_label = gtk::Label::builder()
        .label("")
        .css_classes(["caption", "dim-label"])
        .build();
    let wh_bottom_next_btn = gtk::Button::builder()
        .label("Next")
        .sensitive(false)
        .css_classes(["pill"])
        .build();

    wh_bottom_row.append(&wh_bottom_prev_btn);
    wh_bottom_row.append(&wh_bottom_page_label);
    wh_bottom_row.append(&wh_bottom_next_btn);
    wh_box.append(&wh_bottom_row);

    wh_clamp.set_child(Some(&wh_box));
    wh_scroll.set_child(Some(&wh_clamp));
    let wh_page = view_stack.add_titled(&wh_scroll, Some("wallhaven"), "Wallhaven");
    wh_page.set_icon_name(Some("folder-download-symbolic"));

    // =========================================================================
    // SECTION 3: THEMES (LAZILY POPULATED)
    // =========================================================================
    let themes_scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vexpand(true)
        .build();
    let themes_clamp = adw::Clamp::builder()
        .maximum_size(1200)
        .margin_top(18)
        .margin_bottom(24)
        .margin_start(18)
        .margin_end(18)
        .build();
    let themes_box = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(14)
        .build();

    let themes_header_row = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(12)
        .build();
    let themes_heading_box = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(2)
        .hexpand(true)
        .build();
    themes_heading_box.append(
        &gtk::Label::builder()
            .label("Noctalia Themes")
            .xalign(0.0)
            .css_classes(["title-2"])
            .build(),
    );
    let theme_count_label = gtk::Label::builder()
        .xalign(0.0)
        .css_classes(["caption", "dim-label"])
        .build();
    themes_heading_box.append(&theme_count_label);

    let themes_sync_api_btn = gtk::Button::builder()
        .label("Sync Community Themes")
        .icon_name("emblem-synchronizing-symbolic")
        .valign(gtk::Align::Center)
        .css_classes(["pill"])
        .build();
    themes_header_row.append(&themes_heading_box);
    themes_header_row.append(&themes_sync_api_btn);
    themes_box.append(&themes_header_row);

    let theme_controls = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(8)
        .build();

    let btn_all = gtk::ToggleButton::builder()
        .label("All")
        .css_classes(["kroma-filter-btn"])
        .build();
    let btn_official = gtk::ToggleButton::builder()
        .label("Official")
        .group(&btn_all)
        .css_classes(["kroma-filter-btn"])
        .build();
    let btn_community = gtk::ToggleButton::builder()
        .label("Community")
        .group(&btn_all)
        .css_classes(["kroma-filter-btn"])
        .build();
    let btn_custom = gtk::ToggleButton::builder()
        .label("Custom")
        .group(&btn_all)
        .css_classes(["kroma-filter-btn"])
        .build();

    match state.borrow().config.source_filter {
        SourceFilter::All => btn_all.set_active(true),
        SourceFilter::Official => btn_official.set_active(true),
        SourceFilter::Community => btn_community.set_active(true),
        SourceFilter::Custom => btn_custom.set_active(true),
    }

    let theme_search_entry = gtk::SearchEntry::builder()
        .placeholder_text("Search official & community themes (Catppuccin, Nord, Gruvbox, Aura…)")
        .hexpand(true)
        .build();

    let sort_strings = gtk::StringList::new(&["Sort: Best Match", "Sort: A–Z"]);
    let sort_dropdown = gtk::DropDown::builder().model(&sort_strings).build();

    theme_controls.append(&btn_all);
    theme_controls.append(&btn_official);
    theme_controls.append(&btn_community);
    theme_controls.append(&btn_custom);
    theme_controls.append(&theme_search_entry);
    theme_controls.append(&sort_dropdown);
    themes_box.append(&theme_controls);

    let flow_box = gtk::FlowBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .homogeneous(true)
        .row_spacing(12)
        .column_spacing(12)
        .min_children_per_line(2)
        .max_children_per_line(4)
        .valign(gtk::Align::Start)
        .build();
    themes_box.append(&flow_box);

    themes_clamp.set_child(Some(&themes_box));
    themes_scroll.set_child(Some(&themes_clamp));
    let themes_page = view_stack.add_titled(&themes_scroll, Some("themes"), "Themes");
    themes_page.set_icon_name(Some("applications-graphics-symbolic"));

    // =========================================================================
    // SECTION 4: APPLICATION THEMING (LAZILY DECOMPRESSED & POPULATED)
    // =========================================================================
    let apps_scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vexpand(true)
        .build();
    let apps_clamp = adw::Clamp::builder()
        .maximum_size(1120)
        .margin_top(18)
        .margin_bottom(28)
        .margin_start(18)
        .margin_end(18)
        .build();
    let apps_box = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(14)
        .build();

    let tpl_banner = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(16)
        .css_classes(["kroma-hero"])
        .build();

    let tpl_banner_text = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(4)
        .hexpand(true)
        .build();
    tpl_banner_text.append(
        &gtk::Label::builder()
            .label("Application Theming Templates (kroma.*)")
            .xalign(0.0)
            .css_classes(["title-2"])
            .build(),
    );
    let tpl_summary_label = gtk::Label::builder()
        .xalign(0.0)
        .css_classes(["caption", "dim-label"])
        .build();
    tpl_banner_text.append(&tpl_summary_label);

    let hooks_box = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(8)
        .valign(gtk::Align::Center)
        .build();
    hooks_box.append(
        &gtk::Label::builder()
            .label("Run Post-Hooks")
            .css_classes(["caption-heading"])
            .build(),
    );
    let run_hooks_switch = gtk::Switch::builder()
        .active(state.borrow().config.run_template_hooks)
        .valign(gtk::Align::Center)
        .build();
    hooks_box.append(&run_hooks_switch);

    let apply_templates_now_btn = gtk::Button::builder()
        .label("Apply Enabled Now")
        .valign(gtk::Align::Center)
        .css_classes(["suggested-action", "pill"])
        .build();

    tpl_banner.append(&tpl_banner_text);
    tpl_banner.append(&hooks_box);
    tpl_banner.append(&apply_templates_now_btn);
    apps_box.append(&tpl_banner);

    let tpl_filter_row = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(8)
        .build();

    let tpl_btn_all = gtk::ToggleButton::builder()
        .label("All")
        .active(true)
        .css_classes(["kroma-filter-btn"])
        .build();
    let tpl_btn_official = gtk::ToggleButton::builder()
        .label("Official")
        .group(&tpl_btn_all)
        .css_classes(["kroma-filter-btn"])
        .build();
    let tpl_btn_community = gtk::ToggleButton::builder()
        .label("Community")
        .group(&tpl_btn_all)
        .css_classes(["kroma-filter-btn"])
        .build();
    let tpl_btn_enabled = gtk::ToggleButton::builder()
        .label("Enabled")
        .group(&tpl_btn_all)
        .css_classes(["kroma-filter-btn"])
        .build();

    let installed_only_btn = gtk::ToggleButton::builder()
        .label("Installed Only")
        .css_classes(["kroma-filter-btn"])
        .build();

    let cat_model = gtk::StringList::new(&["All Categories"]);
    let cat_dropdown = gtk::DropDown::builder().model(&cat_model).build();

    let tpl_search_entry = gtk::SearchEntry::builder()
        .placeholder_text(
            "Search app templates (GTK, Ptyxis, Starship, Fastfetch, Papirus, Kitty, Discord…)",
        )
        .hexpand(true)
        .build();

    tpl_filter_row.append(&tpl_btn_all);
    tpl_filter_row.append(&tpl_btn_official);
    tpl_filter_row.append(&tpl_btn_community);
    tpl_filter_row.append(&tpl_btn_enabled);
    tpl_filter_row.append(&installed_only_btn);
    tpl_filter_row.append(&cat_dropdown);
    apps_box.append(&tpl_filter_row);
    apps_box.append(&tpl_search_entry);

    let tpl_count_label = gtk::Label::builder()
        .xalign(0.0)
        .css_classes(["caption", "dim-label"])
        .build();
    apps_box.append(&tpl_count_label);

    let tpl_list_box = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .css_classes(["boxed-list"])
        .build();
    apps_box.append(&tpl_list_box);

    apps_clamp.set_child(Some(&apps_box));
    apps_scroll.set_child(Some(&apps_clamp));
    let apps_page = view_stack.add_titled(&apps_scroll, Some("app-theming"), "App Theming");
    apps_page.set_icon_name(Some("application-x-executable-symbolic"));

    let bottom_bar = adw::ViewSwitcherBar::builder()
        .stack(&view_stack)
        .reveal(false)
        .build();
    toolbar_view.set_content(Some(&view_stack));
    toolbar_view.add_bottom_bar(&bottom_bar);

    toast_overlay.set_child(Some(&toolbar_view));
    window.set_content(Some(&toast_overlay));

    let ui = Rc::new(UiRefs {
        window: window.clone(),
        toast_overlay,
        view_stack,
        wallpaper_picture,
        wallpaper_name_label,
        wallpaper_meta_label,
        swatch_box,
        top_match_label,
        apply_best_btn,
        apply_adaptive_btn,
        scheme_desc_label,
        scheme_preview_box,
        active_summary_title,
        active_summary_subtitle,
        wh_scroll,
        wh_search_entry,
        wh_spinner,
        wh_status_label,
        wh_prev_btn,
        wh_next_btn,
        wh_bottom_page_label,
        wh_bottom_prev_btn,
        wh_bottom_next_btn,
        wh_flow_box,
        flow_box,
        theme_count_label,
        btn_all,
        btn_official,
        btn_community,
        btn_custom,
        tpl_summary_label,
        tpl_count_label,
        tpl_list_box,
        tpl_btn_all,
        tpl_btn_official,
        tpl_btn_community,
        tpl_btn_enabled,
        cat_dropdown,
        cat_keys: RefCell::new(vec!["all".to_string()]),
    });

    // Register event-driven dispatcher (zero idle timers!)
    {
        let state_ev = Rc::clone(&state);
        let ui_ev = Rc::clone(&ui);
        let sync_btn_ref1 = sync_api_btn.clone();
        let sync_btn_ref2 = themes_sync_api_btn.clone();
        UI_DISPATCH.with(|slot| {
            *slot.borrow_mut() = Some(Rc::new(move |event: UiEvent| {
                handle_ui_event(&state_ev, &ui_ev, &sync_btn_ref1, &sync_btn_ref2, event);
            }));
        });
    }

    // Apply initial live self-preview CSS
    {
        let st = state.borrow();
        let variant = resolve_variant(&st.config, st.wallpaper.as_ref().map(|w| w.is_dark));
        if let Some(active) = st.config.active_theme.as_deref() {
            if let Some(p) = resolve_active_palette(&st, active) {
                update_live_preview_css(&st.live_theme_provider, &p, variant);
            }
        }
    }

    // Only populate the initially visible Overview tab on startup (lazy-loads Themes & App Theming!)
    refresh_overview_and_counts(&state, &ui);

    // =========================================================================
    // TAB VISIBILITY HANDLER (LAZY LOADING FOR LOW RAM & INSTANT STARTUP)
    // =========================================================================
    {
        let state_c = Rc::clone(&state);
        let ui_c = Rc::clone(&ui);
        ui.view_stack.connect_visible_child_name_notify(move |vs| {
            match vs.visible_child_name().as_deref() {
                Some("wallhaven") => {
                    let should_load = {
                        let st = state_c.borrow();
                        !st.wh_loaded_once && !st.wh_fetching
                    };
                    if should_load {
                        trigger_wallhaven_fetch(&state_c, &ui_c);
                    }
                }
                Some("themes") => {
                    if state_c.borrow().themes_dirty {
                        rebuild_theme_grid(&state_c, &ui_c);
                    }
                }
                Some("app-theming") => {
                    ensure_templates_tab_initialized(&state_c, &ui_c);
                    if state_c.borrow().templates_dirty {
                        rebuild_template_list(&state_c, &ui_c);
                    }
                }
                _ => {}
            }
        });
    }

    // Quick-jump buttons & current wallpaper preview
    {
        let state_c = Rc::clone(&state);
        let ui_c = Rc::clone(&ui);
        wallpaper_preview_btn.connect_clicked(move |_| {
            open_local_wallpaper_preview(&state_c, &ui_c);
        });
    }
    {
        let ui_c = Rc::clone(&ui);
        jump_themes_btn.connect_clicked(move |_| {
            ui_c.view_stack.set_visible_child_name("themes");
        });
    }
    {
        let ui_c = Rc::clone(&ui);
        jump_apps_btn.connect_clicked(move |_| {
            ui_c.view_stack.set_visible_child_name("app-theming");
        });
    }
    {
        let ui_c = Rc::clone(&ui);
        jump_wh_btn.connect_clicked(move |_| {
            ui_c.view_stack.set_visible_child_name("wallhaven");
        });
    }

    // Scheme Type Dropdown
    {
        let state_c = Rc::clone(&state);
        let ui_c = Rc::clone(&ui);
        scheme_dropdown.connect_selected_notify(move |dd| {
            let scheme = SchemeType::from_index(dd.selected());
            let (should_reapply, new_dyn) = {
                let mut st = state_c.borrow_mut();
                st.config.scheme_type = scheme;
                let _ = st.config.save();
                let new_dyn = st
                    .wallpaper
                    .as_ref()
                    .map(|w| generate_wallpaper_palette(w, scheme));
                st.dynamic_palette = new_dyn.clone();
                let is_adaptive_active = st
                    .config
                    .active_theme
                    .as_deref()
                    .map(|n| n.starts_with("Wallpaper"))
                    .unwrap_or(false);
                (is_adaptive_active, new_dyn)
            };
            ui_c.scheme_desc_label.set_label(scheme.description());
            if should_reapply {
                if let Some(pal) = new_dyn {
                    apply_async(&state_c, &ui_c, &pal, None);
                    return;
                }
            }
            refresh_hero(&state_c, &ui_c);
        });
    }

    // Overview Switches & API Key
    {
        let state_c = Rc::clone(&state);
        auto_watch_row.connect_active_notify(move |row| {
            let mut st = state_c.borrow_mut();
            st.config.auto_watch = row.is_active();
            let _ = st.config.save();
        });
    }
    {
        let state_c = Rc::clone(&state);
        let ui_c = Rc::clone(&ui);
        brightness_row.connect_active_notify(move |row| {
            {
                let mut st = state_c.borrow_mut();
                st.config.detect_mode_from_wallpaper = row.is_active();
                st.themes_dirty = true;
                let _ = st.config.save();
            }
            refresh_visible(&state_c, &ui_c);
        });
    }
    {
        let ui_c = Rc::clone(&ui);
        daemon_row.connect_active_notify(move |row| {
            let active = row.is_active();
            match set_watcher_service_enabled(active) {
                Ok(()) => show_toast(
                    &ui_c,
                    if active {
                        "Background watcher enabled (kroma-watcher.service)"
                    } else {
                        "Background watcher disabled"
                    },
                ),
                Err(e) => show_toast(&ui_c, &format!("Systemd service error: {e}")),
            }
        });
    }
    {
        let state_c = Rc::clone(&state);
        gnome_accent_row.connect_active_notify(move |row| {
            let mut st = state_c.borrow_mut();
            st.config.apply_gnome_accent = row.is_active();
            let _ = st.config.save();
        });
    }
    {
        let state_c = Rc::clone(&state);
        let ui_c = Rc::clone(&ui);
        gnome_shell_row.connect_active_notify(move |row| {
            let active = row.is_active();
            let active_pal = {
                let mut st = state_c.borrow_mut();
                st.config.set_template_enabled("gnome-shell", active);
                st.templates_dirty = true;
                let _ = st.config.save();
                let name = st.config.active_theme.as_deref().unwrap_or("Noctalia");
                resolve_active_palette(&st, name)
            };
            if active {
                if let Some(pal) = active_pal {
                    apply_async(&state_c, &ui_c, &pal, None);
                }
            } else {
                disable_gnome_shell_theme();
                show_toast(&ui_c, "GNOME Shell theme reset to default");
            }
        });
    }
    {
        let state_c = Rc::clone(&state);
        wh_apikey_row.connect_changed(move |row| {
            let txt = row.text().trim().to_string();
            let key_opt = if txt.is_empty() { None } else { Some(txt) };
            let mut st = state_c.borrow_mut();
            st.config.wallhaven_api_key = key_opt.clone();
            st.wh_query.api_key = key_opt;
            let _ = st.config.save();
        });
    }

    // --- Wallhaven Handlers ---
    {
        let state_c = Rc::clone(&state);
        let ui_c = Rc::clone(&ui);
        wh_fetch_btn.connect_clicked(move |_| {
            {
                let mut st = state_c.borrow_mut();
                st.wh_query.q = ui_c.wh_search_entry.text().to_string();
                st.wh_query.page = 1;
            }
            trigger_wallhaven_fetch(&state_c, &ui_c);
        });
    }
    {
        let state_c = Rc::clone(&state);
        let ui_c = Rc::clone(&ui);
        ui.wh_search_entry.connect_activate(move |entry| {
            {
                let mut st = state_c.borrow_mut();
                st.wh_query.q = entry.text().to_string();
                st.wh_query.page = 1;
            }
            trigger_wallhaven_fetch(&state_c, &ui_c);
        });
    }
    {
        let state_c = Rc::clone(&state);
        let ui_c = Rc::clone(&ui);
        wh_random_btn.connect_clicked(move |_| {
            {
                let mut st = state_c.borrow_mut();
                st.wh_query.q = ui_c.wh_search_entry.text().to_string();
                st.wh_query.sorting = "random".to_string();
                st.wh_query.page = 1;
            }
            trigger_wallhaven_fetch(&state_c, &ui_c);
        });
    }
    {
        let state_c = Rc::clone(&state);
        let ui_c = Rc::clone(&ui);
        wh_sort_dd.connect_selected_notify(move |dd| {
            let sorting = match dd.selected() {
                1 => "favorites",
                2 => "views",
                3 => "date_added",
                4 => "random",
                5 => "relevance",
                _ => "toplist",
            };
            {
                let mut st = state_c.borrow_mut();
                st.wh_query.sorting = sorting.to_string();
                st.wh_query.page = 1;
            }
            trigger_wallhaven_fetch(&state_c, &ui_c);
        });
    }
    {
        let state_c = Rc::clone(&state);
        let ui_c = Rc::clone(&ui);
        wh_cat_dd.connect_selected_notify(move |dd| {
            let cats = match dd.selected() {
                1 => "100",
                2 => "010",
                3 => "111",
                4 => "001",
                _ => "110",
            };
            {
                let mut st = state_c.borrow_mut();
                st.wh_query.categories = cats.to_string();
                st.wh_query.page = 1;
            }
            trigger_wallhaven_fetch(&state_c, &ui_c);
        });
    }
    {
        let state_c = Rc::clone(&state);
        let ui_c = Rc::clone(&ui);
        wh_res_dd.connect_selected_notify(move |dd| {
            let res = match dd.selected() {
                0 => Some("1920x1080".to_string()),
                1 => Some("2560x1440".to_string()),
                2 => Some("3840x2160".to_string()),
                _ => None,
            };
            {
                let mut st = state_c.borrow_mut();
                st.wh_query.atleast = res;
                st.wh_query.page = 1;
            }
            trigger_wallhaven_fetch(&state_c, &ui_c);
        });
    }
    {
        let state_c = Rc::clone(&state);
        let ui_c = Rc::clone(&ui);
        wh_range_dd.connect_selected_notify(move |dd| {
            let range = match dd.selected() {
                1 => "1w",
                2 => "3M",
                3 => "1y",
                4 => "3d",
                _ => "1M",
            };
            {
                let mut st = state_c.borrow_mut();
                st.wh_query.top_range = range.to_string();
                st.wh_query.page = 1;
            }
            if state_c.borrow().wh_query.sorting == "toplist" {
                trigger_wallhaven_fetch(&state_c, &ui_c);
            }
        });
    }
    {
        let state_c = Rc::clone(&state);
        let ui_c = Rc::clone(&ui);
        wh_color_toggle.connect_toggled(move |btn| {
            {
                let mut st = state_c.borrow_mut();
                st.wh_filter_by_theme_color = btn.is_active();
                st.wh_query.page = 1;
            }
            trigger_wallhaven_fetch(&state_c, &ui_c);
        });
    }
    for prev_btn in [&ui.wh_prev_btn, &ui.wh_bottom_prev_btn] {
        let state_c = Rc::clone(&state);
        let ui_c = Rc::clone(&ui);
        prev_btn.connect_clicked(move |_| {
            {
                let mut st = state_c.borrow_mut();
                if st.wh_query.page > 1 {
                    st.wh_query.page -= 1;
                }
            }
            ui_c.wh_scroll.vadjustment().set_value(0.0);
            trigger_wallhaven_fetch(&state_c, &ui_c);
        });
    }
    for next_btn in [&ui.wh_next_btn, &ui.wh_bottom_next_btn] {
        let state_c = Rc::clone(&state);
        let ui_c = Rc::clone(&ui);
        next_btn.connect_clicked(move |_| {
            {
                let mut st = state_c.borrow_mut();
                if st.wh_query.page < st.wh_last_page {
                    st.wh_query.page += 1;
                }
            }
            ui_c.wh_scroll.vadjustment().set_value(0.0);
            trigger_wallhaven_fetch(&state_c, &ui_c);
        });
    }

    // --- Theme Section Handlers ---
    for (btn, filter) in [
        (&ui.btn_all, SourceFilter::All),
        (&ui.btn_official, SourceFilter::Official),
        (&ui.btn_community, SourceFilter::Community),
        (&ui.btn_custom, SourceFilter::Custom),
    ] {
        let state_c = Rc::clone(&state);
        let ui_c = Rc::clone(&ui);
        btn.connect_toggled(move |b| {
            if b.is_active() {
                {
                    let mut st = state_c.borrow_mut();
                    st.config.source_filter = filter;
                    st.themes_dirty = true;
                    let _ = st.config.save();
                }
                refresh_hero(&state_c, &ui_c);
                if ui_c.view_stack.visible_child_name().as_deref() == Some("themes") {
                    rebuild_theme_grid(&state_c, &ui_c);
                }
            }
        });
    }
    {
        let state_c = Rc::clone(&state);
        let ui_c = Rc::clone(&ui);
        theme_search_entry.connect_search_changed(move |entry| {
            state_c.borrow_mut().theme_search = entry.text().to_string();
            rebuild_theme_grid(&state_c, &ui_c);
        });
    }
    {
        let state_c = Rc::clone(&state);
        let ui_c = Rc::clone(&ui);
        sort_dropdown.connect_selected_notify(move |dd| {
            state_c.borrow_mut().sort_order = if dd.selected() == 0 {
                SortOrder::BestMatch
            } else {
                SortOrder::Alphabetical
            };
            rebuild_theme_grid(&state_c, &ui_c);
        });
    }

    // Appearance mode dropdown
    {
        let state_c = Rc::clone(&state);
        let ui_c = Rc::clone(&ui);
        mode_dropdown.connect_selected_notify(move |dd| {
            let mode = match dd.selected() {
                1 => AppearanceMode::Dark,
                2 => AppearanceMode::Light,
                _ => AppearanceMode::Auto,
            };
            let active_name = {
                let mut st = state_c.borrow_mut();
                st.config.appearance_mode = mode;
                st.themes_dirty = true;
                let _ = st.config.save();
                st.config.active_theme.clone()
            };
            if let Some(name) = active_name {
                if let Some(pal) = resolve_active_palette(&state_c.borrow(), &name) {
                    apply_async(&state_c, &ui_c, &pal, None);
                    return;
                }
            }
            refresh_visible(&state_c, &ui_c);
        });
    }

    // Match Wallpaper buttons
    for btn in [&sync_btn, &ui.apply_best_btn] {
        let state_c = Rc::clone(&state);
        let ui_c = Rc::clone(&ui);
        btn.connect_clicked(move |_| {
            reload_wallpaper_and_apply_best(&state_c, &ui_c);
        });
    }

    // Adaptive Scheme button
    {
        let state_c = Rc::clone(&state);
        let ui_c = Rc::clone(&ui);
        ui.apply_adaptive_btn.connect_clicked(move |_| {
            let dyn_pal = state_c.borrow().dynamic_palette.clone();
            if let Some(pal) = dyn_pal {
                apply_async(&state_c, &ui_c, &pal, None);
            } else {
                show_toast(&ui_c, "No wallpaper loaded to generate adaptive palette");
            }
        });
    }

    // Pick local GNOME wallpaper
    {
        let state_c = Rc::clone(&state);
        let ui_c = Rc::clone(&ui);
        pick_wp_btn.connect_clicked(move |_| {
            let filter = gtk::FileFilter::new();
            filter.set_name(Some("Wallpaper Images"));
            for pat in ["*.png", "*.jpg", "*.jpeg", "*.webp", "*.jxl", "*.bmp"] {
                filter.add_pattern(pat);
            }
            let filters = gtk::gio::ListStore::new::<gtk::FileFilter>();
            filters.append(&filter);

            let dialog = gtk::FileDialog::builder()
                .title("Select Wallpaper")
                .filters(&filters)
                .build();

            let state_cb = Rc::clone(&state_c);
            let ui_cb = Rc::clone(&ui_c);
            dialog.open(Some(&ui_c.window), gtk::gio::Cancellable::NONE, move |res| {
                if let Ok(file) = res {
                    if let Some(path) = file.path() {
                        match set_desktop_wallpaper(&path) {
                            Ok(_) => reload_wallpaper_and_apply_best(&state_cb, &ui_cb),
                            Err(e) => show_toast(&ui_cb, &format!("Failed to set wallpaper: {e}")),
                        }
                    }
                }
            });
        });
    }

    // Sync community palettes (event-driven, zero polling!)
    for btn in [&sync_api_btn, &themes_sync_api_btn] {
        let ui_c = Rc::clone(&ui);
        let pop = menu_popover.clone();
        let b1 = sync_api_btn.clone();
        let b2 = themes_sync_api_btn.clone();
        btn.connect_clicked(move |_| {
            pop.popdown();
            b1.set_sensitive(false);
            b2.set_sensitive(false);
            show_toast(&ui_c, "Syncing community palettes from api.noctalia.dev…");

            std::thread::spawn(move || {
                let res = sync_community_palettes(false).map_err(|e| e.to_string());
                post_ui_event(UiEvent::PalettesSynced(res));
            });
        });
    }

    // Check for Updates (header bar button + menu item)
    for btn in [&update_header_btn, &check_update_menu_btn] {
        let state_c = Rc::clone(&state);
        let ui_c = Rc::clone(&ui);
        let pop = menu_popover.clone();
        btn.connect_clicked(move |_| {
            pop.popdown();
            {
                let mut st = state_c.borrow_mut();
                if st.update_checking {
                    return;
                }
                st.update_checking = true;
            }
            show_toast(&ui_c, "Checking GitHub Releases for updates…");
            std::thread::spawn(move || {
                let res = updater::check_for_update().map_err(|e| e.to_string());
                post_ui_event(UiEvent::UpdateChecked(res));
            });
        });
    }

    // Install .desktop entry
    {
        let ui_c = Rc::clone(&ui);
        let pop = menu_popover.clone();
        install_desktop_btn.connect_clicked(move |_| {
            pop.popdown();
            match install_desktop_integration() {
                Ok(path) => show_toast(&ui_c, &format!("Installed launcher at {}", path.display())),
                Err(e) => show_toast(&ui_c, &format!("Failed to install launcher: {e}")),
            }
        });
    }

    // Reset GNOME theme
    {
        let state_c = Rc::clone(&state);
        let ui_c = Rc::clone(&ui);
        let pop = menu_popover.clone();
        reset_btn.connect_clicked(move |_| {
            pop.popdown();
            match reset_gnome_theme() {
                Ok(()) => {
                    {
                        let mut st = state_c.borrow_mut();
                        st.config.active_theme = None;
                        st.themes_dirty = true;
                        let _ = st.config.save();
                        st.live_theme_provider.load_from_string("");
                    }
                    refresh_visible(&state_c, &ui_c);
                    show_toast(&ui_c, "Restored default GNOME / Adwaita theme");
                }
                Err(e) => show_toast(&ui_c, &format!("Reset failed: {e}")),
            }
        });
    }

    // --- App Theming Handlers ---
    {
        let state_c = Rc::clone(&state);
        run_hooks_switch.connect_state_set(move |_, active| {
            let mut st = state_c.borrow_mut();
            st.config.run_template_hooks = active;
            let _ = st.config.save();
            glib::Propagation::Proceed
        });
    }
    {
        let state_c = Rc::clone(&state);
        let ui_c = Rc::clone(&ui);
        apply_templates_now_btn.connect_clicked(move |_| {
            let pal = {
                let st = state_c.borrow();
                let name = st.config.active_theme.as_deref().unwrap_or("Noctalia");
                resolve_active_palette(&st, name)
            };
            if let Some(p) = pal {
                apply_async(&state_c, &ui_c, &p, None);
            } else {
                show_toast(&ui_c, "Select a theme first to apply application templates");
            }
        });
    }
    for (btn, filter) in [
        (&ui.tpl_btn_all, TemplateSourceFilter::All),
        (&ui.tpl_btn_official, TemplateSourceFilter::Official),
        (&ui.tpl_btn_community, TemplateSourceFilter::Community),
        (&ui.tpl_btn_enabled, TemplateSourceFilter::EnabledOnly),
    ] {
        let state_c = Rc::clone(&state);
        let ui_c = Rc::clone(&ui);
        btn.connect_toggled(move |b| {
            if b.is_active() {
                state_c.borrow_mut().tpl_source_filter = filter;
                rebuild_template_list(&state_c, &ui_c);
            }
        });
    }
    {
        let state_c = Rc::clone(&state);
        let ui_c = Rc::clone(&ui);
        installed_only_btn.connect_toggled(move |b| {
            state_c.borrow_mut().tpl_installed_only = b.is_active();
            rebuild_template_list(&state_c, &ui_c);
        });
    }
    {
        let state_c = Rc::clone(&state);
        let ui_c = Rc::clone(&ui);
        ui.cat_dropdown.connect_selected_notify(move |dd| {
            let idx = dd.selected() as usize;
            let cat = ui_c
                .cat_keys
                .borrow()
                .get(idx)
                .cloned()
                .unwrap_or_else(|| "all".into());
            state_c.borrow_mut().tpl_category_filter = cat;
            if state_c.borrow().templates_initialized {
                rebuild_template_list(&state_c, &ui_c);
            }
        });
    }
    {
        let state_c = Rc::clone(&state);
        let ui_c = Rc::clone(&ui);
        tpl_search_entry.connect_search_changed(move |entry| {
            state_c.borrow_mut().tpl_search = entry.text().to_string();
            rebuild_template_list(&state_c, &ui_c);
        });
    }

    // Event-driven wallpaper watcher (0.00% idle CPU, 0ms latency!)
    let watcher = BackgroundWatcher::spawn(|new_path| {
        post_ui_event(UiEvent::WallpaperChanged(new_path));
    });
    state.borrow_mut()._watcher = Some(watcher);

    // Clear thread-local dispatcher when window closes so all Rcs drop cleanly
    window.connect_close_request(|_| {
        UI_DISPATCH.with(|slot| *slot.borrow_mut() = None);
        glib::Propagation::Proceed
    });

    window.present();
}

fn handle_ui_event(
    state: &Rc<RefCell<AppState>>,
    ui: &Rc<UiRefs>,
    sync_btn_1: &gtk::Button,
    sync_btn_2: &gtk::Button,
    event: UiEvent,
) {
    match event {
        UiEvent::WallpaperChanged(new_wp) => {
            if let Ok(analysis) = analyze_wallpaper(&new_wp) {
                let should_auto_apply = {
                    let mut st = state.borrow_mut();
                    st.dynamic_palette =
                        Some(generate_wallpaper_palette(&analysis, st.config.scheme_type));
                    st.wallpaper = Some(analysis);
                    st.themes_dirty = true;
                    st.config.auto_watch
                };
                if should_auto_apply {
                    apply_best_match(state, ui);
                } else {
                    refresh_visible(state, ui);
                }
            }
        }
        UiEvent::ThemeApplied { result, score } => match result {
            Ok(summary) => {
                let mode_str = match summary.variant {
                    ThemeVariant::Dark => "Dark",
                    ThemeVariant::Light => "Light",
                };
                let extra_tpl = if summary.templates_applied.is_empty() {
                    String::new()
                } else {
                    format!(" · +{} app templates", summary.templates_applied.len())
                };
                let msg = match score {
                    Some(sc) => format!(
                        "Applied '{}' ({mode_str}, {sc:.0}% match · accent: {}{extra_tpl})",
                        summary.theme_name, summary.gnome_accent
                    ),
                    None => format!(
                        "Applied '{}' ({mode_str} · accent: {}{extra_tpl})",
                        summary.theme_name, summary.gnome_accent
                    ),
                };
                show_toast(ui, &msg);
            }
            Err(e) => show_toast(ui, &format!("Failed to apply theme: {e}")),
        },
        UiEvent::SingleTemplateApplied {
            name,
            theme_name,
            result,
        } => match result {
            Ok(()) => show_toast(ui, &format!("Enabled & applied '{name}' ({theme_name})")),
            Err(e) => show_toast(ui, &format!("Enabled '{name}', apply warning: {e}")),
        },
        UiEvent::PalettesSynced(res) => {
            sync_btn_1.set_sensitive(true);
            sync_btn_2.set_sensitive(true);
            match res {
                Ok(report) => {
                    {
                        let mut st = state.borrow_mut();
                        st.registry = PaletteRegistry::load_all();
                        st.themes_dirty = true;
                    }
                    refresh_visible(state, ui);
                    show_toast(
                        ui,
                        &format!(
                            "Noctalia API synced ({} in catalog, {} newly downloaded)",
                            report.catalog_total, report.downloaded_new
                        ),
                    );
                }
                Err(e) => show_toast(ui, &format!("Community sync failed: {e}")),
            }
        }
        UiEvent::WallhavenSearchDone(res) => {
            ui.wh_spinner.stop();
            match res {
                Ok(result) => {
                    {
                        let mut st = state.borrow_mut();
                        st.wh_fetching = false;
                        st.wh_results = result.data;
                        st.wh_last_page = result.meta.last_page.max(1);
                        st.wh_total = result.meta.total;
                        st.wh_query.page = result.meta.current_page.max(1);
                    }
                    rebuild_wallhaven_grid(state, ui);
                }
                Err(e) => {
                    state.borrow_mut().wh_fetching = false;
                    ui.wh_status_label
                        .set_label(&format!("Wallhaven fetch failed: {e}"));
                    show_toast(ui, &format!("Wallhaven error: {e}"));
                }
            }
        }
        UiEvent::WallhavenThumbReady {
            generation,
            index,
            path,
        } => {
            let st = state.borrow();
            if st.wh_generation == generation {
                if let Some(pic) = st.wh_thumb_pics.get(index) {
                    set_picture_from_path(pic, &path);
                }
            }
        }
        UiEvent::WallhavenDownloaded {
            result,
            use_adaptive,
        } => match result {
            Ok(path) => {
                if let Err(e) = set_desktop_wallpaper(&path) {
                    show_toast(ui, &format!("Failed to set desktop wallpaper: {e}"));
                    return;
                }
                match analyze_wallpaper(&path) {
                    Ok(analysis) => {
                        let dyn_pal = {
                            let mut st = state.borrow_mut();
                            let dp = generate_wallpaper_palette(&analysis, st.config.scheme_type);
                            st.dynamic_palette = Some(dp.clone());
                            st.wallpaper = Some(analysis);
                            st.themes_dirty = true;
                            dp
                        };
                        if use_adaptive {
                            apply_async(state, ui, &dyn_pal, None);
                        } else {
                            apply_best_match(state, ui);
                        }
                    }
                    Err(e) => show_toast(ui, &format!("Wallpaper analysis error: {e}")),
                }
            }
            Err(e) => show_toast(ui, &format!("Download failed: {e}")),
        },
        UiEvent::WallhavenPreviewReady { token, result } => {
            let st = state.borrow();
            if let Some(session) = st.wh_preview.as_ref() {
                if session.token == token {
                    session.loading_spinner.stop();
                    session.loading_box.set_visible(false);
                    match result {
                        Ok(path) => set_picture_from_path(&session.picture, &path),
                        Err(e) => show_toast(ui, &format!("Preview load failed: {e}")),
                    }
                }
            }
        }
        UiEvent::WallhavenSavedOnly { id, result } => match result {
            Ok(path) => show_toast(ui, &format!("Saved wallhaven-{id} to {}", path.display())),
            Err(e) => show_toast(ui, &format!("Download failed: {e}")),
        },
        UiEvent::UpdateChecked(res) => {
            state.borrow_mut().update_checking = false;
            match res {
                Ok(info) => open_update_dialog(state, ui, info),
                Err(e) => show_toast(ui, &format!("Update check failed: {e}")),
            }
        }
        UiEvent::UpdateCompleted(res) => {
            let st = state.borrow();
            match res {
                Ok(done) => {
                    if let Some(dlg) = st.update_dialog.as_ref() {
                        dlg.spinner.stop();
                        dlg.spinner.set_visible(false);
                        dlg.action_btn.set_visible(false);
                        dlg.status_label.set_label(&format!(
                            "Updated to {} ({})! Restart Kroma to run the new version.",
                            done.installed_version,
                            done.target_path.display()
                        ));
                        *dlg.updated_path.borrow_mut() = Some(done.target_path.clone());
                        dlg.restart_btn.set_visible(true);
                    }
                    show_toast(
                        ui,
                        &format!("Updated Kroma to {}!", done.installed_version),
                    );
                }
                Err(e) => {
                    if let Some(dlg) = st.update_dialog.as_ref() {
                        dlg.spinner.stop();
                        dlg.spinner.set_visible(false);
                        dlg.action_btn.set_sensitive(true);
                        dlg.status_label
                            .set_label(&format!("Update failed: {e}"));
                    }
                    show_toast(ui, &format!("Update failed: {e}"));
                }
            }
        }
    }
}

fn ensure_templates_tab_initialized(state: &Rc<RefCell<AppState>>, ui: &Rc<UiRefs>) {
    if state.borrow().templates_initialized {
        return;
    }
    let reg = TemplateRegistry::global();
    let installed = detect_installed_template_ids(reg);

    // Populate category dropdown lazily
    let mut keys = vec!["all".to_string()];
    let mut labels = vec!["All Categories".to_string()];
    for c in reg.categories() {
        let label = match c.as_str() {
            "system" => "System",
            "terminal" => "Terminal",
            "editor" => "Editor",
            "browser" => "Browser",
            "chat" => "Chat",
            "audio" => "Audio",
            "launcher" => "Launcher",
            "ai" => "AI & CLI",
            "gaming" => "Gaming",
            "compositor" => "Compositor",
            _ => "Misc",
        };
        keys.push(c);
        labels.push(label.to_string());
    }
    let refs: Vec<&str> = labels.iter().map(String::as_str).collect();
    ui.cat_dropdown.set_model(Some(&gtk::StringList::new(&refs)));
    *ui.cat_keys.borrow_mut() = keys;

    {
        let mut st = state.borrow_mut();
        st.installed_template_ids = Some(installed);
        st.templates_initialized = true;
    }
    refresh_template_counts(state, ui);
}

fn trigger_wallhaven_fetch(state: &Rc<RefCell<AppState>>, ui: &Rc<UiRefs>) {
    let query = {
        let mut st = state.borrow_mut();
        if st.wh_fetching {
            return;
        }
        st.wh_fetching = true;
        st.wh_loaded_once = true;

        let mut q = st.wh_query.clone();
        if st.wh_filter_by_theme_color {
            let variant = resolve_variant(&st.config, st.wallpaper.as_ref().map(|w| w.is_dark));
            let active_hex = st
                .config
                .active_theme
                .as_deref()
                .and_then(|n| resolve_active_palette(&st, n))
                .map(|p| p.roles(variant).primary.clone())
                .or_else(|| st.wallpaper.as_ref().map(|w| w.primary_accent.to_hex()));
            q.color = active_hex;
        } else {
            q.color = None;
        }
        q
    };

    ui.wh_spinner.start();
    ui.wh_status_label
        .set_label("Fetching wallpapers from Wallhaven.cc…");
    ui.wh_prev_btn.set_sensitive(false);
    ui.wh_next_btn.set_sensitive(false);
    ui.wh_bottom_prev_btn.set_sensitive(false);
    ui.wh_bottom_next_btn.set_sensitive(false);

    std::thread::spawn(move || {
        let res = wallhaven::search(&query).map_err(|e| e.to_string());
        post_ui_event(UiEvent::WallhavenSearchDone(res));
    });
}

fn rebuild_wallhaven_grid(state: &Rc<RefCell<AppState>>, ui: &Rc<UiRefs>) {
    while let Some(child) = ui.wh_flow_box.first_child() {
        ui.wh_flow_box.remove(&child);
    }

    let (items, page, last_page, total, generation) = {
        let mut st = state.borrow_mut();
        st.wh_generation = st.wh_generation.wrapping_add(1);
        st.wh_thumb_pics.clear();
        (
            st.wh_results.clone(),
            st.wh_query.page,
            st.wh_last_page,
            st.wh_total,
            st.wh_generation,
        )
    };

    ui.wh_status_label.set_label(&format!(
        "Page {page} of {last_page} · {total} wallpapers found on Wallhaven"
    ));
    ui.wh_bottom_page_label
        .set_label(&format!("Page {page} of {last_page}"));
    ui.wh_prev_btn.set_sensitive(page > 1);
    ui.wh_next_btn.set_sensitive(page < last_page);
    ui.wh_bottom_prev_btn.set_sensitive(page > 1);
    ui.wh_bottom_next_btn.set_sensitive(page < last_page);

    if items.is_empty() {
        ui.wh_flow_box.insert(
            &gtk::Label::builder()
                .label("No wallpapers found for this query.")
                .margin_top(24)
                .css_classes(["dim-label"])
                .build(),
            -1,
        );
        return;
    }

    let mut wh_css = String::with_capacity(items.len() * 140);
    let mut pics: Vec<gtk::Picture> = Vec::with_capacity(items.len());

    for (idx, wp) in items.iter().enumerate() {
        let card = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(8)
            .css_classes(["kroma-wh-card"])
            .build();

        let pic = gtk::Picture::builder()
            .width_request(290)
            .height_request(164)
            .can_shrink(true)
            .content_fit(gtk::ContentFit::Cover)
            .css_classes(["kroma-thumb-frame"])
            .build();
        let thumb_btn = gtk::Button::builder()
            .has_frame(false)
            .child(&pic)
            .tooltip_text("Click to preview full wallpaper")
            .css_classes(["kroma-thumb-btn"])
            .build();
        thumb_btn.set_cursor_from_name(Some("pointer"));
        {
            let state_c = Rc::clone(state);
            let ui_c = Rc::clone(ui);
            thumb_btn.connect_clicked(move |_| {
                open_wallhaven_preview(&state_c, &ui_c, idx);
            });
        }
        card.append(&thumb_btn);
        pics.push(pic);

        let meta_row = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(6)
            .build();

        meta_row.append(
            &gtk::Label::builder()
                .label(&wp.resolution)
                .css_classes(["kroma-pill", "kroma-pill-community"])
                .build(),
        );
        meta_row.append(
            &gtk::Label::builder()
                .label(&wp.category)
                .css_classes(["kroma-pill", "kroma-pill-official"])
                .build(),
        );
        meta_row.append(&gtk::Box::builder().hexpand(true).build());

        for (c_idx, hex) in wp.colors.iter().take(5).enumerate() {
            let cls = format!("kroma-wh-c-{idx}-{c_idx}");
            wh_css.push_str(&format!(".{cls} {{ background-color: {hex}; }}\n"));
            meta_row.append(
                &gtk::Box::builder()
                    .css_classes(["kroma-mini-dot".to_string(), cls])
                    .tooltip_text(hex.as_str())
                    .build(),
            );
        }
        card.append(&meta_row);

        let btn_row = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(8)
            .homogeneous(true)
            .build();

        let match_btn = gtk::Button::builder()
            .label("Set & Match Theme")
            .css_classes(["suggested-action", "pill"])
            .build();
        let adaptive_btn = gtk::Button::builder()
            .label("Set & Adaptive")
            .css_classes(["pill"])
            .build();

        {
            let ui_c = Rc::clone(ui);
            let wp_c = wp.clone();
            match_btn.connect_clicked(move |_| {
                start_wallhaven_download(&ui_c, wp_c.clone(), false);
            });
        }
        {
            let ui_c = Rc::clone(ui);
            let wp_c = wp.clone();
            adaptive_btn.connect_clicked(move |_| {
                start_wallhaven_download(&ui_c, wp_c.clone(), true);
            });
        }

        btn_row.append(&match_btn);
        btn_row.append(&adaptive_btn);
        card.append(&btn_row);

        ui.wh_flow_box.insert(&card, -1);
    }

    {
        let mut st = state.borrow_mut();
        st.wh_thumb_pics = pics;
        st.wh_color_provider.load_from_string(&wh_css);
    }

    // Stream thumbnails on a single background thread reusing the pooled keep-alive HTTP client
    std::thread::spawn(move || {
        for (index, wp) in items.into_iter().enumerate() {
            if let Ok(path) = download_thumbnail(&wp) {
                post_ui_event(UiEvent::WallhavenThumbReady {
                    generation,
                    index,
                    path,
                });
            }
        }
    });
}

fn start_wallhaven_download(ui: &Rc<UiRefs>, wp: WallhavenWallpaper, use_adaptive: bool) {
    show_toast(
        ui,
        &format!("Downloading wallhaven-{} ({})…", wp.id, wp.resolution),
    );
    std::thread::spawn(move || {
        let result = download_wallpaper(&wp).map_err(|e| e.to_string());
        post_ui_event(UiEvent::WallhavenDownloaded {
            result,
            use_adaptive,
        });
    });
}

fn start_wallhaven_save_only(ui: &Rc<UiRefs>, wp: WallhavenWallpaper) {
    let id = wp.id.clone();
    show_toast(
        ui,
        &format!("Saving wallhaven-{} ({})…", wp.id, wp.resolution),
    );
    std::thread::spawn(move || {
        let result = download_wallpaper(&wp).map_err(|e| e.to_string());
        post_ui_event(UiEvent::WallhavenSavedOnly { id, result });
    });
}

fn format_file_size(bytes: u64) -> String {
    if bytes == 0 {
        return String::new();
    }
    if bytes >= 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    } else if bytes >= 1024 {
        format!("{} KB", bytes / 1024)
    } else {
        format!("{bytes} B")
    }
}

/// Opens a modal full-resolution preview dialog for a Wallhaven wallpaper, with instant thumbnail
/// placeholder, background full-res streaming, keyboard/button Prev/Next navigation, and quick actions.
fn open_wallhaven_preview(state: &Rc<RefCell<AppState>>, ui: &Rc<UiRefs>, index: usize) {
    if state.borrow().wh_results.get(index).is_none() {
        return;
    }

    let dialog = adw::Dialog::builder()
        .title("Wallpaper Preview")
        .content_width(980)
        .content_height(680)
        .follows_content_size(false)
        .build();

    let toolbar_view = adw::ToolbarView::new();
    let header = adw::HeaderBar::new();
    let title_widget = adw::WindowTitle::new("Wallhaven Preview", "");
    header.set_title_widget(Some(&title_widget));

    let nav_box = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .css_classes(["linked"])
        .build();
    let prev_btn = gtk::Button::builder()
        .icon_name("go-previous-symbolic")
        .tooltip_text("Previous wallpaper (Left arrow)")
        .build();
    let next_btn = gtk::Button::builder()
        .icon_name("go-next-symbolic")
        .tooltip_text("Next wallpaper (Right arrow)")
        .build();
    nav_box.append(&prev_btn);
    nav_box.append(&next_btn);
    header.pack_start(&nav_box);
    toolbar_view.add_top_bar(&header);

    // Main stage with full-resolution Picture + translucent loading pill overlay
    let picture = gtk::Picture::builder()
        .can_shrink(true)
        .hexpand(true)
        .vexpand(true)
        .content_fit(gtk::ContentFit::Contain)
        .build();

    let stage_box = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .hexpand(true)
        .vexpand(true)
        .margin_top(10)
        .margin_bottom(10)
        .margin_start(14)
        .margin_end(14)
        .css_classes(["kroma-preview-stage"])
        .build();
    stage_box.append(&picture);

    let loading_spinner = gtk::Spinner::new();
    let loading_box = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(8)
        .halign(gtk::Align::Center)
        .valign(gtk::Align::End)
        .margin_bottom(24)
        .css_classes(["kroma-preview-loading"])
        .visible(false)
        .build();
    loading_box.append(&loading_spinner);
    loading_box.append(
        &gtk::Label::builder()
            .label("Loading full resolution…")
            .css_classes(["caption-heading"])
            .build(),
    );

    let overlay = gtk::Overlay::new();
    overlay.set_child(Some(&stage_box));
    overlay.add_overlay(&loading_box);
    toolbar_view.set_content(Some(&overlay));

    // Bottom bar: palette swatches on the left, apply/save actions on the right
    let bottom_bar = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(12)
        .css_classes(["kroma-preview-bar"])
        .build();

    let swatches_box = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(6)
        .valign(gtk::Align::Center)
        .hexpand(true)
        .build();

    let save_btn = gtk::Button::builder()
        .label("Save")
        .icon_name("document-save-symbolic")
        .tooltip_text("Download full wallpaper to ~/Pictures/Wallpapers/Kroma/")
        .css_classes(["pill"])
        .build();
    let adaptive_btn = gtk::Button::builder()
        .label("Set & Adaptive")
        .css_classes(["pill"])
        .build();
    let match_btn = gtk::Button::builder()
        .label("Set & Match Theme")
        .css_classes(["suggested-action", "pill"])
        .build();

    bottom_bar.append(&swatches_box);
    bottom_bar.append(&save_btn);
    bottom_bar.append(&adaptive_btn);
    bottom_bar.append(&match_btn);
    toolbar_view.add_bottom_bar(&bottom_bar);

    dialog.set_child(Some(&toolbar_view));

    // Prev / Next button & keyboard navigation
    {
        let state_c = Rc::clone(state);
        prev_btn.connect_clicked(move |_| {
            let next_idx = state_c
                .borrow()
                .wh_preview
                .as_ref()
                .and_then(|s| s.current_index.checked_sub(1));
            if let Some(i) = next_idx {
                load_wallhaven_preview_at(&state_c, i);
            }
        });
    }
    {
        let state_c = Rc::clone(state);
        next_btn.connect_clicked(move |_| {
            let next_idx = {
                let st = state_c.borrow();
                st.wh_preview.as_ref().and_then(|s| {
                    if s.current_index + 1 < st.wh_results.len() {
                        Some(s.current_index + 1)
                    } else {
                        None
                    }
                })
            };
            if let Some(i) = next_idx {
                load_wallhaven_preview_at(&state_c, i);
            }
        });
    }

    let key_ctrl = gtk::EventControllerKey::new();
    {
        let state_c = Rc::clone(state);
        key_ctrl.connect_key_pressed(move |_, key, _, _| match key {
            gdk::Key::Left => {
                let prev_idx = state_c
                    .borrow()
                    .wh_preview
                    .as_ref()
                    .and_then(|s| s.current_index.checked_sub(1));
                if let Some(i) = prev_idx {
                    load_wallhaven_preview_at(&state_c, i);
                    return glib::Propagation::Stop;
                }
                glib::Propagation::Proceed
            }
            gdk::Key::Right => {
                let next_idx = {
                    let st = state_c.borrow();
                    st.wh_preview.as_ref().and_then(|s| {
                        if s.current_index + 1 < st.wh_results.len() {
                            Some(s.current_index + 1)
                        } else {
                            None
                        }
                    })
                };
                if let Some(i) = next_idx {
                    load_wallhaven_preview_at(&state_c, i);
                    return glib::Propagation::Stop;
                }
                glib::Propagation::Proceed
            }
            _ => glib::Propagation::Proceed,
        });
    }
    toolbar_view.add_controller(key_ctrl);

    // Action buttons
    {
        let state_c = Rc::clone(state);
        let ui_c = Rc::clone(ui);
        save_btn.connect_clicked(move |_| {
            let wp_opt = {
                let st = state_c.borrow();
                st.wh_preview
                    .as_ref()
                    .and_then(|s| st.wh_results.get(s.current_index).cloned())
            };
            if let Some(wp) = wp_opt {
                start_wallhaven_save_only(&ui_c, wp);
            }
        });
    }
    {
        let state_c = Rc::clone(state);
        let ui_c = Rc::clone(ui);
        let dlg_c = dialog.clone();
        adaptive_btn.connect_clicked(move |_| {
            let wp_opt = {
                let st = state_c.borrow();
                st.wh_preview
                    .as_ref()
                    .and_then(|s| st.wh_results.get(s.current_index).cloned())
            };
            if let Some(wp) = wp_opt {
                dlg_c.close();
                start_wallhaven_download(&ui_c, wp, true);
            }
        });
    }
    {
        let state_c = Rc::clone(state);
        let ui_c = Rc::clone(ui);
        let dlg_c = dialog.clone();
        match_btn.connect_clicked(move |_| {
            let wp_opt = {
                let st = state_c.borrow();
                st.wh_preview
                    .as_ref()
                    .and_then(|s| st.wh_results.get(s.current_index).cloned())
            };
            if let Some(wp) = wp_opt {
                dlg_c.close();
                start_wallhaven_download(&ui_c, wp, false);
            }
        });
    }

    // Release texture & session state immediately when dialog closes
    {
        let state_c = Rc::clone(state);
        dialog.connect_closed(move |_| {
            let mut st = state_c.borrow_mut();
            st.wh_preview = None;
            st.wh_preview_token = st.wh_preview_token.wrapping_add(1);
            st.preview_color_provider.load_from_string("");
        });
    }

    {
        let mut st = state.borrow_mut();
        st.wh_preview_token = st.wh_preview_token.wrapping_add(1);
        let token = st.wh_preview_token;
        st.wh_preview = Some(WallhavenPreviewSession {
            token,
            current_index: index,
            title_widget,
            picture,
            loading_box,
            loading_spinner,
            swatches_box,
            prev_btn,
            next_btn,
        });
    }

    load_wallhaven_preview_at(state, index);
    dialog.present(Some(&ui.window));
}

fn load_wallhaven_preview_at(state: &Rc<RefCell<AppState>>, index: usize) {
    let (wp, token, total) = {
        let mut st = state.borrow_mut();
        let total = st.wh_results.len();
        let Some(wp) = st.wh_results.get(index).cloned() else {
            return;
        };
        st.wh_preview_token = st.wh_preview_token.wrapping_add(1);
        let token = st.wh_preview_token;
        if let Some(session) = st.wh_preview.as_mut() {
            session.token = token;
            session.current_index = index;
        } else {
            return;
        }
        (wp, token, total)
    };

    let mut css = String::with_capacity(256);
    {
        let st = state.borrow();
        let Some(session) = st.wh_preview.as_ref() else {
            return;
        };

        session.title_widget.set_title(&format!("wallhaven-{}", wp.id));
        let mut meta_parts: Vec<String> = Vec::new();
        if !wp.resolution.is_empty() {
            meta_parts.push(wp.resolution.clone());
        }
        if !wp.category.is_empty() {
            meta_parts.push(wp.category.clone());
        }
        let size_str = format_file_size(wp.file_size);
        if !size_str.is_empty() {
            meta_parts.push(size_str);
        }
        meta_parts.push(format!("{} / {}", index + 1, total));
        session.title_widget.set_subtitle(&meta_parts.join(" · "));

        session.prev_btn.set_sensitive(index > 0);
        session.next_btn.set_sensitive(index + 1 < total);

        while let Some(child) = session.swatches_box.first_child() {
            session.swatches_box.remove(&child);
        }
        for (i, hex) in wp.colors.iter().take(6).enumerate() {
            let cls = format!("kroma-pv-sw-{i}");
            css.push_str(&format!(".{cls} {{ background-color: {hex}; }}\n"));
            session.swatches_box.append(
                &gtk::Box::builder()
                    .css_classes(["kroma-swatch".to_string(), cls])
                    .tooltip_text(hex.as_str())
                    .build(),
            );
        }
        st.preview_color_provider.load_from_string(&css);

        // If full-resolution image is already cached or downloaded, show it immediately!
        if let Some(full_path) = cached_full_path(&wp) {
            set_picture_from_path(&session.picture, &full_path);
            session.loading_spinner.stop();
            session.loading_box.set_visible(false);
            return;
        }

        // Otherwise show cached thumbnail immediately as crisp placeholder while streaming full-res
        if let Some(thumb_path) = cached_thumbnail_path(&wp) {
            set_picture_from_path(&session.picture, &thumb_path);
        } else {
            session.picture.set_paintable(gtk::gdk::Paintable::NONE);
        }
        session.loading_box.set_visible(true);
        session.loading_spinner.start();
    }

    std::thread::spawn(move || {
        let result = download_preview(&wp).map_err(|e| e.to_string());
        post_ui_event(UiEvent::WallhavenPreviewReady { token, result });
    });
}

/// Opens a clean full-size preview dialog for the currently active local wallpaper.
fn open_local_wallpaper_preview(state: &Rc<RefCell<AppState>>, ui: &Rc<UiRefs>) {
    let wp = {
        let st = state.borrow();
        let Some(wp) = st.wallpaper.clone() else {
            return;
        };
        wp
    };

    let dialog = adw::Dialog::builder()
        .title("Current Wallpaper Preview")
        .content_width(960)
        .content_height(660)
        .follows_content_size(false)
        .build();

    let toolbar_view = adw::ToolbarView::new();
    let header = adw::HeaderBar::new();
    let fname = wp
        .path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("Wallpaper");
    let tone = if wp.is_dark { "Dark mood" } else { "Light mood" };
    let subtitle = format!("{tone} · {}", wp.path.display());
    header.set_title_widget(Some(&adw::WindowTitle::new(fname, &subtitle)));
    toolbar_view.add_top_bar(&header);

    let picture = gtk::Picture::builder()
        .can_shrink(true)
        .hexpand(true)
        .vexpand(true)
        .content_fit(gtk::ContentFit::Contain)
        .build();
    let display_path = decode_to_temp_png_if_jxl(&wp.path).unwrap_or_else(|| wp.path.clone());
    set_picture_from_path(&picture, &display_path);

    let stage_box = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .hexpand(true)
        .vexpand(true)
        .margin_top(10)
        .margin_bottom(10)
        .margin_start(14)
        .margin_end(14)
        .css_classes(["kroma-preview-stage"])
        .build();
    stage_box.append(&picture);
    toolbar_view.set_content(Some(&stage_box));

    let bottom_bar = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(10)
        .css_classes(["kroma-preview-bar"])
        .build();

    let mut css = String::with_capacity(256);
    for (i, dc) in wp.dominant_colors.iter().take(6).enumerate() {
        let hex = dc.rgb.to_hex();
        let cls = format!("kroma-pv-loc-{i}");
        css.push_str(&format!(".{cls} {{ background-color: {hex}; }}\n"));
        bottom_bar.append(
            &gtk::Box::builder()
                .css_classes(["kroma-swatch".to_string(), cls])
                .tooltip_text(format!("{hex} ({:.0}%)", dc.weight * 100.0))
                .build(),
        );
    }
    state.borrow().preview_color_provider.load_from_string(&css);

    bottom_bar.append(&gtk::Box::builder().hexpand(true).build());
    bottom_bar.append(
        &gtk::Label::builder()
            .label(format!(
                "Primary {} · Secondary {}",
                wp.primary_accent.to_hex(),
                wp.secondary_accent.to_hex()
            ))
            .css_classes(["caption", "dim-label"])
            .build(),
    );

    toolbar_view.add_bottom_bar(&bottom_bar);
    dialog.set_child(Some(&toolbar_view));

    {
        let state_c = Rc::clone(state);
        dialog.connect_closed(move |_| {
            state_c.borrow().preview_color_provider.load_from_string("");
        });
    }

    dialog.present(Some(&ui.window));
}

fn resolve_active_palette(st: &AppState, name: &str) -> Option<Palette> {
    if name.starts_with("Wallpaper") {
        st.dynamic_palette.clone()
    } else {
        st.registry.find_by_name(name).cloned()
    }
}

fn reload_wallpaper_and_apply_best(state: &Rc<RefCell<AppState>>, ui: &Rc<UiRefs>) {
    match desktop::current_wallpaper().and_then(|p| analyze_wallpaper(&p)) {
        Ok(analysis) => {
            {
                let mut st = state.borrow_mut();
                st.dynamic_palette =
                    Some(generate_wallpaper_palette(&analysis, st.config.scheme_type));
                st.wallpaper = Some(analysis);
                st.themes_dirty = true;
            }
            apply_best_match(state, ui);
        }
        Err(e) => show_toast(ui, &format!("Wallpaper analysis failed: {e}")),
    }
}

fn apply_best_match(state: &Rc<RefCell<AppState>>, ui: &Rc<UiRefs>) {
    let best_palette = {
        let st = state.borrow();
        let Some(wp) = st.wallpaper.as_ref() else {
            return;
        };
        let variant = resolve_variant(&st.config, Some(wp.is_dark));
        let ranked = rank_palettes(st.registry.all(), wp, variant, st.config.source_filter);
        ranked.first().map(|m| (m.palette.clone(), m.score))
    };

    if let Some((palette, score)) = best_palette {
        apply_async(state, ui, &palette, Some(score));
    } else {
        show_toast(ui, "No palettes available for the selected filter");
    }
}

/// Immediately updates Kroma's own live preview and applies GNOME + template files asynchronously
/// on a worker thread so the UI never stutters (even when heavy hooks like Papirus run).
fn apply_async(
    state: &Rc<RefCell<AppState>>,
    ui: &Rc<UiRefs>,
    palette: &Palette,
    score: Option<f32>,
) {
    let (config_snapshot, variant, wp_path) = {
        let mut st = state.borrow_mut();
        let variant = resolve_variant(&st.config, st.wallpaper.as_ref().map(|w| w.is_dark));
        st.config.active_theme = Some(palette.name.clone());
        st.config.active_variant = Some(variant);
        st.themes_dirty = true;
        let _ = st.config.save();
        update_live_preview_css(&st.live_theme_provider, palette, variant);
        let wp_path = st.wallpaper.as_ref().map(|w| w.path.clone());
        (st.config.clone(), variant, wp_path)
    };

    let style_mgr = adw::StyleManager::default();
    style_mgr.set_color_scheme(match variant {
        ThemeVariant::Dark => adw::ColorScheme::ForceDark,
        ThemeVariant::Light => adw::ColorScheme::ForceLight,
    });

    refresh_visible(state, ui);

    let pal_owned = palette.clone();
    std::thread::spawn(move || {
        let result =
            apply_palette(&pal_owned, variant, wp_path.as_deref(), &config_snapshot)
                .map_err(|e| e.to_string());
        post_ui_event(UiEvent::ThemeApplied { result, score });
    });
}

fn update_live_preview_css(provider: &gtk::CssProvider, palette: &Palette, variant: ThemeVariant) {
    let css = render_gtk4_css(palette, variant, palette.roles(variant));
    provider.load_from_string(&css);
}

fn refresh_visible(state: &Rc<RefCell<AppState>>, ui: &Rc<UiRefs>) {
    refresh_overview_and_counts(state, ui);
    match ui.view_stack.visible_child_name().as_deref() {
        Some("themes") => rebuild_theme_grid(state, ui),
        Some("app-theming") => {
            ensure_templates_tab_initialized(state, ui);
            rebuild_template_list(state, ui);
        }
        _ => {}
    }
}

fn refresh_overview_and_counts(state: &Rc<RefCell<AppState>>, ui: &Rc<UiRefs>) {
    refresh_theme_filter_counts(state, ui);
    refresh_hero(state, ui);
    refresh_active_summary(state, ui);
    if state.borrow().templates_initialized {
        refresh_template_counts(state, ui);
    }
}

fn refresh_theme_filter_counts(state: &Rc<RefCell<AppState>>, ui: &Rc<UiRefs>) {
    let st = state.borrow();
    let (official, community, custom) = st.registry.counts();
    let total = official + community + custom;
    ui.btn_all.set_label(&format!("All ({total})"));
    ui.btn_official.set_label(&format!("Official ({official})"));
    ui.btn_community
        .set_label(&format!("Community ({community})"));
    ui.btn_custom.set_label(&format!("Custom ({custom})"));
}

fn refresh_template_counts(state: &Rc<RefCell<AppState>>, ui: &Rc<UiRefs>) {
    let st = state.borrow();
    let reg = TemplateRegistry::global();
    let (tpl_off, tpl_comm) = reg.counts();
    let tpl_enabled = count_enabled(reg, &st.config);
    let tpl_total = tpl_off + tpl_comm;
    ui.tpl_btn_all.set_label(&format!("All ({tpl_total})"));
    ui.tpl_btn_official.set_label(&format!("Official ({tpl_off})"));
    ui.tpl_btn_community
        .set_label(&format!("Community ({tpl_comm})"));
    ui.tpl_btn_enabled
        .set_label(&format!("Enabled ({tpl_enabled})"));
    ui.tpl_summary_label.set_label(&format!(
        "{tpl_enabled} of {tpl_total} templates active ({tpl_off} official, {tpl_comm} community) — all applied as kroma.*"
    ));
}

fn refresh_active_summary(state: &Rc<RefCell<AppState>>, ui: &Rc<UiRefs>) {
    let st = state.borrow();
    let enabled_tpls = st.config.enabled_templates.len();
    if let Some(active) = st.config.active_theme.as_deref() {
        let variant = resolve_variant(&st.config, st.wallpaper.as_ref().map(|w| w.is_dark));
        let v_str = match variant {
            ThemeVariant::Dark => "Dark",
            ThemeVariant::Light => "Light",
        };
        let src = st
            .registry
            .find_by_name(active)
            .map(|p| p.source.label())
            .unwrap_or("Dynamic");
        ui.active_summary_title
            .set_label(&format!("{active} ({v_str})"));
        ui.active_summary_subtitle.set_label(&format!(
            "{src} palette · Scheme: {} · {enabled_tpls} app templates enabled",
            st.config.scheme_type.label()
        ));
    } else {
        ui.active_summary_title
            .set_label("Default GNOME / Adwaita");
        ui.active_summary_subtitle.set_label(&format!(
            "Click Match Wallpaper or Apply Adaptive Scheme ({}) · {enabled_tpls} app templates ready",
            st.config.scheme_type.label()
        ));
    }
}

fn refresh_hero(state: &Rc<RefCell<AppState>>, ui: &Rc<UiRefs>) {
    let st = state.borrow();

    while let Some(child) = ui.swatch_box.first_child() {
        ui.swatch_box.remove(&child);
    }
    while let Some(child) = ui.scheme_preview_box.first_child() {
        ui.scheme_preview_box.remove(&child);
    }

    let Some(wp) = st.wallpaper.as_ref() else {
        ui.wallpaper_name_label
            .set_label("No active wallpaper detected");
        ui.wallpaper_meta_label
            .set_label("Pick a local file or fetch one from Wallhaven");
        ui.top_match_label.set_label("");
        ui.apply_best_btn.set_sensitive(false);
        ui.apply_adaptive_btn.set_sensitive(false);
        return;
    };

    ui.apply_best_btn.set_sensitive(true);
    ui.apply_adaptive_btn.set_sensitive(true);

    let preview_path = decode_to_temp_png_if_jxl(&wp.path).unwrap_or_else(|| wp.path.clone());
    set_picture_from_path(&ui.wallpaper_picture, &preview_path);

    let fname = wp
        .path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("Wallpaper");
    ui.wallpaper_name_label.set_label(fname);

    let tone = if wp.is_dark { "Dark mood" } else { "Light mood" };
    ui.wallpaper_meta_label.set_label(&format!(
        "{tone} · Primary {} · Secondary {} · {}",
        wp.primary_accent.to_hex(),
        wp.secondary_accent.to_hex(),
        wp.path.display()
    ));

    let mut hero_css = String::with_capacity(512);
    for (idx, dc) in wp.dominant_colors.iter().take(6).enumerate() {
        let hex = dc.rgb.to_hex();
        hero_css.push_str(&format!(".kroma-wp-sw-{idx} {{ background-color: {hex}; }}\n"));
        ui.swatch_box.append(
            &gtk::Box::builder()
                .css_classes(["kroma-swatch", &format!("kroma-wp-sw-{idx}")])
                .tooltip_text(format!("{hex} ({:.0}%)", dc.weight * 100.0))
                .build(),
        );
    }

    let variant = resolve_variant(&st.config, Some(wp.is_dark));
    if let Some(dyn_pal) = st.dynamic_palette.as_ref() {
        let r = dyn_pal.roles(variant);
        for (i, (label, hex)) in [
            ("Surface", &r.surface),
            ("Container", &r.surface_variant),
            ("Primary", &r.primary),
            ("Secondary", &r.secondary),
            ("Tertiary", &r.tertiary),
        ]
        .iter()
        .enumerate()
        {
            hero_css.push_str(&format!(".kroma-sch-sw-{i} {{ background-color: {hex}; }}\n"));
            ui.scheme_preview_box.append(
                &gtk::Box::builder()
                    .css_classes(["kroma-scheme-swatch", &format!("kroma-sch-sw-{i}")])
                    .tooltip_text(format!("{label}: {hex}"))
                    .build(),
            );
        }
    }
    st.hero_swatch_provider.load_from_string(&hero_css);

    let ranked = rank_palettes(st.registry.all(), wp, variant, st.config.source_filter);
    if let Some(best) = ranked.first() {
        ui.top_match_label.set_label(&format!(
            "Best Match: {}  ({:.0}% · {})",
            best.palette.name,
            best.score,
            best.palette.source.label()
        ));
    } else {
        ui.top_match_label
            .set_label("No themes match the current source filter");
    }
}

fn rebuild_theme_grid(state: &Rc<RefCell<AppState>>, ui: &Rc<UiRefs>) {
    while let Some(child) = ui.flow_box.first_child() {
        ui.flow_box.remove(&child);
    }

    // Store lightweight card metadata only (avoid cloning full Palette structs into every closure)
    struct CardMeta {
        name: String,
        source: PaletteSource,
        score: Option<f32>,
        surface: String,
        on_surface: String,
        surface_variant: String,
        primary: String,
        secondary: String,
        tertiary: String,
        error: String,
    }

    let (items, variant, active_name) = {
        let mut st = state.borrow_mut();
        st.themes_dirty = false;
        let variant = resolve_variant(&st.config, st.wallpaper.as_ref().map(|w| w.is_dark));
        let query = st.theme_search.trim().to_lowercase();

        let score_map: HashMap<String, f32> = if let Some(wp) = st.wallpaper.as_ref() {
            rank_palettes(st.registry.all(), wp, variant, SourceFilter::All)
                .into_iter()
                .map(|m| (m.palette.name.clone(), m.score))
                .collect()
        } else {
            HashMap::new()
        };

        let mut list: Vec<CardMeta> = st
            .registry
            .all()
            .iter()
            .filter(|p| p.source.matches_filter(st.config.source_filter))
            .filter(|p| {
                query.is_empty()
                    || p.name.to_lowercase().contains(&query)
                    || p.base
                        .as_deref()
                        .map(|b| b.to_lowercase().contains(&query))
                        .unwrap_or(false)
            })
            .map(|p| {
                let r = p.roles(variant);
                CardMeta {
                    name: p.name.clone(),
                    source: p.source,
                    score: score_map.get(&p.name).copied(),
                    surface: r.surface.clone(),
                    on_surface: r.on_surface.clone(),
                    surface_variant: r.surface_variant.clone(),
                    primary: r.primary.clone(),
                    secondary: r.secondary.clone(),
                    tertiary: r.tertiary.clone(),
                    error: r.error.clone(),
                }
            })
            .collect();

        match st.sort_order {
            SortOrder::BestMatch => {
                list.sort_by(|a, b| {
                    b.score
                        .unwrap_or(0.0)
                        .partial_cmp(&a.score.unwrap_or(0.0))
                        .unwrap_or(std::cmp::Ordering::Equal)
                        .then_with(|| a.name.cmp(&b.name))
                });
            }
            SortOrder::Alphabetical => {
                list.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
            }
        }

        (list, variant, st.config.active_theme.clone())
    };

    ui.theme_count_label.set_label(&format!(
        "Showing {} Noctalia palettes ({} variant) — click any card to apply",
        items.len(),
        match variant {
            ThemeVariant::Dark => "Dark",
            ThemeVariant::Light => "Light",
        }
    ));

    let mut css = String::with_capacity(items.len() * 240);

    for (idx, item) in items.iter().enumerate() {
        css.push_str(&format!(
            ".kc-{idx} {{ background-color: {surf}; color: {fg}; }}\n\
             .kc-{idx}-var {{ background-color: {svar}; border-radius: 10px; padding: 8px; }}\n\
             .kc-{idx}-p {{ background-color: {p}; }}\n\
             .kc-{idx}-s {{ background-color: {s}; }}\n\
             .kc-{idx}-t {{ background-color: {t}; }}\n\
             .kc-{idx}-e {{ background-color: {e}; }}\n\
             .kc-{idx}-bar {{ background-color: {p}; }}\n",
            surf = item.surface,
            fg = item.on_surface,
            svar = item.surface_variant,
            p = item.primary,
            s = item.secondary,
            t = item.tertiary,
            e = item.error,
        ));

        let is_active = active_name
            .as_deref()
            .map(|a| a.eq_ignore_ascii_case(&item.name))
            .unwrap_or(false);

        let card_btn = gtk::Button::builder()
            .has_frame(false)
            .css_classes(if is_active {
                vec![
                    "kroma-card".to_string(),
                    "kroma-card-active".to_string(),
                    format!("kc-{idx}"),
                ]
            } else {
                vec!["kroma-card".to_string(), format!("kc-{idx}")]
            })
            .build();

        let card_inner = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(8)
            .build();

        let title_row = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(6)
            .build();
        title_row.append(
            &gtk::Label::builder()
                .label(&item.name)
                .xalign(0.0)
                .hexpand(true)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .css_classes(["heading"])
                .build(),
        );
        if is_active {
            title_row.append(&gtk::Image::from_icon_name("object-select-symbolic"));
        }
        card_inner.append(&title_row);

        let preview_panel = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(8)
            .css_classes([format!("kc-{idx}-var")])
            .build();
        preview_panel.append(
            &gtk::Box::builder()
                .css_classes(["kroma-mini-bar".to_string(), format!("kc-{idx}-bar")])
                .build(),
        );
        let dots_row = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(6)
            .build();
        for suffix in ["p", "s", "t", "e"] {
            dots_row.append(
                &gtk::Box::builder()
                    .css_classes(["kroma-mini-dot".to_string(), format!("kc-{idx}-{suffix}")])
                    .build(),
            );
        }
        preview_panel.append(&dots_row);
        card_inner.append(&preview_panel);

        let badge_row = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(6)
            .build();
        let source_class = match item.source {
            PaletteSource::Official => "kroma-pill-official",
            PaletteSource::Community => "kroma-pill-community",
            PaletteSource::Custom | PaletteSource::Dynamic => "kroma-pill-custom",
        };
        badge_row.append(
            &gtk::Label::builder()
                .label(item.source.label())
                .css_classes(["kroma-pill", source_class])
                .build(),
        );
        if let Some(sc) = item.score {
            badge_row.append(&gtk::Box::builder().hexpand(true).build());
            badge_row.append(
                &gtk::Label::builder()
                    .label(format!("{sc:.0}%"))
                    .css_classes(["kroma-pill", "kroma-pill-score"])
                    .build(),
            );
        }
        card_inner.append(&badge_row);
        card_btn.set_child(Some(&card_inner));

        // Capture only the 12-byte theme name String (no heavy Palette clone!)
        let state_click = Rc::clone(state);
        let ui_click = Rc::clone(ui);
        let pal_name = item.name.clone();
        let sc_copy = item.score;
        card_btn.connect_clicked(move |_| {
            let pal_opt = state_click
                .borrow()
                .registry
                .find_by_name(&pal_name)
                .cloned();
            if let Some(pal) = pal_opt {
                apply_async(&state_click, &ui_click, &pal, sc_copy);
            }
        });

        ui.flow_box.insert(&card_btn, -1);
    }

    state.borrow().dynamic_card_provider.load_from_string(&css);
}

fn rebuild_template_list(state: &Rc<RefCell<AppState>>, ui: &Rc<UiRefs>) {
    while let Some(child) = ui.tpl_list_box.first_child() {
        ui.tpl_list_box.remove(&child);
    }

    let reg = TemplateRegistry::global();

    // Only collect references into static TemplateRegistry — ZERO heavy AppTemplate clones!
    let rows: Vec<(&'static crate::templates::AppTemplate, bool, bool)> = {
        let mut st = state.borrow_mut();
        st.templates_dirty = false;
        let q = st.tpl_search.trim().to_lowercase();
        let empty_set = HashSet::new();
        let installed_set = st.installed_template_ids.as_ref().unwrap_or(&empty_set);

        let mut list: Vec<(&'static crate::templates::AppTemplate, bool, bool)> = reg
            .all()
            .iter()
            .filter_map(|tpl| {
                let enabled = st.config.is_template_enabled(&tpl.id);
                let installed = installed_set.contains(&tpl.id);

                match st.tpl_source_filter {
                    TemplateSourceFilter::All => {}
                    TemplateSourceFilter::Official if tpl.source != TemplateSource::Official => {
                        return None;
                    }
                    TemplateSourceFilter::Community if tpl.source != TemplateSource::Community => {
                        return None;
                    }
                    TemplateSourceFilter::EnabledOnly if !enabled => return None,
                    _ => {}
                }

                if st.tpl_installed_only && !installed {
                    return None;
                }
                if st.tpl_category_filter != "all"
                    && tpl.category.to_lowercase() != st.tpl_category_filter
                {
                    return None;
                }
                if !q.is_empty() {
                    let matches_q = tpl.id.to_lowercase().contains(&q)
                        || tpl.name.to_lowercase().contains(&q)
                        || tpl.category.to_lowercase().contains(&q)
                        || tpl.description.to_lowercase().contains(&q);
                    if !matches_q {
                        return None;
                    }
                }
                Some((tpl, enabled, installed))
            })
            .collect();

        list.sort_by(|a, b| {
            b.1.cmp(&a.1)
                .then_with(|| {
                    let ra = matches!(a.0.source, TemplateSource::Community);
                    let rb = matches!(b.0.source, TemplateSource::Community);
                    ra.cmp(&rb)
                })
                .then_with(|| a.0.name.to_lowercase().cmp(&b.0.name.to_lowercase()))
        });
        list
    };

    ui.tpl_count_label.set_label(&format!(
        "Showing {} application templates — toggle any app to sync kroma.* automatically",
        rows.len()
    ));

    if rows.is_empty() {
        ui.tpl_list_box.append(
            &gtk::Label::builder()
                .label("No application templates match the current filters.")
                .margin_top(28)
                .margin_bottom(28)
                .css_classes(["dim-label"])
                .build(),
        );
        return;
    }

    for (tpl, enabled, installed) in rows {
        let row_box = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(12)
            .css_classes(["kroma-tpl-row"])
            .build();

        let left = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(4)
            .hexpand(true)
            .build();

        let title_line = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(8)
            .build();

        title_line.append(
            &gtk::Label::builder()
                .label(&tpl.name)
                .xalign(0.0)
                .css_classes(["heading"])
                .build(),
        );

        let src_cls = match tpl.source {
            TemplateSource::Official => "kroma-pill-official",
            TemplateSource::Community => "kroma-pill-community",
        };
        title_line.append(
            &gtk::Label::builder()
                .label(tpl.source.label())
                .css_classes(["kroma-pill", src_cls])
                .build(),
        );
        title_line.append(
            &gtk::Label::builder()
                .label(tpl.category_label())
                .css_classes(["kroma-pill", "kroma-pill-community"])
                .build(),
        );
        if installed {
            title_line.append(
                &gtk::Label::builder()
                    .label("Installed")
                    .css_classes(["kroma-pill", "kroma-pill-installed"])
                    .build(),
            );
        }
        left.append(&title_line);

        left.append(
            &gtk::Label::builder()
                .label(&tpl.description)
                .xalign(0.0)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .css_classes(["caption"])
                .build(),
        );
        left.append(
            &gtk::Label::builder()
                .label(format!("Output: {}", tpl.primary_output_preview()))
                .xalign(0.0)
                .ellipsize(gtk::pango::EllipsizeMode::Middle)
                .css_classes(["caption", "dim-label"])
                .build(),
        );

        let switch = gtk::Switch::builder()
            .active(enabled)
            .valign(gtk::Align::Center)
            .build();

        // Capture ONLY a lightweight &'static AppTemplate pointer (zero heap duplication!)
        let state_sw = Rc::clone(state);
        let ui_sw = Rc::clone(ui);
        switch.connect_state_set(move |_, is_on| {
            let (cfg_snap, active_pal, variant, wp_path) = {
                let mut st = state_sw.borrow_mut();
                st.config.set_template_enabled(&tpl.id, is_on);
                let _ = st.config.save();
                let active_name = st.config.active_theme.as_deref().unwrap_or("Noctalia");
                let pal = resolve_active_palette(&st, active_name);
                let variant = resolve_variant(&st.config, st.wallpaper.as_ref().map(|w| w.is_dark));
                let wp = st.wallpaper.as_ref().map(|w| w.path.clone());
                (st.config.clone(), pal, variant, wp)
            };

            if is_on {
                if let Some(pal) = active_pal {
                    if matches!(tpl.id.as_str(), "gtk4" | "gtk3" | "gnome-shell") {
                        apply_async(&state_sw, &ui_sw, &pal, None);
                    } else {
                        show_toast(&ui_sw, &format!("Applying '{}'…", tpl.name));
                        std::thread::spawn(move || {
                            let ctx = RenderContext::new(&pal, variant, wp_path.as_deref());
                            let res = apply_single_template(tpl, &ctx, cfg_snap.run_template_hooks)
                                .map_err(|e| e.to_string());
                            post_ui_event(UiEvent::SingleTemplateApplied {
                                name: tpl.name.clone(),
                                theme_name: pal.name,
                                result: res,
                            });
                        });
                    }
                } else {
                    show_toast(&ui_sw, &format!("Enabled template '{}'", tpl.name));
                }
            } else {
                if tpl.id == "gnome-shell" {
                    disable_gnome_shell_theme();
                } else {
                    std::thread::spawn(move || {
                        let _ = undo_template(tpl);
                    });
                }
                show_toast(&ui_sw, &format!("Disabled template '{}'", tpl.name));
            }

            refresh_template_counts(&state_sw, &ui_sw);
            refresh_active_summary(&state_sw, &ui_sw);
            glib::Propagation::Proceed
        });

        row_box.append(&left);
        row_box.append(&switch);
        ui.tpl_list_box.append(&row_box);
    }
}

fn open_update_dialog(state: &Rc<RefCell<AppState>>, ui: &Rc<UiRefs>, info: UpdateInfo) {
    let dialog = adw::Dialog::builder()
        .title("Kroma Updates")
        .content_width(480)
        .content_height(340)
        .follows_content_size(true)
        .build();

    let tv = adw::ToolbarView::new();
    let header = adw::HeaderBar::new();
    let pkg_kind = if info.is_appimage {
        "AppImage"
    } else {
        "Linux x86_64 binary"
    };
    header.set_title_widget(Some(&adw::WindowTitle::new("Kroma Updates", pkg_kind)));
    tv.add_top_bar(&header);

    let body = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .margin_top(18)
        .margin_bottom(18)
        .margin_start(20)
        .margin_end(20)
        .build();

    let heading_text = if info.has_update {
        format!("Update Available: {}", info.tag_name)
    } else {
        format!("Kroma v{} is Up to Date", info.current_version)
    };
    body.append(
        &gtk::Label::builder()
            .label(&heading_text)
            .xalign(0.0)
            .css_classes(["title-2"])
            .build(),
    );

    let asset_summary = match &info.asset_name {
        Some(name) if info.asset_size > 0 => {
            format!("{name} ({})", format_file_size(info.asset_size))
        }
        Some(name) => name.clone(),
        None => format!("No matching {pkg_kind} asset found in {}", info.tag_name),
    };
    body.append(
        &gtk::Label::builder()
            .label(format!(
                "Installed: v{}  ·  Latest: {}\nPackage: {}",
                info.current_version, info.tag_name, asset_summary
            ))
            .xalign(0.0)
            .wrap(true)
            .css_classes(["caption", "dim-label"])
            .build(),
    );

    if !info.release_notes.is_empty() {
        let notes_scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .min_content_height(90)
            .max_content_height(160)
            .build();
        let notes_label = gtk::Label::builder()
            .label(&info.release_notes)
            .xalign(0.0)
            .yalign(0.0)
            .wrap(true)
            .selectable(true)
            .css_classes(["caption"])
            .build();
        notes_scroll.set_child(Some(&notes_label));
        body.append(&notes_scroll);
    }

    let status_row = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(8)
        .margin_top(4)
        .build();
    let spinner = gtk::Spinner::builder().visible(false).build();
    let status_label = gtk::Label::builder()
        .label(if info.has_update {
            format!(
                "Ready to download and update directly ({pkg_kind})."
            )
        } else {
            "You are already running the latest release.".to_string()
        })
        .xalign(0.0)
        .wrap(true)
        .hexpand(true)
        .css_classes(["caption"])
        .build();
    status_row.append(&spinner);
    status_row.append(&status_label);
    body.append(&status_row);

    let btn_row = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(10)
        .halign(gtk::Align::End)
        .margin_top(8)
        .build();

    let close_btn = gtk::Button::builder()
        .label("Close")
        .css_classes(["pill"])
        .build();

    let action_btn = gtk::Button::builder()
        .label(if info.has_update {
            "Update Now"
        } else {
            "Reinstall Latest"
        })
        .sensitive(info.asset_url.is_some())
        .css_classes(if info.has_update {
            vec!["suggested-action", "pill"]
        } else {
            vec!["pill"]
        })
        .build();

    let restart_btn = gtk::Button::builder()
        .label("Restart Kroma")
        .visible(false)
        .css_classes(["suggested-action", "pill"])
        .build();

    btn_row.append(&close_btn);
    btn_row.append(&action_btn);
    btn_row.append(&restart_btn);
    body.append(&btn_row);

    tv.set_content(Some(&body));
    dialog.set_child(Some(&tv));

    let updated_path: Rc<RefCell<Option<PathBuf>>> = Rc::new(RefCell::new(None));

    {
        let dlg_c = dialog.clone();
        close_btn.connect_clicked(move |_| {
            dlg_c.close();
        });
    }
    {
        let info_c = info.clone();
        let spin_c = spinner.clone();
        let lbl_c = status_label.clone();
        let btn_c = action_btn.clone();
        action_btn.connect_clicked(move |_| {
            btn_c.set_sensitive(false);
            spin_c.set_visible(true);
            spin_c.start();
            lbl_c.set_label(&format!(
                "Downloading & installing {}…",
                info_c.tag_name
            ));
            let info_bg = info_c.clone();
            std::thread::spawn(move || {
                let res = updater::perform_update(&info_bg).map_err(|e| e.to_string());
                post_ui_event(UiEvent::UpdateCompleted(res));
            });
        });
    }
    {
        let path_slot = Rc::clone(&updated_path);
        let ui_c = Rc::clone(ui);
        let dlg_c = dialog.clone();
        restart_btn.connect_clicked(move |_| {
            if let Some(bin_path) = path_slot.borrow().clone() {
                match updater::relaunch_binary(&bin_path) {
                    Ok(()) => {
                        dlg_c.close();
                        ui_c.window.close();
                    }
                    Err(e) => show_toast(&ui_c, &format!("Restart failed: {e}")),
                }
            }
        });
    }
    {
        let state_c = Rc::clone(state);
        dialog.connect_closed(move |_| {
            state_c.borrow_mut().update_dialog = None;
        });
    }

    state.borrow_mut().update_dialog = Some(UpdateDialogSession {
        status_label,
        spinner,
        action_btn,
        restart_btn,
        updated_path,
    });

    dialog.present(Some(&ui.window));
}

fn set_picture_from_path(picture: &gtk::Picture, path: &Path) {
    if let Ok(tex) = gdk::Texture::from_filename(path) {
        picture.set_paintable(Some(&tex));
    } else {
        picture.set_filename(Some(path));
    }
}

fn show_toast(ui: &Rc<UiRefs>, message: &str) {
    let toast = adw::Toast::new(message);
    toast.set_timeout(3);
    ui.toast_overlay.add_toast(toast);
}
