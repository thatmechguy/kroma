use crate::gnome::{install_desktop_integration_for, preferred_exec_path};
use crate::wallhaven::shared_http_agent;
use anyhow::{anyhow, Context, Result};
use serde::Deserialize;
use std::fs;
use std::io::Read;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

pub const GITHUB_REPO: &str = "thatmechguy/kroma";
pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

const LATEST_RELEASE_API: &str = "https://api.github.com/repos/thatmechguy/kroma/releases/latest";

#[derive(Debug, Deserialize)]
struct ReleaseAsset {
    name: String,
    browser_download_url: String,
    #[serde(default)]
    size: u64,
}

#[derive(Debug, Deserialize)]
struct LatestRelease {
    tag_name: String,
    #[serde(default)]
    html_url: String,
    #[serde(default)]
    body: String,
    #[serde(default)]
    assets: Vec<ReleaseAsset>,
}

#[derive(Debug, Clone)]
pub struct UpdateInfo {
    pub current_version: String,
    pub tag_name: String,
    pub has_update: bool,
    pub is_appimage: bool,
    pub asset_name: Option<String>,
    pub asset_url: Option<String>,
    pub asset_size: u64,
    pub release_url: String,
    pub release_notes: String,
}

#[derive(Debug, Clone)]
pub struct UpdateResult {
    pub installed_version: String,
    pub target_path: PathBuf,
}

/// Returns true if Kroma is currently running from an AppImage package.
pub fn is_running_appimage() -> bool {
    std::env::var_os("APPIMAGE")
        .filter(|v| !v.is_empty())
        .is_some()
}

/// Parses a semantic version like `"v0.3.0"` or `"0.2.1-beta"` into `(major, minor, patch)`.
pub fn parse_semver(raw: &str) -> Option<(u64, u64, u64)> {
    let trimmed = raw.trim().trim_start_matches(['v', 'V']);
    let core = trimmed.split(['-', '+']).next()?;
    let mut parts = core.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next().unwrap_or("0").parse().ok()?;
    let patch = parts.next().unwrap_or("0").parse().ok()?;
    Some((major, minor, patch))
}

pub fn is_newer_version(current: &str, latest: &str) -> bool {
    match (parse_semver(current), parse_semver(latest)) {
        (Some(cur), Some(lat)) => lat > cur,
        _ => current.trim_start_matches(['v', 'V']) != latest.trim_start_matches(['v', 'V']),
    }
}

/// Queries GitHub Releases for the latest version and selects the matching asset
/// (`.AppImage` when running as an AppImage, or `x86_64-linux.tar.gz` for native installs).
pub fn check_for_update() -> Result<UpdateInfo> {
    let agent = shared_http_agent();
    let release: LatestRelease = agent
        .get(LATEST_RELEASE_API)
        .set("Accept", "application/vnd.github+json")
        .set("X-GitHub-Api-Version", "2022-11-28")
        .call()
        .context("Failed to contact GitHub Releases API")?
        .into_json()
        .context("Failed to parse GitHub Release JSON")?;

    let is_appimage = is_running_appimage();
    let latest_version = release.tag_name.trim_start_matches(['v', 'V']).to_string();
    let has_update = is_newer_version(CURRENT_VERSION, &latest_version);

    let chosen_asset = if is_appimage {
        release
            .assets
            .iter()
            .find(|a| a.name.ends_with(".AppImage") && a.name.contains("x86_64"))
            .or_else(|| release.assets.iter().find(|a| a.name.ends_with(".AppImage")))
    } else {
        release
            .assets
            .iter()
            .find(|a| a.name.ends_with("x86_64-linux.tar.gz"))
            .or_else(|| release.assets.iter().find(|a| a.name.ends_with(".tar.gz")))
    };

    let release_url = if release.html_url.is_empty() {
        format!("https://github.com/{GITHUB_REPO}/releases/tag/{}", release.tag_name)
    } else {
        release.html_url
    };

    Ok(UpdateInfo {
        current_version: CURRENT_VERSION.to_string(),
        tag_name: release.tag_name,
        has_update,
        is_appimage,
        asset_name: chosen_asset.map(|a| a.name.clone()),
        asset_url: chosen_asset.map(|a| a.browser_download_url.clone()),
        asset_size: chosen_asset.map(|a| a.size).unwrap_or(0),
        release_url,
        release_notes: release.body.trim().to_string(),
    })
}

/// Downloads and atomically installs the latest release matching the current install format
/// (replaces `$APPIMAGE` in place, or extracts & replaces the native `kroma` executable).
pub fn perform_update(info: &UpdateInfo) -> Result<UpdateResult> {
    let url = info
        .asset_url
        .as_deref()
        .ok_or_else(|| {
            anyhow!(
                "Release {} does not contain a matching {} asset yet",
                info.tag_name,
                if info.is_appimage {
                    "AppImage"
                } else {
                    "Linux x86_64 tarball"
                }
            )
        })?;

    let target_path = if info.is_appimage {
        let appimage_path = std::env::var_os("APPIMAGE")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .ok_or_else(|| anyhow!("APPIMAGE environment variable is not set"))?;
        update_appimage_in_place(url, &appimage_path)?;
        appimage_path
    } else {
        update_native_binary(url)?
    };

    // Refresh desktop entry + icons to point at the updated binary/AppImage
    let _ = install_desktop_integration_for(&target_path);

    // Restart running background watcher service so it picks up the new version
    let _ = Command::new("systemctl")
        .args(["--user", "try-restart", "kroma-watcher.service"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();

    Ok(UpdateResult {
        installed_version: info.tag_name.clone(),
        target_path,
    })
}

/// Spawns the newly updated executable (or AppImage) detached so the caller can exit cleanly.
pub fn relaunch_binary(path: &Path) -> Result<()> {
    Command::new(path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .with_context(|| format!("Failed to launch updated binary '{}'", path.display()))?;
    Ok(())
}

fn update_appimage_in_place(url: &str, appimage_path: &Path) -> Result<()> {
    let parent = appimage_path
        .parent()
        .ok_or_else(|| anyhow!("Invalid AppImage path '{}'", appimage_path.display()))?;
    let tmp_path = parent.join(format!(
        ".kroma-update-{}.AppImage.part",
        std::process::id()
    ));

    download_to_file(url, &tmp_path, 150 * 1024 * 1024)?;
    set_executable(&tmp_path)?;

    if fs::rename(&tmp_path, appimage_path).is_err() {
        fs::copy(&tmp_path, appimage_path)
            .with_context(|| format!("Failed to overwrite '{}'", appimage_path.display()))?;
        set_executable(appimage_path)?;
        let _ = fs::remove_file(&tmp_path);
    }
    Ok(())
}

fn update_native_binary(url: &str) -> Result<PathBuf> {
    let work_dir = std::env::temp_dir().join(format!("kroma-update-{}", std::process::id()));
    let _ = fs::remove_dir_all(&work_dir);
    fs::create_dir_all(&work_dir)?;

    let archive_path = work_dir.join("kroma-release.tar.gz");
    download_to_file(url, &archive_path, 100 * 1024 * 1024)?;

    let extract_dir = work_dir.join("extracted");
    fs::create_dir_all(&extract_dir)?;

    let status = Command::new("tar")
        .args([
            "-xzf",
            &archive_path.to_string_lossy(),
            "-C",
            &extract_dir.to_string_lossy(),
        ])
        .status()
        .context("Failed to execute 'tar' to extract release archive")?;
    if !status.success() {
        let _ = fs::remove_dir_all(&work_dir);
        return Err(anyhow!("Failed to extract downloaded release archive"));
    }

    let extracted_bin = find_extracted_kroma_binary(&extract_dir).ok_or_else(|| {
        let _ = fs::remove_dir_all(&work_dir);
        anyhow!("Downloaded release archive did not contain a 'kroma' executable")
    })?;
    set_executable(&extracted_bin)?;

    // Prefer replacing the currently running executable if its directory is writable;
    // otherwise install into ~/.local/bin/kroma.
    let current = preferred_exec_path()?;
    let target = if is_dir_writable(current.parent()) {
        current
    } else {
        let local_bin = dirs::home_dir()
            .ok_or_else(|| anyhow!("Could not locate home directory"))?
            .join(".local/bin");
        fs::create_dir_all(&local_bin)?;
        local_bin.join("kroma")
    };

    let target_dir = target
        .parent()
        .ok_or_else(|| anyhow!("Invalid target binary path '{}'", target.display()))?;
    fs::create_dir_all(target_dir)?;

    let staged = target_dir.join(format!(".kroma-new-{}", std::process::id()));
    fs::copy(&extracted_bin, &staged)
        .with_context(|| format!("Failed to stage binary into '{}'", staged.display()))?;
    set_executable(&staged)?;

    // On Linux, atomic rename over a running executable avoids ETXTBSY
    fs::rename(&staged, &target)
        .with_context(|| format!("Failed to replace '{}'", target.display()))?;

    let _ = fs::remove_dir_all(&work_dir);
    Ok(target)
}

fn find_extracted_kroma_binary(dir: &Path) -> Option<PathBuf> {
    let direct = dir.join("kroma");
    if direct.is_file() {
        return Some(direct);
    }
    let entries = fs::read_dir(dir).ok()?;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            let candidate = path.join("kroma");
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

fn is_dir_writable(dir: Option<&Path>) -> bool {
    let Some(d) = dir else {
        return false;
    };
    let probe = d.join(format!(".kroma-write-probe-{}", std::process::id()));
    if fs::write(&probe, b"").is_ok() {
        let _ = fs::remove_file(&probe);
        true
    } else {
        false
    }
}

fn set_executable(path: &Path) -> Result<()> {
    let mut perms = fs::metadata(path)?.permissions();
    perms.set_mode(0o755);
    fs::set_permissions(path, perms)?;
    Ok(())
}

fn download_to_file(url: &str, dest: &Path, max_bytes: u64) -> Result<()> {
    let resp = shared_http_agent()
        .get(url)
        .call()
        .with_context(|| format!("Failed to download {url}"))?;

    let mut bytes = Vec::new();
    resp.into_reader()
        .take(max_bytes)
        .read_to_end(&mut bytes)
        .with_context(|| format!("Failed reading response body from {url}"))?;

    if bytes.is_empty() {
        return Err(anyhow!("Downloaded empty file from {url}"));
    }

    fs::write(dest, &bytes)
        .with_context(|| format!("Failed to write '{}'", dest.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_semver_tags_accurately() {
        assert_eq!(parse_semver("v0.3.0"), Some((0, 3, 0)));
        assert_eq!(parse_semver("1.2.10-rc1"), Some((1, 2, 10)));
        assert!(is_newer_version("0.2.1", "v0.3.0"));
        assert!(is_newer_version("0.2.1", "0.2.2"));
        assert!(!is_newer_version("0.3.0", "v0.3.0"));
        assert!(!is_newer_version("0.3.0", "v0.2.9"));
    }
}
