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
use crate::ui::styles::{
    category_icon_name, clean_markdown_snippet, format_file_size, BASE_APP_CSS,
};
use crate::updater::{self, UpdateInfo, UpdateResult, CURRENT_VERSION};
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
    installed_template_ids: Option<HashSet<String>>,
    wallpaper: Option<WallpaperAnalysis>,
    dynamic_palette: Option<Palette>,

    // Lazy dirty flags so hidden pages never waste CPU/RAM rebuilding widgets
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

    // Update dialog state
    update_dialog: Option<UpdateDialogSession>,
    update_checking: bool,

    // Scoped CSS providers (reloaded cleanly in place — zero provider leaks)
    live_theme_provider: gtk::CssProvider,
    hero_swatch_provider: gtk::CssProvider,
    scheme_cards_provider: gtk::CssProvider,
    dynamic_card_provider: gtk::CssProvider,
    wh_color_provider: gtk::CssProvider,
    preview_color_provider: gtk::CssProvider,
    _watcher: Option<BackgroundWatcher>,
}

struct UiRefs {
    window: adw::ApplicationWindow,
    toast_overlay: adw::ToastOverlay,
    split_view: adw::NavigationSplitView,
    page_stack: gtk::Stack,
    content_title: adw::WindowTitle,
    nav_list: gtk::ListBox,
    nav_themes_badge: gtk::Label,
    nav_apps_badge: gtk::Label,

    // Pinned Sidebar Dock
    dock_theme_label: gtk::Label,
    dock_meta_label: gtk::Label,
    dock_strip_box: gtk::Box,

    // Page 1: Studio
    wallpaper_picture: gtk::Picture,
    wallpaper_mood_pill: gtk::Label,
    wallpaper_name_label: gtk::Label,
    wallpaper_meta_label: gtk::Label,
    swatch_box: gtk::Box,
    top_match_label: gtk::Label,
    apply_best_btn: gtk::Button,
    apply_adaptive_btn: gtk::Button,
    scheme_desc_label: gtk::Label,
    scheme_flow_box: gtk::FlowBox,
    active_summary_title: gtk::Label,
    active_summary_subtitle: gtk::Label,
    active_swatches_box: gtk::Box,
    apps_status_title: gtk::Label,
    apps_status_subtitle: gtk::Label,

    // Page 2: Wallhaven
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

    // Page 3: Themes
    flow_box: gtk::FlowBox,
    theme_count_label: gtk::Label,
    btn_all: gtk::ToggleButton,
    btn_official: gtk::ToggleButton,
    btn_community: gtk::ToggleButton,
    btn_custom: gtk::ToggleButton,

    // Page 4: App Theming
    tpl_list_box: gtk::ListBox,
    tpl_summary_label: gtk::Label,
    tpl_count_label: gtk::Label,
    tpl_btn_all: gtk::ToggleButton,
    tpl_btn_official: gtk::ToggleButton,
    tpl_btn_community: gtk::ToggleButton,
    tpl_btn_enabled: gtk::ToggleButton,
    disable_all_tpl_btn: gtk::Button,
    restore_recent_tpl_btn: gtk::Button,
    cat_dropdown: gtk::DropDown,
    cat_keys: Rc<RefCell<Vec<String>>>,
}

const NAV_PAGES: &[(&str, &str, &str, &str)] = &[
    (
        "studio",
        "Studio",
        "Wallpaper palette & adaptive schemes",
        "image-x-generic-symbolic",
    ),
    (
        "wallhaven",
        "Wallhaven",
        "Discover & preview high-res wallpapers",
        "folder-download-symbolic",
    ),
    (
        "themes",
        "Themes",
        "Official & community Noctalia palettes",
        "applications-graphics-symbolic",
    ),
    (
        "app-theming",
        "App Theming",
        "Sync kroma.* templates across apps",
        "application-x-executable-symbolic",
    ),
    (
        "settings",
        "Settings",
        "Automation, shell integration & updates",
        "emblem-system-symbolic",
    ),
];

pub fn build_main_window(app: &adw::Application) {
    let display = gdk::Display::default().expect("Failed to connect to display");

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

    let scheme_cards_provider = gtk::CssProvider::new();
    gtk::style_context_add_provider_for_display(
        &display,
        &scheme_cards_provider,
        gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 3,
    );

    let dynamic_card_provider = gtk::CssProvider::new();
    gtk::style_context_add_provider_for_display(
        &display,
        &dynamic_card_provider,
        gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 4,
    );

    let wh_color_provider = gtk::CssProvider::new();
    gtk::style_context_add_provider_for_display(
        &display,
        &wh_color_provider,
        gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 5,
    );

    let preview_color_provider = gtk::CssProvider::new();
    gtk::style_context_add_provider_for_display(
        &display,
        &preview_color_provider,
        gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 6,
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
        scheme_cards_provider,
        dynamic_card_provider,
        wh_color_provider,
        preview_color_provider,
        _watcher: None,
    }));

    let window = adw::ApplicationWindow::builder()
        .application(app)
        .title("Kroma")
        .icon_name(APP_ID)
        .default_width(1180)
        .default_height(800)
        .width_request(520)
        .height_request(560)
        .build();

    let toast_overlay = adw::ToastOverlay::new();

    // =========================================================================
    // NAVIGATION SPLIT VIEW (SIDEBAR RAIL + MAIN STUDIO STAGE)
    // =========================================================================
    let split_view = adw::NavigationSplitView::builder()
        .min_sidebar_width(238.0)
        .max_sidebar_width(270.0)
        .sidebar_width_fraction(0.22)
        .build();

    // Responsive collapse below 780px
    let collapse_bp = adw::Breakpoint::new(adw::BreakpointCondition::new_length(
        adw::BreakpointConditionLengthType::MaxWidth,
        780.0,
        adw::LengthUnit::Px,
    ));
    collapse_bp.add_setter(&split_view, "collapsed", Some(&true.to_value()));
    window.add_breakpoint(collapse_bp);

    // --- LEFT SIDEBAR ---
    let sidebar_toolbar = adw::ToolbarView::new();
    let sidebar_header = adw::HeaderBar::builder()
        .show_end_title_buttons(false)
        .build();

    let brand_box = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(8)
        .valign(gtk::Align::Center)
        .build();
    let brand_icon = gtk::Image::builder()
        .icon_name(APP_ID)
        .pixel_size(22)
        .build();
    brand_box.append(&brand_icon);
    brand_box.append(
        &gtk::Label::builder()
            .label("Kroma")
            .css_classes(["title-4"])
            .build(),
    );
    brand_box.append(
        &gtk::Label::builder()
            .label(format!("v{CURRENT_VERSION}"))
            .css_classes(["kroma-brand-badge"])
            .valign(gtk::Align::Center)
            .build(),
    );
    sidebar_header.set_title_widget(Some(&brand_box));
    sidebar_toolbar.add_top_bar(&sidebar_header);

    let sidebar_body = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(6)
        .vexpand(true)
        .build();

    let nav_list = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::Single)
        .css_classes(["navigation-sidebar", "kroma-nav-list"])
        .vexpand(true)
        .margin_top(6)
        .build();

    let nav_themes_badge = gtk::Label::builder()
        .label("")
        .css_classes(["kroma-nav-badge"])
        .valign(gtk::Align::Center)
        .build();
    let nav_apps_badge = gtk::Label::builder()
        .label("")
        .css_classes(["kroma-nav-badge"])
        .valign(gtk::Align::Center)
        .build();

    for &(id, label, _sub, icon_name) in NAV_PAGES {
        let row_box = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(10)
            .css_classes(["kroma-nav-row"])
            .build();
        row_box.append(&gtk::Image::from_icon_name(icon_name));
        row_box.append(
            &gtk::Label::builder()
                .label(label)
                .xalign(0.0)
                .hexpand(true)
                .css_classes(["heading"])
                .build(),
        );
        if id == "themes" {
            row_box.append(&nav_themes_badge);
        } else if id == "app-theming" {
            row_box.append(&nav_apps_badge);
        }
        let list_row = gtk::ListBoxRow::builder()
            .name(id)
            .child(&row_box)
            .build();
        nav_list.append(&list_row);
    }
    if let Some(first_row) = nav_list.row_at_index(0) {
        nav_list.select_row(Some(&first_row));
    }

    let nav_scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vexpand(true)
        .child(&nav_list)
        .build();
    sidebar_body.append(&nav_scroll);

    // Pinned Live Active Theme Dock + Segmented Mode Switcher at bottom of Sidebar
    let sidebar_dock = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(8)
        .css_classes(["kroma-sidebar-dock"])
        .build();

    let dock_header = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(6)
        .build();
    dock_header.append(
        &gtk::Label::builder()
            .label("ACTIVE THEME")
            .xalign(0.0)
            .hexpand(true)
            .css_classes(["kroma-eyebrow"])
            .build(),
    );
    sidebar_dock.append(&dock_header);

    let dock_theme_label = gtk::Label::builder()
        .label("Default Adwaita")
        .xalign(0.0)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .css_classes(["heading"])
        .build();
    let dock_meta_label = gtk::Label::builder()
        .label("")
        .xalign(0.0)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .css_classes(["caption", "dim-label"])
        .build();
    let dock_strip_box = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .homogeneous(true)
        .spacing(3)
        .css_classes(["kroma-dock-strip"])
        .build();

    sidebar_dock.append(&dock_theme_label);
    sidebar_dock.append(&dock_meta_label);
    sidebar_dock.append(&dock_strip_box);

    // Segmented Auto / Dark / Light pills
    let seg_box = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .homogeneous(true)
        .spacing(2)
        .margin_top(4)
        .css_classes(["kroma-seg-box"])
        .build();

    let mode_auto_btn = gtk::ToggleButton::builder()
        .label("Auto")
        .css_classes(["kroma-seg-btn"])
        .build();
    let mode_dark_btn = gtk::ToggleButton::builder()
        .label("Dark")
        .group(&mode_auto_btn)
        .css_classes(["kroma-seg-btn"])
        .build();
    let mode_light_btn = gtk::ToggleButton::builder()
        .label("Light")
        .group(&mode_auto_btn)
        .css_classes(["kroma-seg-btn"])
        .build();

    match state.borrow().config.appearance_mode {
        AppearanceMode::Auto => mode_auto_btn.set_active(true),
        AppearanceMode::Dark => mode_dark_btn.set_active(true),
        AppearanceMode::Light => mode_light_btn.set_active(true),
    }

    seg_box.append(&mode_auto_btn);
    seg_box.append(&mode_dark_btn);
    seg_box.append(&mode_light_btn);
    sidebar_dock.append(&seg_box);

    sidebar_body.append(&sidebar_dock);
    sidebar_toolbar.set_content(Some(&sidebar_body));

    let sidebar_page = adw::NavigationPage::builder()
        .title("Kroma")
        .child(&sidebar_toolbar)
        .build();
    split_view.set_sidebar(Some(&sidebar_page));

    // --- RIGHT CONTENT STAGE ---
    let content_toolbar = adw::ToolbarView::new();
    let header = adw::HeaderBar::new();

    let sidebar_toggle_btn = gtk::Button::builder()
        .icon_name("sidebar-show-symbolic")
        .tooltip_text("Toggle navigation sidebar")
        .visible(false)
        .build();
    split_view
        .bind_property("collapsed", &sidebar_toggle_btn, "visible")
        .sync_create()
        .build();
    header.pack_start(&sidebar_toggle_btn);

    let content_title = adw::WindowTitle::new("Studio", "Wallpaper palette & adaptive schemes");
    header.set_title_widget(Some(&content_title));

    let menu_popover = gtk::Popover::new();
    let menu_box = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(6)
        .margin_top(10)
        .margin_bottom(10)
        .margin_start(10)
        .margin_end(10)
        .width_request(240)
        .build();

    let sync_api_btn = gtk::Button::builder()
        .label("Sync Community Themes")
        .css_classes(["flat"])
        .build();
    let check_update_menu_btn = gtk::Button::builder()
        .label(format!("Check for Updates (v{CURRENT_VERSION})"))
        .css_classes(["flat"])
        .build();
    let install_desktop_btn = gtk::Button::builder()
        .label("Install App Launcher (.desktop)")
        .css_classes(["flat"])
        .build();
    let reset_btn = gtk::Button::builder()
        .label("Reset Desktop Theme")
        .css_classes(["destructive-action", "pill"])
        .margin_top(4)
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
        .tooltip_text("More actions")
        .build();
    let update_header_btn = gtk::Button::builder()
        .icon_name("software-update-available-symbolic")
        .tooltip_text(format!("Check for Kroma updates (v{CURRENT_VERSION})"))
        .build();
    let sync_btn = gtk::Button::builder()
        .label("Match Wallpaper")
        .css_classes(["suggested-action", "pill"])
        .tooltip_text("Extract colors from active wallpaper and apply best-matching theme")
        .build();

    header.pack_end(&menu_btn);
    header.pack_end(&update_header_btn);
    header.pack_end(&sync_btn);
    content_toolbar.add_top_bar(&header);

    let page_stack = gtk::Stack::builder()
        .transition_type(gtk::StackTransitionType::Crossfade)
        .transition_duration(160)
        .vexpand(true)
        .hexpand(true)
        .build();

    // =========================================================================
    // PAGE 1: STUDIO (WALLPAPER HERO + LIVE 10-SCHEME GALLERY + BENTO STATUS)
    // =========================================================================
    let studio_scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vexpand(true)
        .build();
    let studio_clamp = adw::Clamp::builder()
        .maximum_size(1060)
        .margin_top(20)
        .margin_bottom(30)
        .margin_start(22)
        .margin_end(22)
        .build();
    let studio_box = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(20)
        .build();

    // 1A. Wallpaper Hero Showcase Card
    let hero_box = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(24)
        .css_classes(["kroma-studio-hero"])
        .build();

    let wallpaper_picture = gtk::Picture::builder()
        .width_request(330)
        .height_request(200)
        .can_shrink(true)
        .content_fit(gtk::ContentFit::Cover)
        .css_classes(["kroma-thumb-frame"])
        .build();

    let wallpaper_mood_pill = gtk::Label::builder()
        .label("Detecting…")
        .halign(gtk::Align::Start)
        .valign(gtk::Align::End)
        .margin_start(10)
        .margin_bottom(10)
        .css_classes(["kroma-glass-pill"])
        .build();

    let preview_hint_pill = gtk::Label::builder()
        .label("Preview")
        .halign(gtk::Align::End)
        .valign(gtk::Align::End)
        .margin_end(10)
        .margin_bottom(10)
        .css_classes(["kroma-glass-pill"])
        .build();

    let hero_pic_overlay = gtk::Overlay::new();
    hero_pic_overlay.set_child(Some(&wallpaper_picture));
    hero_pic_overlay.add_overlay(&wallpaper_mood_pill);
    hero_pic_overlay.add_overlay(&preview_hint_pill);

    let wallpaper_preview_btn = gtk::Button::builder()
        .has_frame(false)
        .child(&hero_pic_overlay)
        .valign(gtk::Align::Center)
        .tooltip_text("Click to inspect full wallpaper & extracted palette")
        .css_classes(["kroma-thumb-btn"])
        .build();
    wallpaper_preview_btn.set_cursor_from_name(Some("pointer"));

    let hero_info = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(8)
        .hexpand(true)
        .valign(gtk::Align::Center)
        .build();

    let env_row = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(8)
        .build();
    env_row.append(
        &gtk::Label::builder()
            .label("ACTIVE WALLPAPER")
            .css_classes(["kroma-eyebrow"])
            .build(),
    );
    env_row.append(
        &gtk::Label::builder()
            .label(de.display_label())
            .css_classes(["kroma-pill", "kroma-pill-official"])
            .build(),
    );
    hero_info.append(&env_row);

    let wallpaper_name_label = gtk::Label::builder()
        .label("Detecting wallpaper…")
        .xalign(0.0)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .css_classes(["title-1"])
        .build();

    let wallpaper_meta_label = gtk::Label::builder()
        .label("")
        .xalign(0.0)
        .ellipsize(gtk::pango::EllipsizeMode::Middle)
        .css_classes(["caption", "dim-label", "kroma-mono"])
        .build();

    let swatch_row = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(10)
        .margin_top(4)
        .build();
    let swatch_box = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(8)
        .build();
    swatch_row.append(&swatch_box);

    let top_match_label = gtk::Label::builder()
        .label("")
        .xalign(0.0)
        .margin_top(2)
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
        .label("Wallhaven")
        .css_classes(["pill"])
        .build();

    hero_actions.append(&apply_best_btn);
    hero_actions.append(&pick_wp_btn);
    hero_actions.append(&jump_wh_btn);

    hero_info.append(&wallpaper_name_label);
    hero_info.append(&wallpaper_meta_label);
    hero_info.append(&swatch_row);
    hero_info.append(&top_match_label);
    hero_info.append(&hero_actions);

    hero_box.append(&wallpaper_preview_btn);
    hero_box.append(&hero_info);
    studio_box.append(&hero_box);

    // 1B. Live Adaptive Schemes Gallery (all 10 Material 3 + Noctalia schemes visually clickable!)
    let scheme_section = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(14)
        .css_classes(["kroma-card-surface"])
        .build();

    let scheme_header = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(12)
        .build();
    let scheme_title_col = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(3)
        .hexpand(true)
        .build();
    scheme_title_col.append(
        &gtk::Label::builder()
            .label("ADAPTIVE COLOR SCHEMES · MATERIAL 3 & NOCTALIA")
            .xalign(0.0)
            .css_classes(["kroma-eyebrow"])
            .build(),
    );
    let scheme_desc_label = gtk::Label::builder()
        .label(state.borrow().config.scheme_type.description())
        .xalign(0.0)
        .wrap(true)
        .css_classes(["caption", "dim-label"])
        .build();
    scheme_title_col.append(&scheme_desc_label);

    let apply_adaptive_btn = gtk::Button::builder()
        .label("Apply Adaptive Scheme")
        .valign(gtk::Align::Center)
        .css_classes(["suggested-action", "pill"])
        .build();
    scheme_header.append(&scheme_title_col);
    scheme_header.append(&apply_adaptive_btn);
    scheme_section.append(&scheme_header);

    let scheme_flow_box = gtk::FlowBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .homogeneous(true)
        .row_spacing(10)
        .column_spacing(10)
        .min_children_per_line(2)
        .max_children_per_line(5)
        .valign(gtk::Align::Start)
        .build();
    scheme_section.append(&scheme_flow_box);
    studio_box.append(&scheme_section);

    // 1C. Bottom Bento Status Row (2 balanced side-by-side summary cards)
    let bento_row = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(16)
        .homogeneous(true)
        .build();

    // Left Bento: Active Palette Live Breakdown
    let active_card = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(10)
        .css_classes(["kroma-card-surface"])
        .build();
    let active_top = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(8)
        .build();
    active_top.append(
        &gtk::Label::builder()
            .label("ACTIVE PALETTE")
            .xalign(0.0)
            .hexpand(true)
            .css_classes(["kroma-eyebrow"])
            .build(),
    );
    let jump_themes_btn = gtk::Button::builder()
        .label("Browse Themes")
        .css_classes(["pill"])
        .build();
    active_top.append(&jump_themes_btn);

    let active_summary_title = gtk::Label::builder()
        .label("Default Adwaita")
        .xalign(0.0)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .css_classes(["title-3"])
        .build();
    let active_summary_subtitle = gtk::Label::builder()
        .label("")
        .xalign(0.0)
        .wrap(true)
        .css_classes(["caption", "dim-label"])
        .build();
    let active_swatches_box = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(8)
        .margin_top(2)
        .build();

    active_card.append(&active_top);
    active_card.append(&active_summary_title);
    active_card.append(&active_summary_subtitle);
    active_card.append(&active_swatches_box);

    // Right Bento: App Theming & Shell Status
    let apps_card = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(10)
        .css_classes(["kroma-card-surface"])
        .build();
    let apps_top = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(8)
        .build();
    apps_top.append(
        &gtk::Label::builder()
            .label("APP & SHELL SYNC")
            .xalign(0.0)
            .hexpand(true)
            .css_classes(["kroma-eyebrow"])
            .build(),
    );
    let jump_apps_btn = gtk::Button::builder()
        .label("Manage Apps")
        .css_classes(["pill"])
        .build();
    apps_top.append(&jump_apps_btn);

    let apps_status_title = gtk::Label::builder()
        .label("kroma.* Templates")
        .xalign(0.0)
        .css_classes(["title-3"])
        .build();
    let apps_status_subtitle = gtk::Label::builder()
        .label("")
        .xalign(0.0)
        .wrap(true)
        .css_classes(["caption", "dim-label"])
        .build();
    let jump_settings_btn = gtk::Button::builder()
        .label("Automation & Shell Settings")
        .halign(gtk::Align::Start)
        .margin_top(2)
        .css_classes(["flat"])
        .build();

    apps_card.append(&apps_top);
    apps_card.append(&apps_status_title);
    apps_card.append(&apps_status_subtitle);
    apps_card.append(&jump_settings_btn);

    bento_row.append(&active_card);
    bento_row.append(&apps_card);
    studio_box.append(&bento_row);

    studio_clamp.set_child(Some(&studio_box));
    studio_scroll.set_child(Some(&studio_clamp));
    page_stack.add_named(&studio_scroll, Some("studio"));

    // =========================================================================
    // PAGE 2: WALLHAVEN DISCOVERY GALLERY
    // =========================================================================
    let wh_scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vexpand(true)
        .build();
    let wh_clamp = adw::Clamp::builder()
        .maximum_size(1200)
        .margin_top(18)
        .margin_bottom(28)
        .margin_start(20)
        .margin_end(20)
        .build();
    let wh_box = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(16)
        .build();

    let wh_toolbar_card = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(10)
        .css_classes(["kroma-toolbar-card"])
        .build();

    let wh_search_row = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(10)
        .build();
    let wh_search_entry = gtk::SearchEntry::builder()
        .placeholder_text("Search Wallhaven (cyberpunk, forest, minimal, nord, space, anime)…")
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

    wh_toolbar_card.append(&wh_search_row);
    wh_toolbar_card.append(&wh_filter_row);
    wh_box.append(&wh_toolbar_card);

    let wh_status_row = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(10)
        .build();
    let wh_spinner = gtk::Spinner::new();
    let wh_status_label = gtk::Label::builder()
        .label("Open this page or click Search to browse Wallhaven.cc")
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
        .row_spacing(16)
        .column_spacing(16)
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
    page_stack.add_named(&wh_scroll, Some("wallhaven"));

    // =========================================================================
    // PAGE 3: THEMES (MINI-WINDOW NOCTALIA PALETTE CARDS)
    // =========================================================================
    let themes_scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vexpand(true)
        .build();
    let themes_clamp = adw::Clamp::builder()
        .maximum_size(1200)
        .margin_top(18)
        .margin_bottom(28)
        .margin_start(20)
        .margin_end(20)
        .build();
    let themes_box = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(16)
        .build();

    let themes_toolbar = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(10)
        .css_classes(["kroma-toolbar-card"])
        .build();

    let themes_top = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(10)
        .build();
    let theme_search_entry = gtk::SearchEntry::builder()
        .placeholder_text("Search 135+ Noctalia themes (Catppuccin, Nord, Tokyo-Night, Gruvbox…)")
        .hexpand(true)
        .build();
    let sort_strings = gtk::StringList::new(&["Sort: Best Match", "Sort: A–Z"]);
    let sort_dropdown = gtk::DropDown::builder().model(&sort_strings).build();
    let themes_sync_api_btn = gtk::Button::builder()
        .label("Sync API")
        .icon_name("emblem-synchronizing-symbolic")
        .css_classes(["pill"])
        .build();
    themes_top.append(&theme_search_entry);
    themes_top.append(&sort_dropdown);
    themes_top.append(&themes_sync_api_btn);

    let theme_filters = gtk::Box::builder()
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

    let theme_count_label = gtk::Label::builder()
        .xalign(1.0)
        .hexpand(true)
        .valign(gtk::Align::Center)
        .css_classes(["caption", "dim-label"])
        .build();

    theme_filters.append(&btn_all);
    theme_filters.append(&btn_official);
    theme_filters.append(&btn_community);
    theme_filters.append(&btn_custom);
    theme_filters.append(&theme_count_label);

    themes_toolbar.append(&themes_top);
    themes_toolbar.append(&theme_filters);
    themes_box.append(&themes_toolbar);

    let flow_box = gtk::FlowBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .homogeneous(true)
        .row_spacing(14)
        .column_spacing(14)
        .min_children_per_line(2)
        .max_children_per_line(4)
        .valign(gtk::Align::Start)
        .build();
    themes_box.append(&flow_box);

    themes_clamp.set_child(Some(&themes_box));
    themes_scroll.set_child(Some(&themes_clamp));
    page_stack.add_named(&themes_scroll, Some("themes"));

    // =========================================================================
    // PAGE 4: APP THEMING (CATEGORIZED kroma.* TEMPLATES)
    // =========================================================================
    let apps_scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vexpand(true)
        .build();
    let apps_clamp = adw::Clamp::builder()
        .maximum_size(1100)
        .margin_top(18)
        .margin_bottom(28)
        .margin_start(20)
        .margin_end(20)
        .build();
    let apps_box = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(16)
        .build();

    let tpl_banner = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .css_classes(["kroma-card-surface"])
        .build();

    let tpl_banner_top = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(16)
        .build();

    let tpl_banner_text = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(4)
        .hexpand(true)
        .build();
    tpl_banner_text.append(
        &gtk::Label::builder()
            .label("APPLICATION & COMPOSITOR TEMPLATES")
            .xalign(0.0)
            .css_classes(["kroma-eyebrow"])
            .build(),
    );
    let tpl_summary_label = gtk::Label::builder()
        .xalign(0.0)
        .css_classes(["heading"])
        .build();
    tpl_banner_text.append(&tpl_summary_label);

    let hooks_box = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(8)
        .valign(gtk::Align::Center)
        .build();
    hooks_box.append(
        &gtk::Label::builder()
            .label("Post-Hooks")
            .css_classes(["caption-heading"])
            .build(),
    );
    let run_hooks_switch = gtk::Switch::builder()
        .active(state.borrow().config.run_template_hooks)
        .valign(gtk::Align::Center)
        .build();
    hooks_box.append(&run_hooks_switch);

    tpl_banner_top.append(&tpl_banner_text);
    tpl_banner_top.append(&hooks_box);

    let tpl_banner_actions = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(10)
        .build();

    let apply_templates_now_btn = gtk::Button::builder()
        .label("Apply Enabled Now")
        .valign(gtk::Align::Center)
        .css_classes(["suggested-action", "pill"])
        .build();
    let disable_all_tpl_btn = gtk::Button::builder()
        .label("Disable All")
        .valign(gtk::Align::Center)
        .tooltip_text("Disable all enabled app templates and remember them for quick restore")
        .css_classes(["destructive-action", "pill"])
        .build();
    let restore_recent_tpl_btn = gtk::Button::builder()
        .label("Enable Recently Enabled")
        .valign(gtk::Align::Center)
        .tooltip_text("Re-enable and apply the templates that were active before Disable All")
        .css_classes(["pill"])
        .build();

    tpl_banner_actions.append(&apply_templates_now_btn);
    tpl_banner_actions.append(&disable_all_tpl_btn);
    tpl_banner_actions.append(&restore_recent_tpl_btn);

    tpl_banner.append(&tpl_banner_top);
    tpl_banner.append(&tpl_banner_actions);
    apps_box.append(&tpl_banner);

    let tpl_toolbar = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(10)
        .css_classes(["kroma-toolbar-card"])
        .build();

    let tpl_search_row = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(10)
        .build();
    let tpl_search_entry = gtk::SearchEntry::builder()
        .placeholder_text(
            "Search templates (GNOME Shell, GTK, Ptyxis, Alacritty, Starship, Fastfetch, Papirus…)",
        )
        .hexpand(true)
        .build();
    let cat_model = gtk::StringList::new(&["All Categories"]);
    let cat_dropdown = gtk::DropDown::builder().model(&cat_model).build();
    tpl_search_row.append(&tpl_search_entry);
    tpl_search_row.append(&cat_dropdown);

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
    let tpl_count_label = gtk::Label::builder()
        .xalign(1.0)
        .hexpand(true)
        .valign(gtk::Align::Center)
        .css_classes(["caption", "dim-label"])
        .build();

    tpl_filter_row.append(&tpl_btn_all);
    tpl_filter_row.append(&tpl_btn_official);
    tpl_filter_row.append(&tpl_btn_community);
    tpl_filter_row.append(&tpl_btn_enabled);
    tpl_filter_row.append(&installed_only_btn);
    tpl_filter_row.append(&tpl_count_label);

    tpl_toolbar.append(&tpl_search_row);
    tpl_toolbar.append(&tpl_filter_row);
    apps_box.append(&tpl_toolbar);

    let tpl_list_box = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .css_classes(["boxed-list"])
        .build();
    apps_box.append(&tpl_list_box);

    apps_clamp.set_child(Some(&apps_box));
    apps_scroll.set_child(Some(&apps_clamp));
    page_stack.add_named(&apps_scroll, Some("app-theming"));

    // =========================================================================
    // PAGE 5: SETTINGS (DEDICATED LIBADWAITA PREFERENCES PAGE)
    // =========================================================================
    let settings_scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vexpand(true)
        .build();
    let settings_clamp = adw::Clamp::builder()
        .maximum_size(820)
        .margin_top(22)
        .margin_bottom(32)
        .margin_start(22)
        .margin_end(22)
        .build();
    let settings_box = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(22)
        .build();

    // Group 1: Automation
    let auto_group = adw::PreferencesGroup::builder()
        .title("Wallpaper Automation")
        .description(format!(
            "Detected environment: {} — event-driven monitoring uses 0% idle CPU",
            de.display_label()
        ))
        .build();

    let auto_watch_row = adw::SwitchRow::builder()
        .title("Auto-Switch on Wallpaper Change")
        .subtitle("Automatically match and apply the closest theme while Kroma is open")
        .active(state.borrow().config.auto_watch)
        .build();
    let brightness_row = adw::SwitchRow::builder()
        .title("Auto Dark / Light from Wallpaper Luminance")
        .subtitle("When mode is Auto, pick Dark or Light based on the wallpaper's brightness")
        .active(state.borrow().config.detect_mode_from_wallpaper)
        .build();
    let daemon_row = adw::SwitchRow::builder()
        .title("Background Watcher Daemon (systemd)")
        .subtitle("Keep kroma-watcher.service running automatically in the background")
        .active(is_watcher_service_enabled())
        .build();

    auto_group.add(&auto_watch_row);
    auto_group.add(&brightness_row);
    auto_group.add(&daemon_row);
    settings_box.append(&auto_group);

    // Group 2: Desktop & Integrations
    let desktop_group = adw::PreferencesGroup::builder()
        .title("Desktop Integration & APIs")
        .description("Customize native desktop hooks and optional Wallhaven credentials")
        .build();

    let gnome_accent_row = adw::SwitchRow::builder()
        .title("Sync Native GNOME Accent Color")
        .subtitle("Map the active primary color to GNOME's system accent-color")
        .active(state.borrow().config.apply_gnome_accent)
        .build();
    let shell_subtitle = if is_user_theme_extension_installed() {
        "Apply Kroma to top bar, Quick Settings, calendar, dash & overview (User Themes detected)"
    } else {
        "Write ~/.local/share/themes/Kroma/gnome-shell/gnome-shell.css (enable GNOME 'User Themes' extension to activate)"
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

    if de.is_gnome_family() {
        desktop_group.add(&gnome_accent_row);
        desktop_group.add(&gnome_shell_row);
    }
    desktop_group.add(&wh_apikey_row);
    settings_box.append(&desktop_group);

    // Group 3: Updates & Maintenance
    let maint_group = adw::PreferencesGroup::builder()
        .title("Updates & Maintenance")
        .description(format!(
            "Kroma v{CURRENT_VERSION} ({})",
            if updater::is_running_appimage() {
                "AppImage"
            } else {
                "Native Linux Binary"
            }
        ))
        .build();

    let settings_update_btn = gtk::Button::builder()
        .label("Check")
        .valign(gtk::Align::Center)
        .css_classes(["pill"])
        .build();
    let settings_update_row = adw::ActionRow::builder()
        .title("Software Updates")
        .subtitle("Check GitHub Releases and update Kroma directly in place")
        .build();
    settings_update_row.add_prefix(&gtk::Image::from_icon_name("software-update-available-symbolic"));
    settings_update_row.add_suffix(&settings_update_btn);

    let settings_launcher_btn = gtk::Button::builder()
        .label("Install")
        .valign(gtk::Align::Center)
        .css_classes(["pill"])
        .build();
    let settings_launcher_row = adw::ActionRow::builder()
        .title("Application Launcher (.desktop)")
        .subtitle("Create or refresh ~/.local/share/applications/dev.kroma.ThemeSwitcher.desktop & icons")
        .build();
    settings_launcher_row.add_prefix(&gtk::Image::from_icon_name("application-x-executable-symbolic"));
    settings_launcher_row.add_suffix(&settings_launcher_btn);

    let settings_reset_btn = gtk::Button::builder()
        .label("Reset")
        .valign(gtk::Align::Center)
        .css_classes(["destructive-action", "pill"])
        .build();
    let settings_reset_row = adw::ActionRow::builder()
        .title("Reset Desktop Theme")
        .subtitle("Remove Kroma GTK/Shell CSS overrides and restore system defaults")
        .build();
    settings_reset_row.add_prefix(&gtk::Image::from_icon_name("edit-undo-symbolic"));
    settings_reset_row.add_suffix(&settings_reset_btn);

    maint_group.add(&settings_update_row);
    maint_group.add(&settings_launcher_row);
    maint_group.add(&settings_reset_row);
    settings_box.append(&maint_group);

    settings_clamp.set_child(Some(&settings_box));
    settings_scroll.set_child(Some(&settings_clamp));
    page_stack.add_named(&settings_scroll, Some("settings"));

    content_toolbar.set_content(Some(&page_stack));
    let content_page = adw::NavigationPage::builder()
        .title("Studio")
        .child(&content_toolbar)
        .build();
    split_view.set_content(Some(&content_page));

    toast_overlay.set_child(Some(&split_view));
    window.set_content(Some(&toast_overlay));

    let ui = Rc::new(UiRefs {
        window: window.clone(),
        toast_overlay,
        split_view,
        page_stack,
        content_title,
        nav_list,
        nav_themes_badge,
        nav_apps_badge,
        dock_theme_label,
        dock_meta_label,
        dock_strip_box,
        wallpaper_picture,
        wallpaper_mood_pill,
        wallpaper_name_label,
        wallpaper_meta_label,
        swatch_box,
        top_match_label,
        apply_best_btn,
        apply_adaptive_btn,
        scheme_desc_label,
        scheme_flow_box,
        active_summary_title,
        active_summary_subtitle,
        active_swatches_box,
        apps_status_title,
        apps_status_subtitle,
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
        tpl_list_box,
        tpl_summary_label,
        tpl_count_label,
        tpl_btn_all,
        tpl_btn_official,
        tpl_btn_community,
        tpl_btn_enabled,
        disable_all_tpl_btn,
        restore_recent_tpl_btn,
        cat_dropdown,
        cat_keys: Rc::new(RefCell::new(vec!["all".to_string()])),
    });

    // Register event-driven dispatcher on GTK main thread (zero polling!)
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
        let style_mgr = adw::StyleManager::default();
        style_mgr.set_color_scheme(match variant {
            ThemeVariant::Dark => adw::ColorScheme::ForceDark,
            ThemeVariant::Light => adw::ColorScheme::ForceLight,
        });
        if let Some(active) = st.config.active_theme.as_deref() {
            if let Some(p) = resolve_active_palette(&st, active) {
                update_live_preview_css(&st.live_theme_provider, &p, variant);
            }
        }
    }

    // Populate initial Studio view & sidebar badges (Themes & App Theming remain lazy!)
    refresh_studio_and_badges(&state, &ui);

    // =========================================================================
    // SIDEBAR NAVIGATION & COLLAPSE TOGGLE
    // =========================================================================
    {
        let ui_c = Rc::clone(&ui);
        sidebar_toggle_btn.connect_clicked(move |_| {
            let show_content = !ui_c.split_view.shows_content();
            ui_c.split_view.set_show_content(show_content);
        });
    }
    {
        let state_c = Rc::clone(&state);
        let ui_c = Rc::clone(&ui);
        ui.nav_list.connect_row_selected(move |_, row_opt| {
            let Some(row) = row_opt else {
                return;
            };
            let page_id = row.widget_name().to_string();
            navigate_to_page(&state_c, &ui_c, &page_id);
        });
    }

    // Quick-jump buttons on Studio
    {
        let state_c = Rc::clone(&state);
        let ui_c = Rc::clone(&ui);
        wallpaper_preview_btn.connect_clicked(move |_| {
            open_local_wallpaper_preview(&state_c, &ui_c);
        });
    }
    for (btn, target) in [
        (&jump_themes_btn, "themes"),
        (&jump_apps_btn, "app-theming"),
        (&jump_wh_btn, "wallhaven"),
        (&jump_settings_btn, "settings"),
    ] {
        let state_c = Rc::clone(&state);
        let ui_c = Rc::clone(&ui);
        let target_str = target.to_string();
        btn.connect_clicked(move |_| {
            select_nav_page(&state_c, &ui_c, &target_str);
        });
    }

    // =========================================================================
    // MODE SEGMENTED SWITCHER (AUTO / DARK / LIGHT)
    // =========================================================================
    for (btn, mode) in [
        (&mode_auto_btn, AppearanceMode::Auto),
        (&mode_dark_btn, AppearanceMode::Dark),
        (&mode_light_btn, AppearanceMode::Light),
    ] {
        let state_c = Rc::clone(&state);
        let ui_c = Rc::clone(&ui);
        btn.connect_toggled(move |b| {
            if !b.is_active() {
                return;
            }
            let active_pal = {
                let mut st = state_c.borrow_mut();
                if st.config.appearance_mode == mode {
                    return;
                }
                st.config.appearance_mode = mode;
                st.themes_dirty = true;
                let _ = st.config.save();
                st.config
                    .active_theme
                    .as_deref()
                    .and_then(|n| resolve_active_palette(&st, n))
            };
            if let Some(pal) = active_pal {
                apply_async(&state_c, &ui_c, &pal, None);
            } else {
                refresh_visible(&state_c, &ui_c);
            }
        });
    }

    // =========================================================================
    // HEADER & STUDIO PRIMARY ACTIONS
    // =========================================================================
    {
        let state_c = Rc::clone(&state);
        let ui_c = Rc::clone(&ui);
        sync_btn.connect_clicked(move |_| {
            reload_wallpaper_and_apply_best(&state_c, &ui_c);
        });
    }
    {
        let state_c = Rc::clone(&state);
        let ui_c = Rc::clone(&ui);
        ui.apply_best_btn.connect_clicked(move |_| {
            apply_best_match(&state_c, &ui_c);
        });
    }
    {
        let state_c = Rc::clone(&state);
        let ui_c = Rc::clone(&ui);
        ui.apply_adaptive_btn.connect_clicked(move |_| {
            let dyn_pal = {
                let mut st = state_c.borrow_mut();
                let p = st
                    .wallpaper
                    .as_ref()
                    .map(|w| generate_wallpaper_palette(w, st.config.scheme_type));
                st.dynamic_palette = p.clone();
                p
            };
            if let Some(pal) = dyn_pal {
                apply_async(&state_c, &ui_c, &pal, None);
            }
        });
    }
    {
        let state_c = Rc::clone(&state);
        let ui_c = Rc::clone(&ui);
        pick_wp_btn.connect_clicked(move |_| {
            let filter = gtk::FileFilter::new();
            filter.set_name(Some("Images (PNG, JPG, WebP, JXL)"));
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

    // Sync community palettes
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

    // Check for Updates (header button + menu + Settings row)
    for btn in [&update_header_btn, &check_update_menu_btn, &settings_update_btn] {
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

    // Install .desktop launcher (menu + Settings row)
    for btn in [&install_desktop_btn, &settings_launcher_btn] {
        let ui_c = Rc::clone(&ui);
        let pop = menu_popover.clone();
        btn.connect_clicked(move |_| {
            pop.popdown();
            match install_desktop_integration() {
                Ok(path) => show_toast(&ui_c, &format!("Installed launcher at {}", path.display())),
                Err(e) => show_toast(&ui_c, &format!("Failed to install launcher: {e}")),
            }
        });
    }

    // Reset desktop theme (menu + Settings row)
    for btn in [&reset_btn, &settings_reset_btn] {
        let state_c = Rc::clone(&state);
        let ui_c = Rc::clone(&ui);
        let pop = menu_popover.clone();
        btn.connect_clicked(move |_| {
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
                    show_toast(&ui_c, "Restored default desktop theme");
                }
                Err(e) => show_toast(&ui_c, &format!("Reset failed: {e}")),
            }
        });
    }

    // =========================================================================
    // SETTINGS HANDLERS
    // =========================================================================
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
            refresh_studio_and_badges(&state_c, &ui_c);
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

    // =========================================================================
    // WALLHAVEN HANDLERS
    // =========================================================================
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
        let sort_dd_c = wh_sort_dd.clone();
        wh_random_btn.connect_clicked(move |_| {
            {
                let mut st = state_c.borrow_mut();
                st.wh_query.q = ui_c.wh_search_entry.text().to_string();
                st.wh_query.sorting = "random".to_string();
                st.wh_query.page = 1;
            }
            sort_dd_c.set_selected(4);
            trigger_wallhaven_fetch(&state_c, &ui_c);
        });
    }
    {
        let state_c = Rc::clone(&state);
        let ui_c = Rc::clone(&ui);
        wh_sort_dd.connect_selected_notify(move |dd| {
            let s = match dd.selected() {
                0 => "toplist",
                1 => "favorites",
                2 => "views",
                3 => "date_added",
                4 => "random",
                _ => "relevance",
            };
            {
                let mut st = state_c.borrow_mut();
                st.wh_query.sorting = s.to_string();
                st.wh_query.page = 1;
            }
            if state_c.borrow().wh_loaded_once {
                trigger_wallhaven_fetch(&state_c, &ui_c);
            }
        });
    }
    {
        let state_c = Rc::clone(&state);
        let ui_c = Rc::clone(&ui);
        wh_cat_dd.connect_selected_notify(move |dd| {
            let cat = match dd.selected() {
                0 => "110",
                1 => "100",
                2 => "010",
                3 => "111",
                _ => "001",
            };
            {
                let mut st = state_c.borrow_mut();
                st.wh_query.categories = cat.to_string();
                st.wh_query.page = 1;
            }
            if state_c.borrow().wh_loaded_once {
                trigger_wallhaven_fetch(&state_c, &ui_c);
            }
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
            if state_c.borrow().wh_loaded_once {
                trigger_wallhaven_fetch(&state_c, &ui_c);
            }
        });
    }
    {
        let state_c = Rc::clone(&state);
        let ui_c = Rc::clone(&ui);
        wh_range_dd.connect_selected_notify(move |dd| {
            let rng = match dd.selected() {
                0 => "1M",
                1 => "1w",
                2 => "3M",
                3 => "1y",
                _ => "3d",
            };
            {
                let mut st = state_c.borrow_mut();
                st.wh_query.top_range = rng.to_string();
                st.wh_query.page = 1;
            }
            if state_c.borrow().wh_loaded_once {
                trigger_wallhaven_fetch(&state_c, &ui_c);
            }
        });
    }
    {
        let state_c = Rc::clone(&state);
        let ui_c = Rc::clone(&ui);
        wh_color_toggle.connect_toggled(move |tb| {
            {
                let mut st = state_c.borrow_mut();
                st.wh_filter_by_theme_color = tb.is_active();
                st.wh_query.page = 1;
            }
            if state_c.borrow().wh_loaded_once {
                trigger_wallhaven_fetch(&state_c, &ui_c);
            }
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

    // =========================================================================
    // THEMES HANDLERS
    // =========================================================================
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
                    let _ = st.config.save();
                }
                rebuild_theme_grid(&state_c, &ui_c);
                refresh_hero(&state_c, &ui_c);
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
            state_c.borrow_mut().sort_order = match dd.selected() {
                0 => SortOrder::BestMatch,
                _ => SortOrder::Alphabetical,
            };
            rebuild_theme_grid(&state_c, &ui_c);
        });
    }

    // =========================================================================
    // APP THEMING HANDLERS
    // =========================================================================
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
                show_toast(&ui_c, "Select or match a theme first");
            }
        });
    }
    {
        let state_c = Rc::clone(&state);
        let ui_c = Rc::clone(&ui);
        ui.disable_all_tpl_btn.connect_clicked(move |_| {
            let disabled_ids = {
                let mut st = state_c.borrow_mut();
                let ids = st.config.disable_all_templates();
                let _ = st.config.save();
                ids
            };
            if disabled_ids.is_empty() {
                show_toast(&ui_c, "No application templates are currently enabled");
                return;
            }
            let count = disabled_ids.len();
            let had_gtk_or_shell = disabled_ids
                .iter()
                .any(|id| matches!(id.as_str(), "gtk4" | "gtk3" | "gnome-shell"));

            std::thread::spawn(move || {
                if had_gtk_or_shell {
                    let _ = reset_gnome_theme();
                }
                let reg = TemplateRegistry::global();
                for id in &disabled_ids {
                    if !matches!(id.as_str(), "gtk4" | "gtk3" | "gnome-shell") {
                        if let Some(tpl) = reg.find(id) {
                            let _ = undo_template(tpl);
                        }
                    }
                }
            });

            refresh_template_counts(&state_c, &ui_c);
            refresh_active_summary(&state_c, &ui_c);
            rebuild_template_list(&state_c, &ui_c);
            show_toast(
                &ui_c,
                &format!("Disabled all {count} templates — click Enable Recently Enabled to restore"),
            );
        });
    }
    {
        let state_c = Rc::clone(&state);
        let ui_c = Rc::clone(&ui);
        ui.restore_recent_tpl_btn.connect_clicked(move |_| {
            let (restored_count, active_pal) = {
                let mut st = state_c.borrow_mut();
                let n = st.config.restore_recently_enabled_templates();
                let _ = st.config.save();
                let name = st.config.active_theme.as_deref().unwrap_or("Noctalia");
                let pal = resolve_active_palette(&st, name);
                (n, pal)
            };
            if restored_count == 0 {
                show_toast(&ui_c, "No recently enabled templates to restore");
                return;
            }
            refresh_template_counts(&state_c, &ui_c);
            refresh_active_summary(&state_c, &ui_c);
            rebuild_template_list(&state_c, &ui_c);
            if let Some(pal) = active_pal {
                apply_async(&state_c, &ui_c, &pal, None);
                show_toast(
                    &ui_c,
                    &format!("Restored & applying {restored_count} recently enabled templates…"),
                );
            } else {
                show_toast(
                    &ui_c,
                    &format!("Restored {restored_count} recently enabled templates"),
                );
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
            if !state_c.borrow().templates_initialized {
                return;
            }
            let idx = dd.selected() as usize;
            let key = ui_c
                .cat_keys
                .borrow()
                .get(idx)
                .cloned()
                .unwrap_or_else(|| "all".to_string());
            state_c.borrow_mut().tpl_category_filter = key;
            rebuild_template_list(&state_c, &ui_c);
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

    // Event-driven wallpaper watcher (0% idle CPU)
    let watcher = BackgroundWatcher::spawn(move |new_wp| {
        post_ui_event(UiEvent::WallpaperChanged(new_wp));
    });
    state.borrow_mut()._watcher = Some(watcher);

    window.connect_close_request(|_| {
        UI_DISPATCH.with(|slot| *slot.borrow_mut() = None);
        glib::Propagation::Proceed
    });

    window.present();
}

// ============================================================================
// NAVIGATION HELPERS
// ============================================================================

fn select_nav_page(state: &Rc<RefCell<AppState>>, ui: &Rc<UiRefs>, page_id: &str) {
    for (idx, &(id, _, _, _)) in NAV_PAGES.iter().enumerate() {
        if id == page_id {
            if let Some(row) = ui.nav_list.row_at_index(idx as i32) {
                ui.nav_list.select_row(Some(&row));
            }
            navigate_to_page(state, ui, page_id);
            return;
        }
    }
}

fn navigate_to_page(state: &Rc<RefCell<AppState>>, ui: &Rc<UiRefs>, page_id: &str) {
    ui.page_stack.set_visible_child_name(page_id);
    if let Some(&(_, title, subtitle, _)) = NAV_PAGES.iter().find(|&&(id, _, _, _)| id == page_id) {
        ui.content_title.set_title(title);
        ui.content_title.set_subtitle(subtitle);
    }
    if ui.split_view.is_collapsed() {
        ui.split_view.set_show_content(true);
    }

    match page_id {
        "wallhaven" => {
            let should_load = {
                let st = state.borrow();
                !st.wh_loaded_once && !st.wh_fetching
            };
            if should_load {
                trigger_wallhaven_fetch(state, ui);
            }
        }
        "themes" => {
            if state.borrow().themes_dirty {
                rebuild_theme_grid(state, ui);
            }
        }
        "app-theming" => {
            ensure_templates_tab_initialized(state, ui);
            if state.borrow().templates_dirty {
                rebuild_template_list(state, ui);
            }
        }
        _ => {}
    }
}

// ============================================================================
// EVENT BUS HANDLER
// ============================================================================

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
                    format!(" · +{} apps", summary.templates_applied.len())
                };
                let msg = match score {
                    Some(sc) => format!(
                        "Applied '{}' ({mode_str}, {sc:.0}% match{extra_tpl})",
                        summary.theme_name
                    ),
                    None => format!("Applied '{}' ({mode_str}{extra_tpl})", summary.theme_name),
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
            Ok(()) => show_toast(ui, &format!("Applied '{name}' ({theme_name})")),
            Err(e) => show_toast(ui, &format!("Enabled '{name}', warning: {e}")),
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
                            "Synced Noctalia catalog ({} total, {} updated)",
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
                    show_toast(ui, &format!("Updated Kroma to {}!", done.installed_version));
                }
                Err(e) => {
                    if let Some(dlg) = st.update_dialog.as_ref() {
                        dlg.spinner.stop();
                        dlg.spinner.set_visible(false);
                        dlg.action_btn.set_sensitive(true);
                        dlg.status_label.set_label(&format!("Update failed: {e}"));
                    }
                    show_toast(ui, &format!("Update failed: {e}"));
                }
            }
        }
    }
}

// ============================================================================
// STUDIO REFRESH (HERO + LIVE 10-SCHEME GALLERY + BENTO + SIDEBAR DOCK)
// ============================================================================

fn refresh_visible(state: &Rc<RefCell<AppState>>, ui: &Rc<UiRefs>) {
    refresh_studio_and_badges(state, ui);
    match ui.page_stack.visible_child_name().as_deref() {
        Some("themes") => rebuild_theme_grid(state, ui),
        Some("app-theming") => {
            ensure_templates_tab_initialized(state, ui);
            rebuild_template_list(state, ui);
        }
        _ => {}
    }
}

fn refresh_studio_and_badges(state: &Rc<RefCell<AppState>>, ui: &Rc<UiRefs>) {
    refresh_theme_filter_counts(state, ui);
    refresh_hero(state, ui);
    rebuild_scheme_gallery(state, ui);
    refresh_active_summary(state, ui);
    if state.borrow().templates_initialized {
        refresh_template_counts(state, ui);
    }
}

fn refresh_theme_filter_counts(state: &Rc<RefCell<AppState>>, ui: &Rc<UiRefs>) {
    let st = state.borrow();
    let (official, community, custom) = st.registry.counts();
    let total = official + community + custom;
    ui.nav_themes_badge.set_label(&total.to_string());
    ui.nav_apps_badge
        .set_label(&st.config.enabled_templates.len().to_string());
    ui.btn_all.set_label(&format!("All ({total})"));
    ui.btn_official.set_label(&format!("Official ({official})"));
    ui.btn_community
        .set_label(&format!("Community ({community})"));
    ui.btn_custom.set_label(&format!("Custom ({custom})"));
}

fn refresh_hero(state: &Rc<RefCell<AppState>>, ui: &Rc<UiRefs>) {
    let st = state.borrow();

    while let Some(child) = ui.swatch_box.first_child() {
        ui.swatch_box.remove(&child);
    }

    let Some(wp) = st.wallpaper.as_ref() else {
        ui.wallpaper_name_label
            .set_label("No active wallpaper detected");
        ui.wallpaper_mood_pill.set_label("No Image");
        ui.wallpaper_meta_label
            .set_label("Pick a local wallpaper or browse Wallhaven");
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
    ui.wallpaper_mood_pill
        .set_label(if wp.is_dark { "Dark Mood" } else { "Light Mood" });
    ui.wallpaper_meta_label.set_label(&format!(
        "Primary {} · Secondary {} · {}",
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
    let ranked = rank_palettes(st.registry.all(), wp, variant, st.config.source_filter);
    if let Some(best) = ranked.first() {
        ui.top_match_label.set_label(&format!(
            "Closest Match: {}  ({:.0}% · {})",
            best.palette.name,
            best.score,
            best.palette.source.label()
        ));
    } else {
        ui.top_match_label
            .set_label("No themes match the current source filter");
    }

    // Active palette & sidebar dock swatch CSS
    let active_pal = st
        .config
        .active_theme
        .as_deref()
        .and_then(|n| resolve_active_palette(&st, n))
        .or_else(|| st.dynamic_palette.clone());
    if let Some(pal) = active_pal {
        let r = pal.roles(variant);
        for (i, hex) in [
            &r.surface,
            &r.surface_variant,
            &r.primary,
            &r.secondary,
            &r.tertiary,
        ]
        .iter()
        .enumerate()
        {
            hero_css.push_str(&format!(".kroma-act-sw-{i} {{ background-color: {hex}; }}\n"));
        }
    }

    st.hero_swatch_provider.load_from_string(&hero_css);
}

/// Builds the interactive 10-card live Material 3 + Noctalia Dynamic Schemes Gallery on Studio.
fn rebuild_scheme_gallery(state: &Rc<RefCell<AppState>>, ui: &Rc<UiRefs>) {
    while let Some(child) = ui.scheme_flow_box.first_child() {
        ui.scheme_flow_box.remove(&child);
    }

    let (wp_opt, selected_scheme, variant) = {
        let st = state.borrow();
        let variant = resolve_variant(&st.config, st.wallpaper.as_ref().map(|w| w.is_dark));
        (st.wallpaper.clone(), st.config.scheme_type, variant)
    };

    ui.scheme_desc_label
        .set_label(&format!("{}: {}", selected_scheme.label(), selected_scheme.description()));

    let Some(wp) = wp_opt else {
        ui.scheme_flow_box.insert(
            &gtk::Label::builder()
                .label("Select a wallpaper to preview all 10 adaptive schemes live.")
                .css_classes(["dim-label"])
                .margin_top(12)
                .margin_bottom(12)
                .build(),
            -1,
        );
        return;
    };

    let mut css = String::with_capacity(2048);

    for (idx, &scheme) in SchemeType::ALL.iter().enumerate() {
        let pal = generate_wallpaper_palette(&wp, scheme);
        let r = pal.roles(variant);
        let is_selected = scheme == selected_scheme;

        css.push_str(&format!(
            ".ks-{idx} {{ background-color: {surf}; color: {fg}; }}\n\
             .ks-{idx}-chip {{ background-color: {svar}; }}\n\
             .ks-{idx}-p {{ background-color: {p}; }}\n\
             .ks-{idx}-s {{ background-color: {s}; }}\n\
             .ks-{idx}-t {{ background-color: {t}; }}\n",
            surf = r.surface,
            fg = r.on_surface,
            svar = r.surface_variant,
            p = r.primary,
            s = r.secondary,
            t = r.tertiary,
        ));

        let card_btn = gtk::Button::builder()
            .has_frame(false)
            .tooltip_text(format!("{}: {}", scheme.label(), scheme.description()))
            .css_classes(if is_selected {
                vec![
                    "kroma-scheme-card".to_string(),
                    "kroma-scheme-card-active".to_string(),
                    format!("ks-{idx}"),
                ]
            } else {
                vec!["kroma-scheme-card".to_string(), format!("ks-{idx}")]
            })
            .build();
        card_btn.set_cursor_from_name(Some("pointer"));

        let inner = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(8)
            .build();

        let top = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(4)
            .build();
        top.append(
            &gtk::Label::builder()
                .label(scheme.label())
                .xalign(0.0)
                .hexpand(true)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .css_classes(["heading"])
                .build(),
        );
        if is_selected {
            top.append(&gtk::Image::from_icon_name("object-select-symbolic"));
        } else {
            let family_tag = match scheme {
                SchemeType::TonalSpot
                | SchemeType::Content
                | SchemeType::FruitSalad
                | SchemeType::Rainbow
                | SchemeType::Monochrome => "M3",
                _ => "Noc",
            };
            top.append(
                &gtk::Label::builder()
                    .label(family_tag)
                    .css_classes(["kroma-scheme-tag"])
                    .build(),
            );
        }
        inner.append(&top);

        let chip = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(6)
            .css_classes(["kroma-scheme-chip".to_string(), format!("ks-{idx}-chip")])
            .build();
        for suffix in ["p", "s", "t"] {
            chip.append(
                &gtk::Box::builder()
                    .css_classes(["kroma-swatch-sm".to_string(), format!("ks-{idx}-{suffix}")])
                    .build(),
            );
        }
        inner.append(&chip);

        card_btn.set_child(Some(&inner));

        let state_c = Rc::clone(state);
        let ui_c = Rc::clone(ui);
        card_btn.connect_clicked(move |_| {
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
            if should_reapply {
                if let Some(pal) = new_dyn {
                    apply_async(&state_c, &ui_c, &pal, None);
                    return;
                }
            }
            rebuild_scheme_gallery(&state_c, &ui_c);
            refresh_active_summary(&state_c, &ui_c);
        });

        ui.scheme_flow_box.insert(&card_btn, -1);
    }

    state.borrow().scheme_cards_provider.load_from_string(&css);
}

fn refresh_active_summary(state: &Rc<RefCell<AppState>>, ui: &Rc<UiRefs>) {
    let st = state.borrow();
    let enabled_tpls = st.config.enabled_templates.len();
    let variant = resolve_variant(&st.config, st.wallpaper.as_ref().map(|w| w.is_dark));
    let v_str = match variant {
        ThemeVariant::Dark => "Dark",
        ThemeVariant::Light => "Light",
    };

    // Update Pinned Sidebar Dock & Studio Active Card
    while let Some(c) = ui.dock_strip_box.first_child() {
        ui.dock_strip_box.remove(&c);
    }
    while let Some(c) = ui.active_swatches_box.first_child() {
        ui.active_swatches_box.remove(&c);
    }

    let active_pal = st
        .config
        .active_theme
        .as_deref()
        .and_then(|n| resolve_active_palette(&st, n))
        .or_else(|| st.dynamic_palette.clone());

    if let Some(pal) = active_pal.as_ref() {
        let r = pal.roles(variant);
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
            ui.active_swatches_box.append(
                &gtk::Box::builder()
                    .css_classes(["kroma-swatch", &format!("kroma-act-sw-{i}")])
                    .tooltip_text(format!("{label}: {hex}"))
                    .build(),
            );
            if i >= 1 {
                ui.dock_strip_box.append(
                    &gtk::Box::builder()
                        .css_classes([format!("kroma-act-sw-{i}")])
                        .build(),
                );
            }
        }
    }

    if let Some(active) = st.config.active_theme.as_deref() {
        let src = st
            .registry
            .find_by_name(active)
            .map(|p| p.source.label())
            .unwrap_or("Adaptive");
        ui.dock_theme_label.set_label(active);
        ui.dock_meta_label
            .set_label(&format!("{v_str} · {src}"));
        ui.active_summary_title
            .set_label(&format!("{active} ({v_str})"));
        ui.active_summary_subtitle.set_label(&format!(
            "{src} palette · Selected scheme: {}",
            st.config.scheme_type.label()
        ));
    } else {
        ui.dock_theme_label.set_label("Default Adwaita");
        ui.dock_meta_label.set_label(&format!("{v_str} · System"));
        ui.active_summary_title.set_label("Default System Theme");
        ui.active_summary_subtitle.set_label(&format!(
            "Click Match Wallpaper or Apply Adaptive Scheme ({})",
            st.config.scheme_type.label()
        ));
    }

    ui.apps_status_title
        .set_label(&format!("{enabled_tpls} Active Templates"));
    let shell_state = if st.config.apply_gnome_shell {
        "GNOME Shell ON"
    } else {
        "GNOME Shell OFF"
    };
    let gtk_state = if st.config.apply_gtk4 || st.config.apply_gtk3 {
        "GTK4/3 ON"
    } else {
        "GTK OFF"
    };
    ui.apps_status_subtitle.set_label(&format!(
        "{gtk_state} · {shell_state} · All configs synced as kroma.*"
    ));
    ui.nav_apps_badge.set_label(&enabled_tpls.to_string());
}

// ============================================================================
// WALLHAVEN GALLERY & FULL-SIZE PREVIEW DIALOG
// ============================================================================

fn trigger_wallhaven_fetch(state: &Rc<RefCell<AppState>>, ui: &Rc<UiRefs>) {
    let query = {
        let mut st = state.borrow_mut();
        st.wh_fetching = true;
        st.wh_loaded_once = true;
        let mut q = st.wh_query.clone();
        q.color = None;
        if st.wh_filter_by_theme_color {
            let variant = resolve_variant(&st.config, st.wallpaper.as_ref().map(|w| w.is_dark));
            if let Some(active) = st.config.active_theme.as_deref() {
                if let Some(p) = resolve_active_palette(&st, active) {
                    q.color = Some(p.roles(variant).primary.clone());
                }
            }
            if q.color.is_none() {
                if let Some(wp) = st.wallpaper.as_ref() {
                    q.color = Some(wp.primary_accent.to_hex());
                }
            }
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
                .margin_top(28)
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
            .spacing(10)
            .css_classes(["kroma-wh-card"])
            .build();

        let pic = gtk::Picture::builder()
            .width_request(290)
            .height_request(168)
            .can_shrink(true)
            .content_fit(gtk::ContentFit::Cover)
            .css_classes(["kroma-thumb-frame"])
            .build();

        let overlay = gtk::Overlay::new();
        overlay.set_child(Some(&pic));
        overlay.add_overlay(
            &gtk::Label::builder()
                .label(&wp.resolution)
                .halign(gtk::Align::Start)
                .valign(gtk::Align::Start)
                .margin_start(8)
                .margin_top(8)
                .css_classes(["kroma-glass-pill"])
                .build(),
        );
        if !wp.category.is_empty() {
            overlay.add_overlay(
                &gtk::Label::builder()
                    .label(&wp.category)
                    .halign(gtk::Align::End)
                    .valign(gtk::Align::Start)
                    .margin_end(8)
                    .margin_top(8)
                    .css_classes(["kroma-glass-pill"])
                    .build(),
            );
        }

        let thumb_btn = gtk::Button::builder()
            .has_frame(false)
            .child(&overlay)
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

        let footer_row = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(6)
            .valign(gtk::Align::Center)
            .build();

        let dots_box = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(5)
            .hexpand(true)
            .valign(gtk::Align::Center)
            .build();
        for (c_idx, hex) in wp.colors.iter().take(5).enumerate() {
            let cls = format!("kroma-wh-c-{idx}-{c_idx}");
            wh_css.push_str(&format!(".{cls} {{ background-color: {hex}; }}\n"));
            dots_box.append(
                &gtk::Box::builder()
                    .css_classes(["kroma-mini-dot".to_string(), cls])
                    .tooltip_text(hex.as_str())
                    .build(),
            );
        }
        footer_row.append(&dots_box);

        let adaptive_btn = gtk::Button::builder()
            .label("Adaptive")
            .tooltip_text("Set wallpaper & generate adaptive scheme")
            .css_classes(["pill"])
            .build();
        let match_btn = gtk::Button::builder()
            .label("Match")
            .tooltip_text("Set wallpaper & apply closest Noctalia theme")
            .css_classes(["suggested-action", "pill"])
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

        footer_row.append(&adaptive_btn);
        footer_row.append(&match_btn);
        card.append(&footer_row);

        ui.wh_flow_box.insert(&card, -1);
    }

    {
        let mut st = state.borrow_mut();
        st.wh_thumb_pics = pics;
        st.wh_color_provider.load_from_string(&wh_css);
    }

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

        if let Some(full_path) = cached_full_path(&wp) {
            set_picture_from_path(&session.picture, &full_path);
            session.loading_spinner.stop();
            session.loading_box.set_visible(false);
            return;
        }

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
    header.set_title_widget(Some(&adw::WindowTitle::new(
        fname,
        &format!("{tone} · {}", wp.path.display()),
    )));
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
            .css_classes(["caption", "dim-label", "kroma-mono"])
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

// ============================================================================
// THEMES GRID (MINI-WINDOW PALETTE CARDS)
// ============================================================================

fn rebuild_theme_grid(state: &Rc<RefCell<AppState>>, ui: &Rc<UiRefs>) {
    while let Some(child) = ui.flow_box.first_child() {
        ui.flow_box.remove(&child);
    }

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
        "{} palettes ({})",
        items.len(),
        match variant {
            ThemeVariant::Dark => "Dark",
            ThemeVariant::Light => "Light",
        }
    ));

    let mut css = String::with_capacity(items.len() * 280);

    for (idx, item) in items.iter().enumerate() {
        css.push_str(&format!(
            ".kc-{idx} {{ background-color: {surf}; color: {fg}; }}\n\
             .kc-{idx}-var {{ background-color: {svar}; }}\n\
             .kc-{idx}-fg {{ background-color: {fg}; }}\n\
             .kc-{idx}-p {{ background-color: {p}; }}\n\
             .kc-{idx}-s {{ background-color: {s}; }}\n\
             .kc-{idx}-t {{ background-color: {t}; }}\n\
             .kc-{idx}-e {{ background-color: {e}; }}\n",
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
                    "kroma-theme-card".to_string(),
                    "kroma-theme-card-active".to_string(),
                    format!("kc-{idx}"),
                ]
            } else {
                vec!["kroma-theme-card".to_string(), format!("kc-{idx}")]
            })
            .build();
        card_btn.set_cursor_from_name(Some("pointer"));

        let card_inner = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(10)
            .build();

        // Mini Desktop Window Mockup
        let mock = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(7)
            .css_classes(["kroma-mock-window".to_string(), format!("kc-{idx}-var")])
            .build();

        let mock_top = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(5)
            .build();
        for dot_cls in ["e", "t", "p"] {
            mock_top.append(
                &gtk::Box::builder()
                    .css_classes(["kroma-mock-dot".to_string(), format!("kc-{idx}-{dot_cls}")])
                    .build(),
            );
        }
        mock.append(&mock_top);

        let mock_body = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(7)
            .build();
        mock_body.append(
            &gtk::Box::builder()
                .css_classes(["kroma-mock-sidebar".to_string(), format!("kc-{idx}")])
                .build(),
        );

        let mock_main = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(6)
            .hexpand(true)
            .valign(gtk::Align::Center)
            .build();
        mock_main.append(
            &gtk::Box::builder()
                .css_classes(["kroma-mock-line".to_string(), format!("kc-{idx}-fg")])
                .build(),
        );
        let mock_chips = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(5)
            .build();
        mock_chips.append(
            &gtk::Box::builder()
                .css_classes(["kroma-mock-pill".to_string(), format!("kc-{idx}-p")])
                .build(),
        );
        mock_chips.append(
            &gtk::Box::builder()
                .css_classes(["kroma-mini-dot".to_string(), format!("kc-{idx}-s")])
                .build(),
        );
        mock_chips.append(
            &gtk::Box::builder()
                .css_classes(["kroma-mini-dot".to_string(), format!("kc-{idx}-t")])
                .build(),
        );
        mock_main.append(&mock_chips);
        mock_body.append(&mock_main);
        mock.append(&mock_body);
        card_inner.append(&mock);

        // Title + badges row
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

// ============================================================================
// APP THEMING TEMPLATES LIST (LAZILY INITIALIZED)
// ============================================================================

fn ensure_templates_tab_initialized(state: &Rc<RefCell<AppState>>, ui: &Rc<UiRefs>) {
    if state.borrow().templates_initialized {
        return;
    }
    let reg = TemplateRegistry::global();
    let installed = detect_installed_template_ids(reg);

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
    let label_refs: Vec<&str> = labels.iter().map(String::as_str).collect();
    ui.cat_dropdown
        .set_model(Some(&gtk::StringList::new(&label_refs)));
    *ui.cat_keys.borrow_mut() = keys;

    {
        let mut st = state.borrow_mut();
        st.installed_template_ids = Some(installed);
        st.templates_initialized = true;
    }
    refresh_template_counts(state, ui);
}

fn refresh_template_counts(state: &Rc<RefCell<AppState>>, ui: &Rc<UiRefs>) {
    let st = state.borrow();
    let reg = TemplateRegistry::global();
    let (tpl_off, tpl_comm) = reg.counts();
    let tpl_enabled = count_enabled(reg, &st.config);
    let tpl_total = tpl_off + tpl_comm;
    ui.tpl_btn_all.set_label(&format!("All ({tpl_total})"));
    ui.tpl_btn_official
        .set_label(&format!("Official ({tpl_off})"));
    ui.tpl_btn_community
        .set_label(&format!("Community ({tpl_comm})"));
    ui.tpl_btn_enabled
        .set_label(&format!("Enabled ({tpl_enabled})"));
    ui.tpl_summary_label.set_label(&format!(
        "{tpl_enabled} of {tpl_total} active ({tpl_off} official · {tpl_comm} community)"
    ));
    ui.nav_apps_badge.set_label(&tpl_enabled.to_string());
    ui.disable_all_tpl_btn.set_sensitive(tpl_enabled > 0);
    let recent_count = st.config.recently_enabled_templates.len();
    ui.restore_recent_tpl_btn.set_sensitive(recent_count > 0);
    if recent_count > 0 {
        ui.restore_recent_tpl_btn
            .set_label(&format!("Enable Recently Enabled ({recent_count})"));
    } else {
        ui.restore_recent_tpl_btn
            .set_label("Enable Recently Enabled");
    }
}

fn rebuild_template_list(state: &Rc<RefCell<AppState>>, ui: &Rc<UiRefs>) {
    while let Some(child) = ui.tpl_list_box.first_child() {
        ui.tpl_list_box.remove(&child);
    }

    let reg = TemplateRegistry::global();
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
                    TemplateSourceFilter::Community
                        if tpl.source != TemplateSource::Community =>
                    {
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

    ui.tpl_count_label
        .set_label(&format!("{} templates", rows.len()));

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
            .spacing(14)
            .hexpand(true)
            .css_classes(["kroma-tpl-row"])
            .build();

        // Fixed 38x38 Bin badge (never propagates hexpand to parent row!)
        let icon_img = gtk::Image::builder()
            .icon_name(category_icon_name(&tpl.category))
            .pixel_size(18)
            .halign(gtk::Align::Center)
            .valign(gtk::Align::Center)
            .build();
        let icon_badge = adw::Bin::builder()
            .width_request(38)
            .height_request(38)
            .halign(gtk::Align::Start)
            .valign(gtk::Align::Center)
            .hexpand(false)
            .vexpand(false)
            .css_classes(["kroma-tpl-icon-badge"])
            .child(&icon_img)
            .build();
        row_box.append(&icon_badge);

        let left = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(3)
            .hexpand(true)
            .halign(gtk::Align::Fill)
            .valign(gtk::Align::Center)
            .build();

        let title_line = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(7)
            .halign(gtk::Align::Start)
            .build();
        title_line.append(
            &gtk::Label::builder()
                .label(&tpl.name)
                .xalign(0.0)
                .ellipsize(gtk::pango::EllipsizeMode::End)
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

        let clean_desc = clean_markdown_snippet(&tpl.description);
        left.append(
            &gtk::Label::builder()
                .label(&clean_desc)
                .xalign(0.0)
                .hexpand(true)
                .width_chars(1)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .css_classes(["caption"])
                .build(),
        );
        left.append(
            &gtk::Label::builder()
                .label(tpl.primary_output_preview())
                .xalign(0.0)
                .hexpand(true)
                .width_chars(1)
                .ellipsize(gtk::pango::EllipsizeMode::Middle)
                .css_classes(["caption", "dim-label", "kroma-mono"])
                .build(),
        );

        let switch = gtk::Switch::builder()
            .active(enabled)
            .halign(gtk::Align::End)
            .valign(gtk::Align::Center)
            .hexpand(false)
            .build();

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
                    show_toast(&ui_sw, &format!("Enabled '{}'", tpl.name));
                }
            } else {
                if tpl.id == "gnome-shell" {
                    disable_gnome_shell_theme();
                } else {
                    std::thread::spawn(move || {
                        let _ = undo_template(tpl);
                    });
                }
                show_toast(&ui_sw, &format!("Disabled '{}'", tpl.name));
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

// ============================================================================
// SELF-UPDATER DIALOG
// ============================================================================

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
            format!("Ready to download and update directly ({pkg_kind}).")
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
            lbl_c.set_label(&format!("Downloading & installing {}…", info_c.tag_name));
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

// ============================================================================
// CORE THEME APPLICATION HELPERS
// ============================================================================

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
        let result = apply_palette(&pal_owned, variant, wp_path.as_deref(), &config_snapshot)
            .map_err(|e| e.to_string());
        post_ui_event(UiEvent::ThemeApplied { result, score });
    });
}

fn update_live_preview_css(provider: &gtk::CssProvider, palette: &Palette, variant: ThemeVariant) {
    let css = render_gtk4_css(palette, variant, palette.roles(variant));
    provider.load_from_string(&css);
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
