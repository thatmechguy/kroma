use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fs;
use std::path::PathBuf;

pub const APP_NAME: &str = "Kroma";
pub const APP_SLUG: &str = "kroma";
pub const APP_ID: &str = "dev.kroma.ThemeSwitcher";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AppearanceMode {
    Auto,
    Dark,
    Light,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemeVariant {
    Dark,
    Light,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SourceFilter {
    All,
    Official,
    Community,
    Custom,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SchemeType {
    TonalSpot,
    Content,
    FruitSalad,
    Rainbow,
    Monochrome,
    Vibrant,
    #[serde(alias = "fidelity")]
    Faithful,
    Soft,
    #[serde(alias = "expressive")]
    Dysfunctional,
    #[serde(alias = "neutral")]
    Muted,
}

impl Default for SchemeType {
    fn default() -> Self {
        Self::TonalSpot
    }
}

impl SchemeType {
    pub const ALL: &'static [Self] = &[
        Self::TonalSpot,
        Self::Content,
        Self::FruitSalad,
        Self::Rainbow,
        Self::Monochrome,
        Self::Vibrant,
        Self::Faithful,
        Self::Soft,
        Self::Dysfunctional,
        Self::Muted,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::TonalSpot => "Tonal Spot",
            Self::Content => "Content",
            Self::FruitSalad => "Fruit Salad",
            Self::Rainbow => "Rainbow",
            Self::Monochrome => "Monochrome",
            Self::Vibrant => "Vibrant",
            Self::Faithful => "Faithful",
            Self::Soft => "Soft",
            Self::Dysfunctional => "Dysfunctional",
            Self::Muted => "Muted",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::TonalSpot => "Material 3 default: balanced accents with subtle tinted surfaces",
            Self::Content => "Material 3: preserves the wallpaper's natural chroma and richness",
            Self::FruitSalad => "Material 3: playful shifted primary (-50°) with source-hue tertiary",
            Self::Rainbow => "Material 3: vibrant accents over pure neutral gray surfaces",
            Self::Monochrome => "Material 3: crisp achromatic grayscale elegance with high contrast",
            Self::Vibrant => "Noctalia: picks the boldest chroma peak with rich tinted surfaces",
            Self::Faithful => "Noctalia: true to the wallpaper's most dominant color family",
            Self::Soft => "Noctalia: gentle low-saturation pastel accents and calm surfaces",
            Self::Dysfunctional => "Noctalia: elevates the wallpaper's contrasting secondary hue family",
            Self::Muted => "Noctalia: understated minimal saturation for distraction-free focus",
        }
    }

    pub fn index(self) -> u32 {
        Self::ALL.iter().position(|&s| s == self).unwrap_or(0) as u32
    }

    pub fn from_index(idx: u32) -> Self {
        Self::ALL
            .get(idx as usize)
            .copied()
            .unwrap_or(Self::TonalSpot)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub appearance_mode: AppearanceMode,
    /// When appearance_mode == Auto, optionally choose Dark/Light based on wallpaper brightness.
    pub detect_mode_from_wallpaper: bool,
    pub source_filter: SourceFilter,
    /// Material You / Noctalia scheme type used for adaptive wallpaper palette generation.
    pub scheme_type: SchemeType,
    pub auto_watch: bool,
    pub apply_gtk4: bool,
    pub apply_gtk3: bool,
    pub apply_gnome_accent: bool,
    pub apply_gnome_shell: bool,
    /// Enabled official & community application template IDs.
    pub enabled_templates: BTreeSet<String>,
    /// Whether to run template `post_hook` scripts after writing files.
    pub run_template_hooks: bool,
    /// Optional Wallhaven API key.
    pub wallhaven_api_key: Option<String>,
    /// Last wallpaper path used (universal fallback for bare WMs).
    pub last_wallpaper: Option<String>,
    pub active_theme: Option<String>,
    pub active_variant: Option<ThemeVariant>,
}

impl Default for AppConfig {
    fn default() -> Self {
        let mut enabled_templates = BTreeSet::new();
        enabled_templates.insert("gtk4".to_string());
        enabled_templates.insert("gtk3".to_string());
        if std::path::Path::new("/usr/bin/ptyxis").exists() {
            enabled_templates.insert("ptyxis".to_string());
        }
        // Smart compositor / DE defaults on first run
        let xdg = std::env::var("XDG_CURRENT_DESKTOP")
            .unwrap_or_default()
            .to_lowercase();
        if xdg.contains("gnome") || xdg.contains("ubuntu") {
            enabled_templates.insert("gnome-shell".to_string());
        }
        if std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_some() || xdg.contains("hyprland") {
            enabled_templates.insert("hyprland".to_string());
        } else if std::env::var_os("SWAYSOCK").is_some() || xdg.contains("sway") {
            enabled_templates.insert("sway".to_string());
        } else if std::env::var_os("NIRI_SOCKET").is_some() || xdg.contains("niri") {
            enabled_templates.insert("niri".to_string());
        } else if xdg.contains("labwc") {
            enabled_templates.insert("labwc".to_string());
        } else if xdg.contains("kde") || xdg.contains("plasma") {
            enabled_templates.insert("kcolorscheme".to_string());
            enabled_templates.insert("qt".to_string());
        }
        Self {
            appearance_mode: AppearanceMode::Auto,
            detect_mode_from_wallpaper: false,
            source_filter: SourceFilter::All,
            scheme_type: SchemeType::TonalSpot,
            auto_watch: true,
            apply_gtk4: true,
            apply_gtk3: true,
            apply_gnome_accent: true,
            apply_gnome_shell: true,
            enabled_templates,
            run_template_hooks: true,
            wallhaven_api_key: None,
            last_wallpaper: None,
            active_theme: None,
            active_variant: None,
        }
    }
}

impl AppConfig {
    pub fn config_dir() -> PathBuf {
        dirs::config_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join(APP_SLUG)
    }

    pub fn data_dir() -> PathBuf {
        dirs::data_local_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join(APP_SLUG)
    }

    pub fn cache_dir() -> PathBuf {
        dirs::cache_dir()
            .unwrap_or_else(std::env::temp_dir)
            .join(APP_SLUG)
    }

    pub fn config_path() -> PathBuf {
        Self::config_dir().join("config.json")
    }

    pub fn is_template_enabled(&self, id: &str) -> bool {
        match id {
            "gtk4" => self.apply_gtk4,
            "gtk3" => self.apply_gtk3,
            "gnome-shell" => self.apply_gnome_shell,
            _ => self.enabled_templates.contains(id),
        }
    }

    pub fn set_template_enabled(&mut self, id: &str, enabled: bool) {
        match id {
            "gtk4" => {
                self.apply_gtk4 = enabled;
                if enabled {
                    self.enabled_templates.insert("gtk4".to_string());
                } else {
                    self.enabled_templates.remove("gtk4");
                }
            }
            "gtk3" => {
                self.apply_gtk3 = enabled;
                if enabled {
                    self.enabled_templates.insert("gtk3".to_string());
                } else {
                    self.enabled_templates.remove("gtk3");
                }
            }
            "gnome-shell" => {
                self.apply_gnome_shell = enabled;
                if enabled {
                    self.enabled_templates.insert("gnome-shell".to_string());
                } else {
                    self.enabled_templates.remove("gnome-shell");
                }
            }
            _ => {
                if enabled {
                    self.enabled_templates.insert(id.to_string());
                } else {
                    self.enabled_templates.remove(id);
                }
            }
        }
    }

    pub fn load() -> Self {
        let path = Self::config_path();
        if let Ok(content) = fs::read_to_string(&path) {
            if let Ok(cfg) = serde_json::from_str::<Self>(&content) {
                return cfg;
            }
        }
        // Seamless one-time fallback from legacy ~/.config/xone/config.json if present
        if let Some(base) = dirs::config_dir() {
            let legacy = base.join("xone").join("config.json");
            if let Ok(content) = fs::read_to_string(&legacy) {
                if let Ok(cfg) = serde_json::from_str::<Self>(&content) {
                    return cfg;
                }
            }
        }
        Self::default()
    }

    pub fn save(&self) -> Result<()> {
        let dir = Self::config_dir();
        fs::create_dir_all(&dir)?;
        let content = serde_json::to_string_pretty(self)?;
        fs::write(Self::config_path(), content)?;
        Ok(())
    }
}
