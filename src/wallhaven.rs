use crate::color::Rgb;
use crate::config::{AppConfig, APP_NAME};
use anyhow::{anyhow, Context, Result};
use serde::Deserialize;
use std::fs;
use std::io::Read;
use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::Duration;

const WALLHAVEN_SEARCH_URL: &str = "https://wallhaven.cc/api/v1/search";

/// Process-wide pooled HTTP client (reuses TLS root certificates and keep-alive connections).
pub fn shared_http_agent() -> &'static ureq::Agent {
    static AGENT: OnceLock<ureq::Agent> = OnceLock::new();
    AGENT.get_or_init(|| {
        ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(10))
            .timeout_read(Duration::from_secs(20))
            .user_agent("Kroma-GNOME-ThemeSwitcher/0.2")
            .build()
    })
}

/// Wallhaven's official supported `colors=` hex codes.
const WALLHAVEN_COLORS: &[&str] = &[
    "660000", "990000", "cc0000", "cc3333", "ea4c88", "993399", "663399", "333399", "0066cc",
    "0099cc", "66cccc", "77cc33", "669900", "336600", "666600", "999900", "cccc33", "ffff00",
    "ffcc33", "ff9900", "ff6600", "cc6633", "996633", "663300", "000000", "999999", "cccccc",
    "ffffff", "424153",
];

#[derive(Debug, Clone)]
pub struct WallhavenQuery {
    pub q: String,
    pub categories: String,
    pub purity: String,
    pub sorting: String,
    pub top_range: String,
    pub atleast: Option<String>,
    pub ratios: Option<String>,
    pub color: Option<String>,
    pub page: u32,
    pub api_key: Option<String>,
}

impl Default for WallhavenQuery {
    fn default() -> Self {
        Self {
            q: String::new(),
            categories: "110".to_string(),
            purity: "100".to_string(),
            sorting: "toplist".to_string(),
            top_range: "1M".to_string(),
            atleast: Some("1920x1080".to_string()),
            ratios: Some("16x9,16x10,21x9".to_string()),
            color: None,
            page: 1,
            api_key: None,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct WallhavenThumbs {
    pub large: String,
    #[serde(default)]
    pub small: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct WallhavenWallpaper {
    pub id: String,
    pub path: String,
    #[serde(default)]
    pub resolution: String,
    #[serde(default)]
    pub category: String,
    #[serde(default)]
    pub file_size: u64,
    #[serde(default)]
    pub colors: Vec<String>,
    pub thumbs: WallhavenThumbs,
}

#[derive(Debug, Clone, Deserialize)]
pub struct WallhavenMeta {
    pub current_page: u32,
    pub last_page: u32,
    pub total: u64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct WallhavenSearchResult {
    pub data: Vec<WallhavenWallpaper>,
    pub meta: WallhavenMeta,
}

/// Maps any RGB color to the closest Wallhaven API `colors=` filter code in perceptual OKLab space.
pub fn closest_wallhaven_color(rgb: Rgb) -> &'static str {
    let target = rgb.to_oklab();
    WALLHAVEN_COLORS
        .iter()
        .copied()
        .min_by(|a, b| {
            let da = Rgb::from_hex(a)
                .map(|c| target.distance(c.to_oklab()))
                .unwrap_or(f32::INFINITY);
            let db = Rgb::from_hex(b)
                .map(|c| target.distance(c.to_oklab()))
                .unwrap_or(f32::INFINITY);
            da.partial_cmp(&db).unwrap_or(std::cmp::Ordering::Equal)
        })
        .unwrap_or("0066cc")
}

/// Searches Wallhaven via the public v1 API using the shared keep-alive HTTP client.
pub fn search(query: &WallhavenQuery) -> Result<WallhavenSearchResult> {
    let agent = shared_http_agent();

    let mut req = agent
        .get(WALLHAVEN_SEARCH_URL)
        .query("categories", &query.categories)
        .query("purity", &query.purity)
        .query("sorting", &query.sorting)
        .query("page", &query.page.max(1).to_string());

    if !query.q.trim().is_empty() {
        req = req.query("q", query.q.trim());
    }
    if query.sorting == "toplist" && !query.top_range.is_empty() {
        req = req.query("topRange", &query.top_range);
    }
    if let Some(ref res) = query.atleast {
        if !res.is_empty() {
            req = req.query("atleast", res);
        }
    }
    if let Some(ref ratios) = query.ratios {
        if !ratios.is_empty() {
            req = req.query("ratios", ratios);
        }
    }
    if let Some(ref color) = query.color {
        let cleaned = color.trim().trim_start_matches('#');
        if cleaned.len() == 6 {
            let snapped = Rgb::from_hex(cleaned)
                .map(closest_wallhaven_color)
                .unwrap_or(cleaned);
            req = req.query("colors", snapped);
        }
    }
    if let Some(ref key) = query.api_key {
        if !key.trim().is_empty() {
            req = req.query("apikey", key.trim());
        }
    }

    let resp = req
        .call()
        .context("Failed to connect to Wallhaven API (wallhaven.cc)")?;
    let parsed: WallhavenSearchResult = resp
        .into_json()
        .context("Failed to parse Wallhaven API JSON response")?;
    Ok(parsed)
}

pub fn wallpapers_download_dir() -> PathBuf {
    dirs::picture_dir()
        .unwrap_or_else(|| dirs::home_dir().unwrap_or_else(|| PathBuf::from(".")))
        .join("Wallpapers")
        .join(APP_NAME)
}

pub fn thumbnails_cache_dir() -> PathBuf {
    AppConfig::cache_dir().join("wallhaven-thumbs")
}

pub fn previews_cache_dir() -> PathBuf {
    AppConfig::cache_dir().join("wallhaven-previews")
}

fn wallpaper_extension(wp: &WallhavenWallpaper) -> &str {
    wp.path
        .rsplit('.')
        .next()
        .filter(|e| e.len() <= 5 && e.chars().all(|c| c.is_ascii_alphanumeric()))
        .unwrap_or("jpg")
}

/// Returns the cached thumbnail path if already present on disk.
pub fn cached_thumbnail_path(wp: &WallhavenWallpaper) -> Option<PathBuf> {
    let p = thumbnails_cache_dir().join(format!("{}.jpg", wp.id));
    if p.exists() && fs::metadata(&p).map(|m| m.len() > 256).unwrap_or(false) {
        Some(p)
    } else {
        None
    }
}

/// Returns an already-downloaded full-resolution wallpaper (from permanent folder or preview cache).
pub fn cached_full_path(wp: &WallhavenWallpaper) -> Option<PathBuf> {
    let fname = format!("wallhaven-{}.{}", wp.id, wallpaper_extension(wp));
    for dir in [wallpapers_download_dir(), previews_cache_dir()] {
        let p = dir.join(&fname);
        if p.exists() && fs::metadata(&p).map(|m| m.len() > 1024).unwrap_or(false) {
            return Some(p);
        }
    }
    None
}

/// Downloads and caches a compact Wallhaven thumbnail locally (prefers 300x200 `small` to save RAM/bandwidth).
pub fn download_thumbnail(wp: &WallhavenWallpaper) -> Result<PathBuf> {
    let dir = thumbnails_cache_dir();
    fs::create_dir_all(&dir)?;
    let dest = dir.join(format!("{}.jpg", wp.id));
    if dest.exists() && fs::metadata(&dest).map(|m| m.len() > 256).unwrap_or(false) {
        return Ok(dest);
    }

    let url = if !wp.thumbs.small.is_empty() {
        &wp.thumbs.small
    } else {
        &wp.thumbs.large
    };
    download_file_to(url, &dest)?;
    Ok(dest)
}

/// Downloads a full-resolution wallpaper into the bounded preview cache (reusing any permanent
/// download if it already exists, and pruning older cached previews beyond 12 files).
pub fn download_preview(wp: &WallhavenWallpaper) -> Result<PathBuf> {
    if let Some(existing) = cached_full_path(wp) {
        return Ok(existing);
    }
    let dir = previews_cache_dir();
    fs::create_dir_all(&dir)?;
    let dest = dir.join(format!("wallhaven-{}.{}", wp.id, wallpaper_extension(wp)));
    download_file_to(&wp.path, &dest)?;
    prune_preview_cache(&dir, 12);
    Ok(dest)
}

fn prune_preview_cache(dir: &PathBuf, max_files: usize) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<(PathBuf, std::time::SystemTime)> = entries
        .flatten()
        .filter_map(|e| {
            let meta = e.metadata().ok()?;
            if !meta.is_file() {
                return None;
            }
            let modified = meta
                .modified()
                .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
            Some((e.path(), modified))
        })
        .collect();
    if files.len() <= max_files {
        return;
    }
    files.sort_by_key(|(_, t)| *t);
    let remove_count = files.len() - max_files;
    for (path, _) in files.into_iter().take(remove_count) {
        let _ = fs::remove_file(path);
    }
}

/// Downloads the full-resolution Wallhaven wallpaper to `~/Pictures/Wallpapers/Kroma/`.
/// Reuses an already-cached preview copy when available to avoid downloading twice.
pub fn download_wallpaper(wp: &WallhavenWallpaper) -> Result<PathBuf> {
    let dir = wallpapers_download_dir();
    fs::create_dir_all(&dir)?;

    let fname = format!("wallhaven-{}.{}", wp.id, wallpaper_extension(wp));
    let dest = dir.join(&fname);

    if dest.exists() && fs::metadata(&dest).map(|m| m.len() > 1024).unwrap_or(false) {
        return Ok(dest);
    }

    let cached_preview = previews_cache_dir().join(&fname);
    if cached_preview.exists()
        && fs::metadata(&cached_preview)
            .map(|m| m.len() > 1024)
            .unwrap_or(false)
    {
        if fs::copy(&cached_preview, &dest).is_ok() {
            return Ok(dest);
        }
    }

    download_file_to(&wp.path, &dest)?;
    Ok(dest)
}

fn download_file_to(url: &str, dest: &PathBuf) -> Result<()> {
    let resp = shared_http_agent()
        .get(url)
        .call()
        .with_context(|| format!("Failed to download {url}"))?;

    let mut bytes = Vec::new();
    resp.into_reader()
        .take(50 * 1024 * 1024)
        .read_to_end(&mut bytes)?;

    if bytes.is_empty() {
        return Err(anyhow!("Downloaded empty file from {url}"));
    }

    let tmp = dest.with_extension("part");
    fs::write(&tmp, &bytes)?;
    fs::rename(&tmp, dest)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_hex_to_closest_wallhaven_palette_color() {
        assert_eq!(closest_wallhaven_color(Rgb::new(0, 0, 0)), "000000");
        assert_eq!(closest_wallhaven_color(Rgb::new(255, 255, 255)), "ffffff");
        let blue = closest_wallhaven_color(Rgb::from_hex("#3584e4").unwrap());
        assert!(blue == "0066cc" || blue == "0099cc", "got {blue}");
    }
}
