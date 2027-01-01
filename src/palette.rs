use crate::color::Rgb;
use crate::config::{AppConfig, SourceFilter, ThemeVariant};
use crate::wallhaven::shared_http_agent;
use anyhow::{anyhow, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};

const OFFICIAL_JSON: &str = include_str!("../assets/palettes/official.json");
const COMMUNITY_JSON: &str = include_str!("../assets/palettes/community.json");

pub const NOCTALIA_API_CATALOG: &str = "https://api.noctalia.dev/palettes";
pub const NOCTALIA_API_PALETTE: &str = "https://api.noctalia.dev/palette";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PaletteSource {
    Official,
    Community,
    Custom,
    Dynamic,
}

impl PaletteSource {
    pub fn label(self) -> &'static str {
        match self {
            Self::Official => "Official",
            Self::Community => "Community",
            Self::Custom => "Custom",
            Self::Dynamic => "Dynamic",
        }
    }

    pub fn matches_filter(self, filter: SourceFilter) -> bool {
        match filter {
            SourceFilter::All => true,
            SourceFilter::Official => self == Self::Official,
            SourceFilter::Community => self == Self::Community,
            SourceFilter::Custom => self == Self::Custom || self == Self::Dynamic,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ColorRoles {
    pub primary: String,
    pub on_primary: String,
    pub secondary: String,
    pub on_secondary: String,
    pub tertiary: String,
    pub on_tertiary: String,
    pub error: String,
    pub on_error: String,
    pub surface: String,
    pub on_surface: String,
    pub surface_variant: String,
    pub on_surface_variant: String,
    pub outline: String,
    pub hover: String,
    pub on_hover: String,
}

impl ColorRoles {
    pub fn primary_rgb(&self) -> Rgb {
        Rgb::from_hex(&self.primary).unwrap_or(Rgb::new(122, 162, 247))
    }
    pub fn secondary_rgb(&self) -> Rgb {
        Rgb::from_hex(&self.secondary).unwrap_or_else(|_| self.primary_rgb())
    }
    pub fn tertiary_rgb(&self) -> Rgb {
        Rgb::from_hex(&self.tertiary).unwrap_or_else(|_| self.secondary_rgb())
    }
    pub fn surface_rgb(&self) -> Rgb {
        Rgb::from_hex(&self.surface).unwrap_or(Rgb::new(30, 30, 46))
    }
    pub fn surface_variant_rgb(&self) -> Rgb {
        Rgb::from_hex(&self.surface_variant).unwrap_or_else(|_| self.surface_rgb())
    }

    pub fn secondary_container_rgb(&self) -> Rgb {
        self.surface_variant_rgb().mix(self.secondary_rgb(), 0.28)
    }

    pub fn tertiary_container_rgb(&self) -> Rgb {
        self.surface_variant_rgb().mix(self.tertiary_rgb(), 0.28)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Palette {
    pub name: String,
    pub source: PaletteSource,
    pub base: Option<String>,
    pub dark: ColorRoles,
    pub light: ColorRoles,
}

impl Palette {
    pub fn roles(&self, variant: ThemeVariant) -> &ColorRoles {
        match variant {
            ThemeVariant::Dark => &self.dark,
            ThemeVariant::Light => &self.light,
        }
    }
}

pub struct PaletteRegistry {
    palettes: Vec<Palette>,
}

impl PaletteRegistry {
    pub fn load_all() -> Self {
        let mut by_key: BTreeMap<String, Palette> = BTreeMap::new();

        if let Ok(official) = serde_json::from_str::<Vec<Palette>>(OFFICIAL_JSON) {
            for p in official {
                by_key.insert(p.name.to_lowercase(), p);
            }
        }

        if let Ok(community) = serde_json::from_str::<Vec<Palette>>(COMMUNITY_JSON) {
            for p in community {
                by_key.entry(p.name.to_lowercase()).or_insert(p);
            }
        }

        for dir in community_cache_dirs() {
            load_dir_palettes(&dir, PaletteSource::Community, &mut by_key);
        }

        for dir in custom_palette_dirs() {
            load_dir_palettes(&dir, PaletteSource::Custom, &mut by_key);
        }

        let mut palettes: Vec<Palette> = by_key.into_values().collect();
        palettes.sort_by(|a, b| {
            source_rank(a.source)
                .cmp(&source_rank(b.source))
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        });

        Self { palettes }
    }

    pub fn all(&self) -> &[Palette] {
        &self.palettes
    }

    pub fn find_by_name(&self, query: &str) -> Option<&Palette> {
        let q = query.trim().to_lowercase();
        self.palettes
            .iter()
            .find(|p| p.name.to_lowercase() == q)
            .or_else(|| {
                let norm = q.replace(['-', ' '], "");
                self.palettes
                    .iter()
                    .find(|p| p.name.to_lowercase().replace(['-', ' '], "") == norm)
            })
    }

    pub fn counts(&self) -> (usize, usize, usize) {
        let official = self
            .palettes
            .iter()
            .filter(|p| p.source == PaletteSource::Official)
            .count();
        let community = self
            .palettes
            .iter()
            .filter(|p| p.source == PaletteSource::Community)
            .count();
        let custom = self
            .palettes
            .iter()
            .filter(|p| p.source == PaletteSource::Custom)
            .count();
        (official, community, custom)
    }
}

fn source_rank(s: PaletteSource) -> u8 {
    match s {
        PaletteSource::Official => 0,
        PaletteSource::Community => 1,
        PaletteSource::Custom => 2,
        PaletteSource::Dynamic => 3,
    }
}

pub fn community_cache_dir() -> PathBuf {
    AppConfig::data_dir().join("community-palettes")
}

fn community_cache_dirs() -> Vec<PathBuf> {
    let mut dirs = vec![community_cache_dir()];
    if let Some(state_dir) = dirs::state_dir() {
        dirs.push(state_dir.join("noctalia").join("community-palettes"));
    }
    dirs
}

pub fn custom_palette_dirs() -> Vec<PathBuf> {
    let mut list = vec![AppConfig::config_dir().join("palettes")];
    if let Some(cfg) = dirs::config_dir() {
        list.push(cfg.join("noctalia").join("palettes"));
    }
    list
}

fn load_dir_palettes(dir: &Path, source: PaletteSource, out: &mut BTreeMap<String, Palette>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        if let Ok(raw) = fs::read_to_string(&path) {
            if let Ok(palette) = parse_noctalia_palette_json(stem, &raw, source, None) {
                out.insert(palette.name.to_lowercase(), palette);
            }
        }
    }
}

pub fn parse_noctalia_palette_json(
    fallback_name: &str,
    raw: &str,
    source: PaletteSource,
    fallback_base: Option<String>,
) -> Result<Palette> {
    let val: Value = serde_json::from_str(raw).context("Invalid JSON in palette file")?;
    let name = val
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or(fallback_name)
        .to_string();
    let base = val
        .get("base")
        .and_then(Value::as_str)
        .map(str::to_string)
        .or(fallback_base);

    let dark_val = val
        .get("dark")
        .or_else(|| val.get("light"))
        .ok_or_else(|| anyhow!("Palette '{name}' missing both 'dark' and 'light' objects"))?;
    let light_val = val
        .get("light")
        .or_else(|| val.get("dark"))
        .unwrap_or(dark_val);

    Ok(Palette {
        name,
        source,
        base,
        dark: parse_role_object(dark_val, true),
        light: parse_role_object(light_val, false),
    })
}

fn parse_role_object(obj: &Value, is_dark: bool) -> ColorRoles {
    let pick = |keys: &[&str], fallback: &str| -> String {
        for key in keys {
            if let Some(s) = obj.get(*key).and_then(Value::as_str) {
                let t = s.trim();
                if t.starts_with('#') && (t.len() == 7 || t.len() == 9) {
                    return t[..7].to_lowercase();
                }
            }
        }
        fallback.to_string()
    };

    let default_surface = if is_dark { "#1e1e2e" } else { "#f5f5f7" };
    let default_on_surface = if is_dark { "#ece9f4" } else { "#24242c" };

    let surface = pick(&["surface", "mSurface"], default_surface);
    let surface_variant = pick(
        &[
            "surface_variant",
            "surfaceVariant",
            "surface_container",
            "mSurfaceVariant",
        ],
        &surface,
    );
    let on_surface = pick(&["on_surface", "onSurface", "mOnSurface"], default_on_surface);
    let primary = pick(&["primary", "mPrimary"], "#7aa2f7");
    let primary_rgb = Rgb::from_hex(&primary).unwrap_or(Rgb::new(122, 162, 247));
    let on_primary = pick(
        &["on_primary", "onPrimary", "mOnPrimary"],
        &primary_rgb.best_on_color().to_hex(),
    );

    let secondary = pick(&["secondary", "mSecondary"], &primary);
    let sec_rgb = Rgb::from_hex(&secondary).unwrap_or(primary_rgb);
    let on_secondary = pick(
        &["on_secondary", "onSecondary", "mOnSecondary"],
        &sec_rgb.best_on_color().to_hex(),
    );

    let tertiary = pick(&["tertiary", "mTertiary"], &secondary);
    let ter_rgb = Rgb::from_hex(&tertiary).unwrap_or(sec_rgb);
    let on_tertiary = pick(
        &["on_tertiary", "onTertiary", "mOnTertiary"],
        &ter_rgb.best_on_color().to_hex(),
    );

    let error = pick(&["error", "mError"], "#f38ba8");
    let err_rgb = Rgb::from_hex(&error).unwrap_or(Rgb::new(243, 139, 168));
    let on_error = pick(
        &["on_error", "onError", "mOnError"],
        &err_rgb.best_on_color().to_hex(),
    );

    let on_surface_variant = pick(
        &["on_surface_variant", "onSurfaceVariant", "mOnSurfaceVariant"],
        &on_surface,
    );
    let outline = pick(&["outline", "outline_variant", "mOutline"], &surface_variant);
    let hover = pick(&["hover", "mHover"], &tertiary);
    let on_hover = pick(&["on_hover", "onHover", "mOnHover"], &on_tertiary);

    ColorRoles {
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
        hover,
        on_hover,
    }
}

#[derive(Debug, Deserialize)]
struct CatalogEntry {
    name: String,
    #[serde(default)]
    md5: Option<String>,
    base: Option<String>,
    dark: Option<Value>,
    light: Option<Value>,
}

#[derive(Debug, Clone)]
pub struct SyncReport {
    pub catalog_total: usize,
    pub downloaded_new: usize,
}

/// Fetches the Noctalia community catalog using the pooled HTTP client and incrementally
/// downloads any new or updated palettes (tracked by MD5 checksum).
pub fn sync_community_palettes(force: bool) -> Result<SyncReport> {
    let agent = shared_http_agent();

    let entries: Vec<CatalogEntry> = agent
        .get(NOCTALIA_API_CATALOG)
        .call()
        .context("Failed to connect to Noctalia community palette API")?
        .into_json()
        .context("Failed to parse Noctalia community catalog JSON")?;

    let cache_dir = community_cache_dir();
    fs::create_dir_all(&cache_dir)?;

    let md5_index_path = AppConfig::data_dir().join("community-md5.json");
    let mut cached_md5: HashMap<String, String> = fs::read_to_string(&md5_index_path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();

    let bundled: BTreeMap<String, Palette> = serde_json::from_str::<Vec<Palette>>(COMMUNITY_JSON)
        .unwrap_or_default()
        .into_iter()
        .map(|p| (p.name.to_lowercase(), p))
        .collect();

    let mut downloaded_new = 0usize;
    for entry in &entries {
        let key_lower = entry.name.to_lowercase();
        let safe_name = entry.name.replace('/', "_");
        let dest = cache_dir.join(format!("{safe_name}.json"));

        let md5_changed = entry
            .md5
            .as_deref()
            .map(|m| cached_md5.get(&key_lower).map(String::as_str) != Some(m))
            .unwrap_or(false);

        let already_have =
            (dest.exists() && !md5_changed) || (!force && bundled.contains_key(&key_lower) && !dest.exists());
        if already_have && !force {
            if let Some(m) = &entry.md5 {
                cached_md5.entry(key_lower).or_insert_with(|| m.clone());
            }
            continue;
        }

        let encoded = percent_encode_path_segment(&entry.name);
        let url = format!("{NOCTALIA_API_PALETTE}/{encoded}");
        if let Ok(resp) = agent.get(&url).call() {
            if let Ok(text) = resp.into_string() {
                if let Ok(mut parsed) = parse_noctalia_palette_json(
                    &entry.name,
                    &text,
                    PaletteSource::Community,
                    entry.base.clone(),
                ) {
                    parsed.name = entry.name.clone();
                    if let Ok(pretty) = serde_json::to_string_pretty(&parsed) {
                        let _ = fs::write(&dest, pretty);
                        if let Some(m) = &entry.md5 {
                            cached_md5.insert(key_lower, m.clone());
                        }
                        downloaded_new += 1;
                    }
                }
            }
        } else if let (Some(dark), Some(light)) = (&entry.dark, &entry.light) {
            let synthesized = serde_json::json!({
                "name": entry.name,
                "base": entry.base,
                "dark": dark,
                "light": light,
            });
            if let Ok(parsed) = parse_noctalia_palette_json(
                &entry.name,
                &synthesized.to_string(),
                PaletteSource::Community,
                entry.base.clone(),
            ) {
                if let Ok(pretty) = serde_json::to_string_pretty(&parsed) {
                    let _ = fs::write(&dest, pretty);
                    downloaded_new += 1;
                }
            }
        }
    }

    if let Ok(json) = serde_json::to_string(&cached_md5) {
        let _ = fs::write(&md5_index_path, json);
    }

    Ok(SyncReport {
        catalog_total: entries.len(),
        downloaded_new,
    })
}

fn percent_encode_path_segment(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            _ => out.push_str(&format!("%{:02X}", b)),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loads_all_bundled_official_and_community_palettes() {
        let reg = PaletteRegistry::load_all();
        let (official, community, _) = reg.counts();
        assert_eq!(official, 10);
        assert!(community >= 120, "expected >=120 community palettes, got {community}");
        assert!(reg.find_by_name("Noctalia").is_some());
        assert!(reg.find_by_name("Catppuccin").is_some());
        assert!(reg.find_by_name("Tokyo-Night").is_some());
        assert!(reg.find_by_name("Aura").is_some());
    }

    #[test]
    fn parses_both_v1_and_v2_noctalia_formats() {
        let v1 = r##"{"dark":{"mPrimary":"#a277ff","mSurface":"#15141b","mOnSurface":"#edecee"},"light":{"mPrimary":"#6f4bb8","mSurface":"#f8f7fb","mOnSurface":"#15141b"}}"##;
        let p1 = parse_noctalia_palette_json("TestV1", v1, PaletteSource::Custom, None).unwrap();
        assert_eq!(p1.dark.primary, "#a277ff");
        assert_eq!(p1.light.surface, "#f8f7fb");

        let v2 = r##"{"version":2,"base":"Gruv","dark":{"primary":"#a9b665","surface":"#1d2021","on_surface":"#ebdbb2"},"light":{"primary":"#6f834f","surface":"#fbf1c7","on_surface":"#3c3836"}}"##;
        let p2 = parse_noctalia_palette_json("TestV2", v2, PaletteSource::Custom, None).unwrap();
        assert_eq!(p2.base.as_deref(), Some("Gruv"));
        assert_eq!(p2.dark.primary, "#a9b665");
    }
}
