use crate::color::{OkLch, Rgb};
use crate::config::{AppConfig, ThemeVariant};
use crate::palette::{ColorRoles, Palette};
use anyhow::{Context, Result};
use flate2::read::GzDecoder;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::io::Read;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

const OFFICIAL_TEMPLATES_GZ: &[u8] = include_bytes!("../assets/templates/official.json.gz");
const COMMUNITY_TEMPLATES_GZ: &[u8] = include_bytes!("../assets/templates/community.json.gz");

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TemplateSource {
    Official,
    Community,
}

impl TemplateSource {
    pub fn label(self) -> &'static str {
        match self {
            Self::Official => "Official",
            Self::Community => "Community",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TemplateFile {
    pub key: String,
    pub filename: String,
    pub content: String,
    pub output_paths: Vec<String>,
    pub output_path_dynamic: Option<String>,
    pub post_hook: Option<String>,
    pub undo_hook: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppTemplate {
    pub id: String,
    pub name: String,
    pub category: String,
    pub source: TemplateSource,
    pub description: String,
    pub documentation_url: Option<String>,
    pub script_subdir: String,
    pub files: Vec<TemplateFile>,
    pub scripts: BTreeMap<String, String>,
}

impl AppTemplate {
    pub fn category_label(&self) -> &'static str {
        match self.category.as_str() {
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
        }
    }

    pub fn primary_output_preview(&self) -> String {
        for f in &self.files {
            if let Some(p) = f.output_paths.first() {
                return p.clone();
            }
            if f.output_path_dynamic.is_some() {
                return "(dynamic path)".to_string();
            }
        }
        "(script-managed)".to_string()
    }
}

pub struct TemplateRegistry {
    templates: Vec<AppTemplate>,
}

impl TemplateRegistry {
    /// Returns the process-wide cached `TemplateRegistry` (decompressed lazily at most once).
    pub fn global() -> &'static Self {
        static REG: OnceLock<TemplateRegistry> = OnceLock::new();
        REG.get_or_init(Self::load_all)
    }

    pub fn load_all() -> Self {
        let mut templates = Vec::new();
        if let Ok(official) = decode_gz_json::<Vec<AppTemplate>>(OFFICIAL_TEMPLATES_GZ) {
            templates.extend(official);
        }
        // Built-in GNOME-native Ptyxis & GNOME Shell templates
        if !templates.iter().any(|t| t.id == "ptyxis") {
            templates.push(builtin_ptyxis_template());
        }
        if !templates.iter().any(|t| t.id == "gnome-shell") {
            templates.push(builtin_gnome_shell_template());
        }
        if let Ok(community) = decode_gz_json::<Vec<AppTemplate>>(COMMUNITY_TEMPLATES_GZ) {
            templates.extend(community);
        }
        templates.sort_by(|a, b| {
            source_rank(a.source)
                .cmp(&source_rank(b.source))
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        });
        Self { templates }
    }

    pub fn all(&self) -> &[AppTemplate] {
        &self.templates
    }

    pub fn find(&self, id_or_name: &str) -> Option<&AppTemplate> {
        let q = id_or_name.trim().to_lowercase();
        self.templates
            .iter()
            .find(|t| t.id.to_lowercase() == q || t.name.to_lowercase() == q)
    }

    pub fn counts(&self) -> (usize, usize) {
        let official = self
            .templates
            .iter()
            .filter(|t| t.source == TemplateSource::Official)
            .count();
        let community = self
            .templates
            .iter()
            .filter(|t| t.source == TemplateSource::Community)
            .count();
        (official, community)
    }

    pub fn categories(&self) -> Vec<String> {
        let mut cats: Vec<String> = self
            .templates
            .iter()
            .map(|t| t.category.clone())
            .collect();
        cats.sort();
        cats.dedup();
        cats
    }
}

fn source_rank(s: TemplateSource) -> u8 {
    match s {
        TemplateSource::Official => 0,
        TemplateSource::Community => 1,
    }
}

fn builtin_gnome_shell_template() -> AppTemplate {
    AppTemplate {
        id: "gnome-shell".to_string(),
        name: "GNOME Shell".to_string(),
        category: "system".to_string(),
        source: TemplateSource::Official,
        description: "GNOME Shell top panel, Quick Settings, calendar, notifications, dash, overview & dialogs (Kroma user theme)"
            .to_string(),
        documentation_url: None,
        script_subdir: "gnome-shell".to_string(),
        files: vec![TemplateFile {
            key: "gnome-shell".to_string(),
            filename: "gnome-shell.css".to_string(),
            content: String::new(),
            output_paths: vec![
                "$XDG_DATA_HOME/themes/Kroma/gnome-shell/gnome-shell.css".to_string(),
            ],
            output_path_dynamic: None,
            post_hook: None,
            undo_hook: None,
        }],
        scripts: BTreeMap::new(),
    }
}

fn builtin_ptyxis_template() -> AppTemplate {
    let palette_tpl = r#"[Palette]
Name=Kroma
Primary=true

[Dark]
Foreground={{ colors.terminal_foreground.dark.hex }}
Background={{ colors.terminal_background.dark.hex }}
TitlebarBackground={{ colors.surface_container.dark.hex }}
TitlebarForeground={{ colors.on_surface.dark.hex }}
Cursor={{ colors.terminal_cursor.dark.hex }}
Color0={{ colors.terminal_normal_black.dark.hex }}
Color1={{ colors.terminal_normal_red.dark.hex }}
Color2={{ colors.terminal_normal_green.dark.hex }}
Color3={{ colors.terminal_normal_yellow.dark.hex }}
Color4={{ colors.terminal_normal_blue.dark.hex }}
Color5={{ colors.terminal_normal_magenta.dark.hex }}
Color6={{ colors.terminal_normal_cyan.dark.hex }}
Color7={{ colors.terminal_normal_white.dark.hex }}
Color8={{ colors.terminal_bright_black.dark.hex }}
Color9={{ colors.terminal_bright_red.dark.hex }}
Color10={{ colors.terminal_bright_green.dark.hex }}
Color11={{ colors.terminal_bright_yellow.dark.hex }}
Color12={{ colors.terminal_bright_blue.dark.hex }}
Color13={{ colors.terminal_bright_magenta.dark.hex }}
Color14={{ colors.terminal_bright_cyan.dark.hex }}
Color15={{ colors.terminal_bright_white.dark.hex }}

[Light]
Foreground={{ colors.terminal_foreground.light.hex }}
Background={{ colors.terminal_background.light.hex }}
TitlebarBackground={{ colors.surface_container.light.hex }}
TitlebarForeground={{ colors.on_surface.light.hex }}
Cursor={{ colors.terminal_cursor.light.hex }}
Color0={{ colors.terminal_normal_black.light.hex }}
Color1={{ colors.terminal_normal_red.light.hex }}
Color2={{ colors.terminal_normal_green.light.hex }}
Color3={{ colors.terminal_normal_yellow.light.hex }}
Color4={{ colors.terminal_normal_blue.light.hex }}
Color5={{ colors.terminal_normal_magenta.light.hex }}
Color6={{ colors.terminal_normal_cyan.light.hex }}
Color7={{ colors.terminal_normal_white.light.hex }}
Color8={{ colors.terminal_bright_black.light.hex }}
Color9={{ colors.terminal_bright_red.light.hex }}
Color10={{ colors.terminal_bright_green.light.hex }}
Color11={{ colors.terminal_bright_yellow.light.hex }}
Color12={{ colors.terminal_bright_blue.light.hex }}
Color13={{ colors.terminal_bright_magenta.light.hex }}
Color14={{ colors.terminal_bright_cyan.light.hex }}
Color15={{ colors.terminal_bright_white.light.hex }}
"#;

    let apply_sh = r#"#!/usr/bin/env bash
set -euo pipefail

mode="${1:-dark}"
src="${XDG_DATA_HOME:-$HOME/.local/share}/org.gnome.Ptyxis/palettes/kroma.palette"

# Mirror palette to Flatpak Ptyxis if installed
for fp_id in app.devsuite.Ptyxis org.gnome.Ptyxis; do
    fp_base="$HOME/.var/app/$fp_id/data/org.gnome.Ptyxis"
    if [ -d "$HOME/.var/app/$fp_id" ]; then
        mkdir -p "$fp_base/palettes"
        cp -f "$src" "$fp_base/palettes/kroma.palette"
    fi
done

if command -v gsettings >/dev/null 2>&1 && gsettings list-schemas | grep -qx "org.gnome.Ptyxis"; then
    gsettings set org.gnome.Ptyxis interface-style "$mode" || true

    uuids="$(gsettings get org.gnome.Ptyxis profile-uuids | tr -d "[]' " | tr ',' ' ')"
    def_uuid="$(gsettings get org.gnome.Ptyxis default-profile-uuid | tr -d "'")"
    if [ -n "$def_uuid" ]; then
        uuids="$def_uuid $uuids"
    fi

    for uuid in $(printf '%s\n' $uuids | sort -u); do
        [ -z "$uuid" ] && continue
        schema="org.gnome.Ptyxis.Profile:/org/gnome/Ptyxis/Profiles/$uuid/"
        gsettings set "$schema" palette "gnome" 2>/dev/null || true
        gsettings set "$schema" palette "kroma" 2>/dev/null || true
    done
fi
"#;

    let undo_sh = r#"#!/usr/bin/env bash
set -euo pipefail

rm -f "${XDG_DATA_HOME:-$HOME/.local/share}/org.gnome.Ptyxis/palettes/kroma.palette"
for fp_id in app.devsuite.Ptyxis org.gnome.Ptyxis; do
    rm -f "$HOME/.var/app/$fp_id/data/org.gnome.Ptyxis/palettes/kroma.palette"
done

if command -v gsettings >/dev/null 2>&1 && gsettings list-schemas | grep -qx "org.gnome.Ptyxis"; then
    def_uuid="$(gsettings get org.gnome.Ptyxis default-profile-uuid | tr -d "'")"
    if [ -n "$def_uuid" ]; then
        gsettings set "org.gnome.Ptyxis.Profile:/org/gnome/Ptyxis/Profiles/$def_uuid/" palette "gnome" 2>/dev/null || true
    fi
fi
"#;

    let mut scripts = BTreeMap::new();
    scripts.insert("apply.sh".to_string(), apply_sh.to_string());
    scripts.insert("undo.sh".to_string(), undo_sh.to_string());

    AppTemplate {
        id: "ptyxis".to_string(),
        name: "Ptyxis".to_string(),
        category: "terminal".to_string(),
        source: TemplateSource::Official,
        description: "GNOME Ptyxis terminal palette (kroma.palette: Dark + Light, Titlebar & 16 ANSI colors)".to_string(),
        documentation_url: None,
        script_subdir: "ptyxis".to_string(),
        files: vec![TemplateFile {
            key: "ptyxis".to_string(),
            filename: "kroma.palette".to_string(),
            content: palette_tpl.to_string(),
            output_paths: vec![
                "$XDG_DATA_HOME/org.gnome.Ptyxis/palettes/kroma.palette".to_string(),
            ],
            output_path_dynamic: None,
            post_hook: Some("bash '{{ config_dir }}/ptyxis/apply.sh' {{ mode }}".to_string()),
            undo_hook: Some("bash '{{ config_dir }}/ptyxis/undo.sh'".to_string()),
        }],
        scripts,
    }
}

fn decode_gz_json<T: for<'de> Deserialize<'de>>(bytes: &[u8]) -> Result<T> {
    let mut decoder = GzDecoder::new(bytes);
    let mut s = String::new();
    decoder.read_to_string(&mut s)?;
    Ok(serde_json::from_str(&s)?)
}

#[derive(Debug, Clone)]
pub struct TemplateApplyReport {
    pub applied: Vec<String>,
    pub errors: Vec<(String, String)>,
}

/// Applies all enabled official & community Noctalia application templates (excluding `gtk4`/`gtk3`,
/// which are handled directly by `gnome::apply_palette` with full GNOME integration).
pub fn apply_enabled_templates(
    registry: &TemplateRegistry,
    palette: &Palette,
    variant: ThemeVariant,
    wallpaper_path: Option<&Path>,
    config: &AppConfig,
) -> TemplateApplyReport {
    let mut applied = Vec::new();
    let mut errors = Vec::new();
    let ctx = RenderContext::new(palette, variant, wallpaper_path);

    for tpl in registry.all() {
        // gtk4, gtk3, and gnome-shell are natively managed by gnome::apply_palette
        if matches!(tpl.id.as_str(), "gtk4" | "gtk3" | "gnome-shell") {
            continue;
        }
        if !config.is_template_enabled(&tpl.id) {
            continue;
        }
        match apply_single_template(tpl, &ctx, config.run_template_hooks) {
            Ok(()) => applied.push(tpl.name.clone()),
            Err(e) => errors.push((tpl.name.clone(), e.to_string())),
        }
    }

    TemplateApplyReport { applied, errors }
}

fn applied_manifest_path(data_dir: &Path, tpl_id: &str) -> PathBuf {
    data_dir
        .join("applied_files")
        .join(format!("{tpl_id}.json"))
}

fn load_applied_manifest(data_dir: &Path, tpl_id: &str) -> Vec<PathBuf> {
    let p = applied_manifest_path(data_dir, tpl_id);
    fs::read_to_string(&p)
        .ok()
        .and_then(|s| serde_json::from_str::<Vec<String>>(&s).ok())
        .map(|list| list.into_iter().map(PathBuf::from).collect())
        .unwrap_or_default()
}

fn save_applied_manifest(data_dir: &Path, tpl_id: &str, paths: &[PathBuf]) {
    let p = applied_manifest_path(data_dir, tpl_id);
    if let Some(parent) = p.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let list: Vec<String> = paths
        .iter()
        .map(|pb| pb.to_string_lossy().into_owned())
        .collect();
    if let Ok(json) = serde_json::to_string_pretty(&list) {
        let _ = fs::write(&p, json);
    }
}

fn clear_applied_manifest(data_dir: &Path, tpl_id: &str) {
    let p = applied_manifest_path(data_dir, tpl_id);
    if p.exists() {
        let _ = fs::remove_file(&p);
    }
}

fn resolve_file_output_paths(
    file: &TemplateFile,
    script_root: &Path,
    config_dir_for_hooks: &str,
    ctx: Option<&RenderContext>,
) -> Vec<PathBuf> {
    let mut target_paths: Vec<PathBuf> = file
        .output_paths
        .iter()
        .map(|p| expand_env_path_with_base(p, script_root))
        .collect();

    if target_paths.is_empty() {
        if let Some(dyn_cmd) = &file.output_path_dynamic {
            let cmd_str = match ctx {
                Some(c) => c.render(dyn_cmd, config_dir_for_hooks),
                None => dyn_cmd
                    .replace("{{ config_dir }}", config_dir_for_hooks)
                    .replace("{{config_dir}}", config_dir_for_hooks),
            };
            if let Ok(out) = Command::new("bash")
                .arg("-c")
                .arg(&cmd_str)
                .current_dir(script_root)
                .output()
            {
                if out.status.success() {
                    for line in String::from_utf8_lossy(&out.stdout).lines() {
                        let trimmed = line.trim();
                        if !trimmed.is_empty() {
                            target_paths.push(expand_env_path_with_base(trimmed, script_root));
                        }
                    }
                }
            }
        }
    }

    target_paths
}

/// Applies a single official or community Noctalia template immediately.
pub fn apply_single_template(
    tpl: &AppTemplate,
    ctx: &RenderContext,
    run_hooks: bool,
) -> Result<()> {
    apply_single_template_with_data_dir(tpl, ctx, run_hooks, &AppConfig::data_dir())
}

fn apply_single_template_with_data_dir(
    tpl: &AppTemplate,
    ctx: &RenderContext,
    run_hooks: bool,
    data_dir: &Path,
) -> Result<()> {
    let script_root = ensure_template_scripts_in(tpl, data_dir)?;
    let config_dir_for_hooks = match tpl.source {
        TemplateSource::Official => script_root
            .parent()
            .unwrap_or(&script_root)
            .to_string_lossy()
            .into_owned(),
        TemplateSource::Community => script_root.to_string_lossy().into_owned(),
    };

    let mut hooks_to_run: Vec<String> = Vec::new();
    let mut written_paths: Vec<PathBuf> = Vec::new();

    for file in &tpl.files {
        let rendered = ctx.render(&file.content, &config_dir_for_hooks);
        let target_paths =
            resolve_file_output_paths(file, &script_root, &config_dir_for_hooks, Some(ctx));

        for path in target_paths {
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent)
                    .with_context(|| format!("Failed to create directory {}", parent.display()))?;
            }
            fs::write(&path, &rendered)
                .with_context(|| format!("Failed to write {}", path.display()))?;
            if !written_paths.contains(&path) {
                written_paths.push(path);
            }
        }

        if run_hooks {
            if let Some(hook) = &file.post_hook {
                let rendered_hook = ctx.render(hook, &config_dir_for_hooks);
                if !hooks_to_run.contains(&rendered_hook) {
                    hooks_to_run.push(rendered_hook);
                }
            }
        }
    }

    if !written_paths.is_empty() {
        save_applied_manifest(data_dir, &tpl.id, &written_paths);
    }

    if run_hooks {
        for hook_cmd in hooks_to_run {
            let out = Command::new("bash")
                .arg("-c")
                .arg(&hook_cmd)
                .current_dir(&script_root)
                .output();
            if let Ok(o) = out {
                if !o.status.success() {
                    let err_msg = String::from_utf8_lossy(&o.stderr).trim().to_string();
                    if !err_msg.is_empty() {
                        eprintln!("[xone] Template '{}' hook warning: {err_msg}", tpl.id);
                    }
                }
            }
        }

        // Refresh icon caches and desktop icon-theme across GNOME, KDE, XFCE, Cinnamon, MATE, and GTK WMs
        if matches!(
            tpl.id.as_str(),
            "papirus-icons" | "whitesur-icons" | "gruvbox-plus-icons"
        ) {
            refresh_icon_theme_live();
        }
    }

    Ok(())
}

/// Runs undo hooks, removes all generated theme files from app folders, prunes empty Kroma-owned
/// theme subdirectories, and cleans dangling Kroma config references when disabling a template.
/// Returns the number of theme files/directories removed.
pub fn undo_template(tpl: &AppTemplate) -> Result<usize> {
    undo_template_with_data_dir(tpl, &AppConfig::data_dir())
}

fn undo_template_with_data_dir(tpl: &AppTemplate, data_dir: &Path) -> Result<usize> {
    match tpl.id.as_str() {
        "gnome-shell" => {
            clear_applied_manifest(data_dir, &tpl.id);
            return Ok(crate::gnome::disable_gnome_shell_theme());
        }
        "gtk4" => {
            clear_applied_manifest(data_dir, &tpl.id);
            return Ok(crate::gnome::reset_gtk_theme_dir("gtk-4.0"));
        }
        "gtk3" => {
            clear_applied_manifest(data_dir, &tpl.id);
            return Ok(crate::gnome::reset_gtk_theme_dir("gtk-3.0"));
        }
        _ => {}
    }

    let script_root = ensure_template_scripts_in(tpl, data_dir)?;
    let config_dir_for_hooks = match tpl.source {
        TemplateSource::Official => script_root
            .parent()
            .unwrap_or(&script_root)
            .to_string_lossy()
            .into_owned(),
        TemplateSource::Community => script_root.to_string_lossy().into_owned(),
    };

    // 1. Gather every generated theme file path (recorded manifest + static + dynamic outputs)
    let mut candidate_paths: Vec<PathBuf> = Vec::new();
    let mut push_unique = |p: PathBuf| {
        if !candidate_paths.contains(&p) {
            candidate_paths.push(p);
        }
    };

    for p in load_applied_manifest(data_dir, &tpl.id) {
        push_unique(p);
    }
    for file in &tpl.files {
        for p in resolve_file_output_paths(file, &script_root, &config_dir_for_hooks, None) {
            push_unique(p);
        }
    }

    let existed_before: HashSet<PathBuf> = candidate_paths
        .iter()
        .filter(|p| path_exists_or_symlink(p) && !p.is_dir())
        .cloned()
        .collect();

    // 2. Run deduplicated undo hooks first (so scripts can cleanly un-register config lines & reload apps)
    let mut ran_hooks: Vec<String> = Vec::new();
    for file in &tpl.files {
        if let Some(undo) = &file.undo_hook {
            let cmd = undo
                .replace("{{ config_dir }}", &config_dir_for_hooks)
                .replace("{{config_dir}}", &config_dir_for_hooks);
            if !ran_hooks.contains(&cmd) {
                ran_hooks.push(cmd.clone());
                let _ = Command::new("bash")
                    .arg("-c")
                    .arg(&cmd)
                    .current_dir(&script_root)
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .status();
            }
        }
    }

    // 3. Remove any generated theme files still present in app folders and prune empty Kroma subdirs
    let mut removed_count = 0usize;
    for path in &candidate_paths {
        if path_exists_or_symlink(path) && !path.is_dir() {
            if fs::remove_file(path).is_ok() {
                removed_count += 1;
            }
        } else if existed_before.contains(path) {
            // Undo hook already removed this file cleanly
            removed_count += 1;
        }
        prune_empty_kroma_dirs(path, data_dir);
    }

    // 4. Clean up dangling Kroma config references for community apps without an undo_hook
    if ran_hooks.is_empty() {
        cleanup_community_config_refs(&tpl.id);
    }

    clear_applied_manifest(data_dir, &tpl.id);
    Ok(removed_count)
}

fn path_exists_or_symlink(path: &Path) -> bool {
    path.exists() || path.symlink_metadata().is_ok()
}

fn is_kroma_owned_dir_name(name: &str) -> bool {
    let low = name.to_lowercase();
    low.contains("kroma")
        || low == "matugen"
        || low == "brave-theme"
        || low == "brave-origin-theme"
        || low == "libreoffice-theme-staging"
}

/// Removes up to 3 levels of now-empty Kroma-owned directories above a deleted theme file
/// (e.g. `yazi/flavors/kroma.yazi`, `walker/themes/kroma`, `Mailspring/packages/kroma/styles`).
/// Never removes non-empty directories, app config/themes folders, or Kroma's own data root.
fn prune_empty_kroma_dirs(file_path: &Path, kroma_data_root: &Path) {
    let protected: Vec<PathBuf> = [
        dirs::home_dir(),
        dirs::config_dir(),
        dirs::data_local_dir(),
        dirs::cache_dir(),
        dirs::state_dir(),
        Some(kroma_data_root.to_path_buf()),
    ]
    .into_iter()
    .flatten()
    .collect();

    let mut cur = file_path.parent().map(Path::to_path_buf);
    for _ in 0..3 {
        let Some(dir) = cur else { break };
        if protected.iter().any(|p| p == &dir) {
            break;
        }
        let dir_name = dir
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or_default();
        let parent_name = dir
            .parent()
            .and_then(|p| p.file_name())
            .and_then(|s| s.to_str())
            .unwrap_or_default();

        if !is_kroma_owned_dir_name(dir_name) && !is_kroma_owned_dir_name(parent_name) {
            break;
        }
        // fs::remove_dir only succeeds when the directory is completely empty
        if fs::remove_dir(&dir).is_err() {
            break;
        }
        cur = dir.parent().map(Path::to_path_buf);
    }
}

/// Removes matching lines from a text config file, writing back only if changed.
fn remove_lines_from_file<F>(path: &Path, should_remove: F) -> bool
where
    F: Fn(&str) -> bool,
{
    let Ok(content) = fs::read_to_string(path) else {
        return false;
    };
    let mut changed = false;
    let kept: Vec<&str> = content
        .lines()
        .filter(|line| {
            if should_remove(line) {
                changed = true;
                false
            } else {
                true
            }
        })
        .collect();
    if changed {
        let updated = if kept.is_empty() {
            String::new()
        } else {
            format!("{}\n", kept.join("\n"))
        };
        let _ = fs::write(path, updated);
    }
    changed
}

/// Cleans dangling Kroma theme references in app configs for community templates that ship without
/// an `undo_hook`, so removing the theme file never leaves apps pointing to a missing theme.
fn cleanup_community_config_refs(tpl_id: &str) {
    let cfg = dirs::config_dir().unwrap_or_else(|| PathBuf::from("/tmp"));
    let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("/tmp"));

    match tpl_id {
        "bat" => {
            let bat_cfg = cfg.join("bat/config");
            let changed = remove_lines_from_file(&bat_cfg, |l| l.trim() == "--theme=kroma");
            if changed {
                for bin in ["bat", "batcat"] {
                    if crate::desktop::has_bin(bin) {
                        let _ = Command::new(bin)
                            .args(["cache", "--build"])
                            .stdout(std::process::Stdio::null())
                            .stderr(std::process::Stdio::null())
                            .status();
                        break;
                    }
                }
            }
        }
        "fuzzel" => {
            remove_lines_from_file(&cfg.join("fuzzel/fuzzel.ini"), |l| {
                let t = l.trim();
                t.starts_with("include=") && t.contains("kroma")
            });
        }
        "tmux" => {
            for p in [
                home.join(".tmux.conf"),
                cfg.join("tmux/tmux.conf"),
                home.join(".config/tmux/tmux.conf"),
            ] {
                remove_lines_from_file(&p, |l| {
                    let t = l.trim();
                    (t.starts_with("source ") || t.starts_with("source-file "))
                        && t.contains("tmux/themes/kroma.conf")
                });
            }
        }
        "sioyek" => {
            remove_lines_from_file(&cfg.join("sioyek/prefs_user.config"), |l| {
                let t = l.trim();
                t.starts_with("source ") && t.contains("sioyek/themes/kroma.config")
            });
        }
        "yazi" => {
            remove_lines_from_file(&cfg.join("yazi/theme.toml"), |l| {
                let t = l.trim();
                t == r#"dark = "kroma""# || t == r#"light = "kroma""#
            });
        }
        "walker" => {
            remove_lines_from_file(&cfg.join("walker/config.toml"), |l| {
                let t = l.trim();
                t == r#"theme = "kroma""# || t == r#"theme="kroma""#
            });
        }
        "halloy" => {
            remove_lines_from_file(&cfg.join("halloy/config.toml"), |l| {
                let t = l.trim();
                t.starts_with("theme") && t.contains(r#""kroma""#)
            });
        }
        "superfile" => {
            remove_lines_from_file(&cfg.join("superfile/config.toml"), |l| {
                let t = l.trim();
                t == r#"theme = "kroma""# || t == r#"theme="kroma""#
            });
        }
        "fcitx5" => {
            remove_lines_from_file(&cfg.join("fcitx5/conf/classicui.conf"), |l| {
                let t = l.trim();
                t == "Theme=kroma" || t == "DarkTheme=kroma"
            });
        }
        "thunderbird" => {
            for root in [
                cfg.join("thunderbird"),
                home.join(".thunderbird"),
                home.join(".var/app/org.mozilla.Thunderbird/.thunderbird"),
            ] {
                if let Ok(entries) = fs::read_dir(&root) {
                    for entry in entries.flatten() {
                        let chrome = entry.path().join("chrome/userChrome.css");
                        remove_lines_from_file(&chrome, |l| {
                            l.contains("kroma/thunderbird/kroma.css")
                        });
                    }
                }
            }
        }
        "zen-browser" => {
            for root in [cfg.join("zen"), home.join(".zen")] {
                if let Ok(entries) = fs::read_dir(&root) {
                    for entry in entries.flatten() {
                        let chrome_dir = entry.path().join("chrome");
                        remove_lines_from_file(&chrome_dir.join("userChrome.css"), |l| {
                            l.contains("kroma/zen-browser/zen-userChrome.css")
                        });
                        remove_lines_from_file(&chrome_dir.join("userContent.css"), |l| {
                            l.contains("kroma/zen-browser/zen-userContent.css")
                        });
                    }
                }
            }
        }
        "obsidian" => {
            let obs_json = cfg.join("obsidian/obsidian.json");
            if let Ok(raw) = fs::read_to_string(&obs_json) {
                if let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) {
                    if let Some(vaults) = val.get("vaults").and_then(|v| v.as_object()) {
                        for vault in vaults.values() {
                            if let Some(vpath) = vault.get("path").and_then(|p| p.as_str()) {
                                let app_json = PathBuf::from(vpath).join(".obsidian/appearance.json");
                                if let Ok(araw) = fs::read_to_string(&app_json) {
                                    if let Ok(mut aval) =
                                        serde_json::from_str::<serde_json::Value>(&araw)
                                    {
                                        if let Some(arr) = aval
                                            .get_mut("enabledCssSnippets")
                                            .and_then(|s| s.as_array_mut())
                                        {
                                            let before = arr.len();
                                            arr.retain(|v| v.as_str() != Some("kroma"));
                                            if arr.len() != before {
                                                if let Ok(out) = serde_json::to_string_pretty(&aval)
                                                {
                                                    let _ = fs::write(&app_json, format!("{out}\n"));
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        _ => {}
    }
}

fn ensure_template_scripts_in(tpl: &AppTemplate, data_dir: &Path) -> Result<PathBuf> {
    let base = data_dir
        .join("templates")
        .join(match tpl.source {
            TemplateSource::Official => "official",
            TemplateSource::Community => "community",
        })
        .join(&tpl.script_subdir);

    fs::create_dir_all(&base)?;
    for (filename, content) in &tpl.scripts {
        let dest = base.join(filename);
        let needs_exec = filename.ends_with(".sh")
            || filename.ends_with(".py")
            || content.starts_with("#!");
        if !dest.exists() || fs::read_to_string(&dest).ok().as_deref() != Some(content.as_str()) {
            fs::write(&dest, content)?;
        }
        if needs_exec {
            if let Ok(meta) = fs::metadata(&dest) {
                let mut perms = meta.permissions();
                if perms.mode() & 0o111 == 0 {
                    perms.set_mode(0o755);
                    let _ = fs::set_permissions(&dest, perms);
                }
            }
        }
    }
    Ok(base)
}

fn refresh_icon_theme_live() {
    if let Some(data_dir) = dirs::data_local_dir() {
        let icons_dir = data_dir.join("icons");
        for variant in [
            "Papirus",
            "Papirus-Dark",
            "Papirus-Light",
            "WhiteSur",
            "WhiteSur-dark",
            "WhiteSur-light",
            "Gruvbox-Plus-Dark",
            "Gruvbox-Plus-Light",
        ] {
            let vdir = icons_dir.join(variant);
            if vdir.join("index.theme").exists() {
                for cache_bin in ["gtk4-update-icon-cache", "gtk-update-icon-cache"] {
                    if crate::desktop::has_bin(cache_bin) {
                        let _ = Command::new(cache_bin)
                            .args(["-f", "-t", &vdir.to_string_lossy()])
                            .stdout(std::process::Stdio::null())
                            .stderr(std::process::Stdio::null())
                            .status();
                        break;
                    }
                }
            }
        }
    }

    // Bounce icon-theme via gsettings (GNOME/Portal), Cinnamon, MATE, XFCE, and GTK settings.ini
    if let Ok(out) = Command::new("gsettings")
        .args(["get", "org.gnome.desktop.interface", "icon-theme"])
        .output()
    {
        if out.status.success() {
            let current = String::from_utf8_lossy(&out.stdout)
                .trim()
                .trim_matches('\'')
                .to_string();
            if !current.is_empty() && current != "Adwaita" {
                let _ = Command::new("gsettings")
                    .args(["set", "org.gnome.desktop.interface", "icon-theme", "Adwaita"])
                    .status();
                let _ = Command::new("gsettings")
                    .args(["set", "org.gnome.desktop.interface", "icon-theme", &current])
                    .status();

                // Sync to GTK settings.ini for standalone Wayland/X11 WMs
                if let Some(cfg) = dirs::config_dir() {
                    for sub in ["gtk-3.0/settings.ini", "gtk-4.0/settings.ini"] {
                        let p = cfg.join(sub);
                        if let Ok(existing) = fs::read_to_string(&p) {
                            let mut lines: Vec<String> =
                                existing.lines().map(str::to_string).collect();
                            if !lines.iter().any(|l| l.trim() == "[Settings]") {
                                lines.insert(0, "[Settings]".to_string());
                            }
                            crate::gnome::set_ini_key(&mut lines, "gtk-icon-theme-name", &current);
                            let _ = fs::write(&p, format!("{}\n", lines.join("\n")));
                        }
                    }
                }

                // Sync to XFCE / Cinnamon / MATE if active
                let de = crate::desktop::DesktopEnv::detect();
                match de.kind {
                    crate::desktop::DesktopKind::Xfce => {
                        let _ = Command::new("xfconf-query")
                            .args(["-c", "xsettings", "-p", "/Net/IconThemeName", "-s", &current])
                            .status();
                    }
                    crate::desktop::DesktopKind::Cinnamon => {
                        let _ = Command::new("gsettings")
                            .args(["set", "org.cinnamon.desktop.interface", "icon-theme", &current])
                            .status();
                    }
                    crate::desktop::DesktopKind::Mate => {
                        let _ = Command::new("gsettings")
                            .args(["set", "org.mate.interface", "icon-theme", &current])
                            .status();
                    }
                    _ => {}
                }
            }
        }
    }
}

pub fn expand_env_path_with_base(raw: &str, base_dir: &Path) -> PathBuf {
    let expanded = expand_env_path(raw);
    if expanded.is_relative() {
        base_dir.join(expanded)
    } else {
        expanded
    }
}

pub fn expand_env_path(raw: &str) -> PathBuf {
    let home = dirs::home_dir()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|| "/tmp".to_string());
    let xdg_config = dirs::config_dir()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|| format!("{home}/.config"));
    let xdg_data = dirs::data_local_dir()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|| format!("{home}/.local/share"));
    let xdg_cache = dirs::cache_dir()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|| format!("{home}/.cache"));
    let xdg_state = dirs::state_dir()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|| format!("{home}/.local/state"));

    let mut s = raw.trim().to_string();
    if s.starts_with("~/") {
        s = format!("{home}{}", &s[1..]);
    }
    s = s
        .replace("$XDG_CONFIG_HOME", &xdg_config)
        .replace("${XDG_CONFIG_HOME}", &xdg_config)
        .replace("$XDG_DATA_HOME", &xdg_data)
        .replace("${XDG_DATA_HOME}", &xdg_data)
        .replace("$XDG_CACHE_HOME", &xdg_cache)
        .replace("${XDG_CACHE_HOME}", &xdg_cache)
        .replace("$XDG_STATE_HOME", &xdg_state)
        .replace("${XDG_STATE_HOME}", &xdg_state)
        .replace("$HOME", &home)
        .replace("${HOME}", &home);

    PathBuf::from(s)
}

/// Complete Noctalia 73-token + Material tonal palette renderer.
pub struct RenderContext {
    pub palette_name: String,
    pub mode: ThemeVariant,
    pub image_path: String,
    dark_tokens: HashMap<String, Rgb>,
    light_tokens: HashMap<String, Rgb>,
    tonal_seeds: HashMap<String, OkLch>,
}

impl RenderContext {
    pub fn new(palette: &Palette, mode: ThemeVariant, wallpaper_path: Option<&Path>) -> Self {
        let dark_tokens = expand_tokens(&palette.dark, true);
        let light_tokens = expand_tokens(&palette.light, false);

        let active = palette.roles(mode);
        let mut tonal_seeds = HashMap::new();
        tonal_seeds.insert("primary".into(), active.primary_rgb().to_oklch());
        tonal_seeds.insert("secondary".into(), active.secondary_rgb().to_oklch());
        tonal_seeds.insert("tertiary".into(), active.tertiary_rgb().to_oklch());
        tonal_seeds.insert(
            "error".into(),
            Rgb::from_hex(&active.error)
                .unwrap_or(Rgb::new(237, 130, 150))
                .to_oklch(),
        );
        tonal_seeds.insert("neutral".into(), active.surface_rgb().to_oklch());
        tonal_seeds.insert(
            "neutral_variant".into(),
            active.surface_variant_rgb().to_oklch(),
        );

        Self {
            palette_name: palette.name.clone(),
            mode,
            image_path: wallpaper_path
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_default(),
            dark_tokens,
            light_tokens,
            tonal_seeds,
        }
    }

    pub fn render(&self, template: &str, config_dir: &str) -> String {
        let expanded = self.process_control_blocks(template, config_dir);
        self.substitute_expressions(&expanded, config_dir, None)
    }

    fn default_tokens(&self) -> &HashMap<String, Rgb> {
        match self.mode {
            ThemeVariant::Dark => &self.dark_tokens,
            ThemeVariant::Light => &self.light_tokens,
        }
    }

    fn process_control_blocks(&self, input: &str, config_dir: &str) -> String {
        let mut out = String::with_capacity(input.len());
        let mut rest = input;

        while let Some(start) = rest.find("<*") {
            out.push_str(&rest[..start]);
            let after_start = &rest[start + 2..];
            let Some(end) = after_start.find("*>") else {
                out.push_str(&rest[start..]);
                return out;
            };
            let tag = after_start[..end].trim();
            rest = &after_start[end + 2..];

            if tag.starts_with("if ") {
                let cond_expr = tag.trim_start_matches("if ").trim();
                let cond = self.eval_if_condition(cond_expr);
                if let Some((true_branch, false_branch, after_endif)) = split_if_block(rest) {
                    let chosen = if cond { true_branch } else { false_branch };
                    out.push_str(&self.process_control_blocks(chosen, config_dir));
                    rest = after_endif;
                }
            } else if tag.starts_with("for ") && tag.contains("in colors") {
                if let Some((body, after_endfor)) = split_for_block(rest) {
                    let mut keys: Vec<&String> = self.default_tokens().keys().collect();
                    keys.sort();
                    for key in keys {
                        if let Some(&rgb) = self.default_tokens().get(key) {
                            let rendered_item =
                                self.substitute_expressions(body, config_dir, Some((key, rgb)));
                            out.push_str(&rendered_item);
                        }
                    }
                    rest = after_endfor;
                }
            }
        }
        out.push_str(rest);
        out
    }

    fn eval_if_condition(&self, expr: &str) -> bool {
        let e = expr.trim();
        if e.contains("mode") && e.contains("replace") && e.contains("dark") {
            // `<* if mode | replace: "dark", "" *>` is truthy when mode != dark (i.e. light mode)
            return self.mode == ThemeVariant::Light;
        }
        if e.contains("popup_borders") {
            return true;
        }
        if e == "dark" || e == "is_dark" {
            return self.mode == ThemeVariant::Dark;
        }
        if e == "light" || e == "is_light" {
            return self.mode == ThemeVariant::Light;
        }
        false
    }

    fn substitute_expressions(
        &self,
        input: &str,
        config_dir: &str,
        loop_item: Option<(&str, Rgb)>,
    ) -> String {
        let mut out = String::with_capacity(input.len());
        let mut rest = input;

        while let Some(start) = rest.find("{{") {
            out.push_str(&rest[..start]);
            let after = &rest[start + 2..];
            let Some(end) = after.find("}}") else {
                out.push_str(&rest[start..]);
                return out;
            };
            let expr = after[..end].trim();
            if let Some(val) = self.eval_expr(expr, config_dir, loop_item) {
                out.push_str(&val);
            } else {
                // Keep unknown expressions intact rather than silently corrupting files
                out.push_str("{{");
                out.push_str(&after[..end]);
                out.push_str("}}");
            }
            rest = &after[end + 2..];
        }
        out.push_str(rest);
        out
    }

    fn eval_expr(
        &self,
        expr: &str,
        config_dir: &str,
        loop_item: Option<(&str, Rgb)>,
    ) -> Option<String> {
        let segments: Vec<&str> = expr.split('|').map(str::trim).collect();
        let base = *segments.first()?;
        let filters = &segments[1..];

        // Simple non-color variables
        match base {
            "mode" => {
                let s = match self.mode {
                    ThemeVariant::Dark => "dark",
                    ThemeVariant::Light => "light",
                };
                return Some(apply_string_filters(s.to_string(), filters));
            }
            "name" => return Some(apply_string_filters(self.palette_name.clone(), filters)),
            "image" => return Some(apply_string_filters(self.image_path.clone(), filters)),
            "config_dir" => return Some(apply_string_filters(config_dir.to_string(), filters)),
            "config.shell.corner_radius_scale" => return Some("1.0".to_string()),
            "config.shell.font_family" => return Some("Adwaita Sans".to_string()),
            "config.shell.popup_borders" => return Some("true".to_string()),
            _ => {}
        }

        // Loop variables (`name`, `value.default.hex`, etc.)
        if let Some((loop_name, loop_rgb)) = loop_item {
            if base == "name" {
                return Some(apply_string_filters(loop_name.to_string(), filters));
            }
            if let Some(sub) = base.strip_prefix("value.") {
                let fmt = sub.rsplit('.').next().unwrap_or("hex");
                return Some(format_color_with_filters(loop_rgb, fmt, filters, self.mode));
            }
        }

        // `colors.<token>.<mode>.<format>`
        if let Some(rem) = base.strip_prefix("colors.") {
            let parts: Vec<&str> = rem.split('.').collect();
            if parts.len() >= 3 {
                let token = parts[0];
                let mode_part = parts[1];
                let fmt = parts[2];
                let map = match mode_part {
                    "dark" => &self.dark_tokens,
                    "light" => &self.light_tokens,
                    _ => self.default_tokens(),
                };
                let rgb = map
                    .get(token)
                    .copied()
                    .or_else(|| map.get("surface").copied())?;
                return Some(format_color_with_filters(rgb, fmt, filters, self.mode));
            }
        }

        // `palettes.<group>.<tone>.<format>`
        if let Some(rem) = base.strip_prefix("palettes.") {
            let parts: Vec<&str> = rem.split('.').collect();
            if parts.len() >= 3 {
                let group = parts[0];
                let tone: f32 = parts[1].parse().ok()?;
                let fmt = parts[2];
                let seed = self
                    .tonal_seeds
                    .get(group)
                    .copied()
                    .unwrap_or(OkLch { l: 0.5, c: 0.04, h: 250.0 });
                let rgb = Rgb::from_oklch_tone(
                    seed.h,
                    if tone <= 3.0 || tone >= 98.0 {
                        0.0
                    } else {
                        seed.c
                    },
                    tone,
                );
                return Some(format_color_with_filters(rgb, fmt, filters, self.mode));
            }
        }

        None
    }
}

fn format_color_with_filters(
    mut rgb: Rgb,
    format: &str,
    filters: &[&str],
    mode: ThemeVariant,
) -> String {
    let mut alpha: f32 = 1.0;
    let mut post_string_filters: Vec<&str> = Vec::new();

    for &f in filters {
        let f_trim = f.trim();
        let (fname, farg) = split_filter(f_trim);
        match fname {
            "set_alpha" => {
                if let Ok(a) = farg.parse::<f32>() {
                    alpha = a.clamp(0.0, 1.0);
                }
            }
            "darken" => {
                if let Ok(val) = farg.parse::<f32>() {
                    let delta = if val.abs() > 1.0 { val / 100.0 } else { val };
                    let mut lch = rgb.to_oklch();
                    lch.l = (lch.l - delta).clamp(0.0, 1.0);
                    rgb = Rgb::from_oklch(lch);
                }
            }
            "lighten" => {
                if let Ok(val) = farg.parse::<f32>() {
                    let delta = if val.abs() > 1.0 { val / 100.0 } else { val };
                    let mut lch = rgb.to_oklch();
                    lch.l = (lch.l + delta).clamp(0.0, 1.0);
                    rgb = Rgb::from_oklch(lch);
                }
            }
            "auto_lightness" => {
                if let Ok(val) = farg.parse::<f32>() {
                    let delta = if val.abs() > 1.0 { val / 100.0 } else { val };
                    let mut lch = rgb.to_oklch();
                    lch.l = match mode {
                        ThemeVariant::Dark => (lch.l + delta).clamp(0.0, 1.0),
                        ThemeVariant::Light => (lch.l - delta).clamp(0.0, 1.0),
                    };
                    rgb = Rgb::from_oklch(lch);
                }
            }
            "set_lightness" => {
                if let Ok(val) = farg.parse::<f32>() {
                    let target = if val > 1.0 { val / 100.0 } else { val };
                    let mut lch = rgb.to_oklch();
                    lch.l = target.clamp(0.0, 1.0);
                    rgb = Rgb::from_oklch(lch);
                }
            }
            "set_hue" => {
                if let Ok(deg) = farg.parse::<f32>() {
                    let mut lch = rgb.to_oklch();
                    lch.h = deg.rem_euclid(360.0);
                    rgb = Rgb::from_oklch(lch);
                }
            }
            "rotate_hue" => {
                if let Ok(deg) = farg.parse::<f32>() {
                    let mut lch = rgb.to_oklch();
                    lch.h = (lch.h + deg).rem_euclid(360.0);
                    rgb = Rgb::from_oklch(lch);
                }
            }
            "desaturate" => {
                if let Ok(val) = farg.parse::<f32>() {
                    let factor = if val > 1.0 { val / 100.0 } else { val };
                    let mut lch = rgb.to_oklch();
                    lch.c *= (1.0 - factor).clamp(0.0, 1.0);
                    rgb = Rgb::from_oklch(lch);
                }
            }
            "saturate" => {
                if let Ok(val) = farg.parse::<f32>() {
                    let factor = if val > 1.0 { val / 100.0 } else { val };
                    let mut lch = rgb.to_oklch();
                    lch.c = (lch.c * (1.0 + factor)).min(0.32);
                    rgb = Rgb::from_oklch(lch);
                }
            }
            _ => post_string_filters.push(f_trim),
        }
    }

    let (h_hsl, s_hsl, l_hsl) = rgb_to_hsl(rgb);
    let rendered = match format {
        "hex" => {
            if (alpha - 1.0).abs() > 0.005 {
                let a = (alpha * 255.0).round() as u8;
                format!("#{:02x}{:02x}{:02x}{:02x}", rgb.r, rgb.g, rgb.b, a)
            } else {
                rgb.to_hex()
            }
        }
        "hex_stripped" => {
            if (alpha - 1.0).abs() > 0.005 {
                let a = (alpha * 255.0).round() as u8;
                format!("{:02x}{:02x}{:02x}{:02x}", rgb.r, rgb.g, rgb.b, a)
            } else {
                format!("{:02x}{:02x}{:02x}", rgb.r, rgb.g, rgb.b)
            }
        }
        "red" => rgb.r.to_string(),
        "green" => rgb.g.to_string(),
        "blue" => rgb.b.to_string(),
        "rgb" => format!("rgb({}, {}, {})", rgb.r, rgb.g, rgb.b),
        "rgb_csv" => format!("{},{},{}", rgb.r, rgb.g, rgb.b),
        "rgba" => format!("rgba({}, {}, {}, {:.2})", rgb.r, rgb.g, rgb.b, alpha),
        "hue" => format!("{:.0}", h_hsl),
        "saturation" => format!("{:.0}", s_hsl),
        "lightness" => format!("{:.0}", l_hsl),
        _ => rgb.to_hex(),
    };

    apply_string_filters(rendered, &post_string_filters)
}

fn split_filter(f: &str) -> (&str, &str) {
    if let Some((k, v)) = f.split_once(':') {
        (k.trim(), v.trim())
    } else if let Some((k, v)) = f.split_once(char::is_whitespace) {
        (k.trim(), v.trim())
    } else {
        (f.trim(), "")
    }
}

fn apply_string_filters(mut s: String, filters: &[&str]) -> String {
    for &f in filters {
        let (fname, farg) = split_filter(f);
        match fname {
            "to_upper" => s = s.to_uppercase(),
            "to_lower" => s = s.to_lowercase(),
            "strip" => s = s.trim_start_matches('#').to_string(),
            "replace" => {
                let parts: Vec<String> = farg
                    .split(',')
                    .map(|p| p.trim().trim_matches('"').trim_matches('\'').to_string())
                    .collect();
                if parts.len() == 2 {
                    s = s.replace(&parts[0], &parts[1]);
                }
            }
            _ => {}
        }
    }
    s
}

fn split_if_block(rest: &str) -> Option<(&str, &str, &str)> {
    let mut depth = 1usize;
    let mut idx = 0usize;
    let mut else_pos: Option<(usize, usize)> = None;

    while let Some(rel) = rest[idx..].find("<*") {
        let open = idx + rel;
        let close_rel = rest[open + 2..].find("*>")?;
        let close = open + 2 + close_rel + 2;
        let tag = rest[open + 2..open + 2 + close_rel].trim();

        if tag.starts_with("if ") {
            depth += 1;
        } else if tag == "endif" {
            depth -= 1;
            if depth == 0 {
                let after = &rest[close..];
                return if let Some((eo, ec)) = else_pos {
                    Some((&rest[..eo], &rest[ec..open], after))
                } else {
                    Some((&rest[..open], "", after))
                };
            }
        } else if tag == "else" && depth == 1 && else_pos.is_none() {
            else_pos = Some((open, close));
        }
        idx = close;
    }
    None
}

fn split_for_block(rest: &str) -> Option<(&str, &str)> {
    let end = rest.find("<* endfor *>")?;
    Some((&rest[..end], &rest[end + "<* endfor *>".len()..]))
}

fn rgb_to_hsl(rgb: Rgb) -> (f32, f32, f32) {
    let r = rgb.r as f32 / 255.0;
    let g = rgb.g as f32 / 255.0;
    let b = rgb.b as f32 / 255.0;
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let l = (max + min) / 2.0;
    let d = max - min;
    if d.abs() < 1e-6 {
        return (0.0, 0.0, l * 100.0);
    }
    let s = d / (1.0 - (2.0 * l - 1.0).abs());
    let mut h = if (max - r).abs() < 1e-6 {
        ((g - b) / d) % 6.0
    } else if (max - g).abs() < 1e-6 {
        (b - r) / d + 2.0
    } else {
        (r - g) / d + 4.0
    };
    h *= 60.0;
    if h < 0.0 {
        h += 360.0;
    }
    (h, s * 100.0, l * 100.0)
}

/// Expands Noctalia's 15 core palette roles into all 73 canonical Noctalia template tokens.
fn expand_tokens(roles: &ColorRoles, is_dark: bool) -> HashMap<String, Rgb> {
    let p = roles.primary_rgb();
    let on_p = Rgb::from_hex(&roles.on_primary).unwrap_or_else(|_| p.best_on_color());
    let s = roles.secondary_rgb();
    let on_s = Rgb::from_hex(&roles.on_secondary).unwrap_or_else(|_| s.best_on_color());
    let t = roles.tertiary_rgb();
    let on_t = Rgb::from_hex(&roles.on_tertiary).unwrap_or_else(|_| t.best_on_color());
    let err = Rgb::from_hex(&roles.error).unwrap_or(Rgb::new(237, 130, 150));
    let on_err = Rgb::from_hex(&roles.on_error).unwrap_or_else(|_| err.best_on_color());

    let surf = roles.surface_rgb();
    let on_surf = Rgb::from_hex(&roles.on_surface).unwrap_or_else(|_| surf.best_on_color());
    let surf_var = roles.surface_variant_rgb();
    let on_surf_var =
        Rgb::from_hex(&roles.on_surface_variant).unwrap_or_else(|_| on_surf.mix(surf, 0.30));
    let outline = Rgb::from_hex(&roles.outline).unwrap_or_else(|_| surf_var.mix(on_surf, 0.25));
    let hover = Rgb::from_hex(&roles.hover).unwrap_or(t);
    let on_hover = Rgb::from_hex(&roles.on_hover).unwrap_or_else(|_| hover.best_on_color());

    let p_cont = surf_var.mix(p, if is_dark { 0.30 } else { 0.22 });
    let s_cont = surf_var.mix(s, if is_dark { 0.30 } else { 0.22 });
    let t_cont = surf_var.mix(t, if is_dark { 0.30 } else { 0.22 });
    let e_cont = surf_var.mix(err, if is_dark { 0.32 } else { 0.22 });

    let black = Rgb::new(0, 0, 0);
    let white = Rgb::new(255, 255, 255);

    let (surf_dim, surf_bright, sc_lowest, sc_low, sc, sc_high, sc_highest) = if is_dark {
        (
            surf.mix(black, 0.14),
            surf_var.mix(white, 0.12),
            surf.mix(black, 0.30),
            surf.mix(surf_var, 0.45),
            surf_var,
            surf_var.mix(on_surf, 0.08),
            surf_var.mix(on_surf, 0.16),
        )
    } else {
        (
            surf_var.mix(on_surf, 0.06),
            white,
            white,
            surf.mix(surf_var, 0.45),
            surf_var,
            surf_var.mix(on_surf, 0.05),
            surf_var.mix(on_surf, 0.10),
        )
    };

    let mut m = HashMap::with_capacity(80);
    m.insert("source_color".into(), p);
    m.insert("primary".into(), p);
    m.insert("on_primary".into(), on_p);
    m.insert("primary_container".into(), p_cont);
    m.insert("on_primary_container".into(), p_cont.best_on_color());
    m.insert("primary_fixed".into(), p.mix(white, 0.22));
    m.insert("primary_fixed_dim".into(), p);
    m.insert("on_primary_fixed".into(), p.mix(white, 0.22).best_on_color());
    m.insert("on_primary_fixed_variant".into(), on_p);
    m.insert("surface_tint".into(), p);

    m.insert("secondary".into(), s);
    m.insert("on_secondary".into(), on_s);
    m.insert("secondary_container".into(), s_cont);
    m.insert("on_secondary_container".into(), s_cont.best_on_color());
    m.insert("secondary_fixed".into(), s.mix(white, 0.22));
    m.insert("secondary_fixed_dim".into(), s);
    m.insert("on_secondary_fixed".into(), s.mix(white, 0.22).best_on_color());
    m.insert("on_secondary_fixed_variant".into(), on_s);

    m.insert("tertiary".into(), t);
    m.insert("on_tertiary".into(), on_t);
    m.insert("tertiary_container".into(), t_cont);
    m.insert("on_tertiary_container".into(), t_cont.best_on_color());
    m.insert("tertiary_fixed".into(), t.mix(white, 0.22));
    m.insert("tertiary_fixed_dim".into(), t);
    m.insert("on_tertiary_fixed".into(), t.mix(white, 0.22).best_on_color());
    m.insert("on_tertiary_fixed_variant".into(), on_t);

    m.insert("error".into(), err);
    m.insert("on_error".into(), on_err);
    m.insert("error_container".into(), e_cont);
    m.insert("on_error_container".into(), e_cont.best_on_color());

    m.insert("surface".into(), surf);
    m.insert("on_surface".into(), on_surf);
    m.insert("surface_variant".into(), surf_var);
    m.insert("on_surface_variant".into(), on_surf_var);
    m.insert("surface_dim".into(), surf_dim);
    m.insert("surface_bright".into(), surf_bright);
    m.insert("surface_container_lowest".into(), sc_lowest);
    m.insert("surface_container_low".into(), sc_low);
    m.insert("surface_container".into(), sc);
    m.insert("surface_container_high".into(), sc_high);
    m.insert("surface_container_highest".into(), sc_highest);

    m.insert("outline".into(), outline);
    m.insert("outline_variant".into(), outline.mix(surf_var, 0.40));
    m.insert("shadow".into(), black);
    m.insert("scrim".into(), black);
    m.insert("hover".into(), hover);
    m.insert("on_hover".into(), on_hover);

    m.insert("inverse_surface".into(), on_surf);
    m.insert("inverse_on_surface".into(), surf);
    m.insert("inverse_primary".into(), p.mix(surf, 0.35));
    m.insert("background".into(), surf);
    m.insert("on_background".into(), on_surf);

    // Harmonized ANSI 16-color terminal palette derived from the theme
    let l_norm = if is_dark { 0.72 } else { 0.48 };
    let l_bright = if is_dark { 0.82 } else { 0.38 };
    let c_norm = 0.13;
    let c_bright = 0.15;

    let ansi = |hue: f32, l: f32, c: f32| Rgb::from_oklch(OkLch { l, c, h: hue });
    m.insert("terminal_foreground".into(), on_surf);
    m.insert("terminal_background".into(), surf);
    m.insert("terminal_cursor".into(), p);
    m.insert("terminal_cursor_text".into(), on_p);
    m.insert("terminal_selection_fg".into(), on_p);
    m.insert("terminal_selection_bg".into(), p_cont);

    m.insert("terminal_normal_black".into(), sc_high);
    m.insert("terminal_normal_red".into(), err);
    m.insert("terminal_normal_green".into(), ansi(145.0, l_norm, c_norm));
    m.insert("terminal_normal_yellow".into(), ansi(85.0, l_norm, c_norm));
    m.insert("terminal_normal_blue".into(), p);
    m.insert("terminal_normal_magenta".into(), s);
    m.insert("terminal_normal_cyan".into(), t);
    m.insert("terminal_normal_white".into(), on_surf_var);

    m.insert("terminal_bright_black".into(), outline);
    m.insert("terminal_bright_red".into(), err.mix(white, 0.15));
    m.insert("terminal_bright_green".into(), ansi(145.0, l_bright, c_bright));
    m.insert("terminal_bright_yellow".into(), ansi(85.0, l_bright, c_bright));
    m.insert("terminal_bright_blue".into(), p.mix(white, 0.15));
    m.insert("terminal_bright_magenta".into(), s.mix(white, 0.15));
    m.insert("terminal_bright_cyan".into(), t.mix(white, 0.15));
    m.insert("terminal_bright_white".into(), on_surf);

    m
}

/// Fast, zero-fork detection of installed target applications by scanning `$PATH` and `$XDG_CONFIG_HOME` once.
pub fn detect_installed_template_ids(registry: &TemplateRegistry) -> HashSet<String> {
    let mut path_bins: HashSet<String> = HashSet::new();
    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            if let Ok(entries) = fs::read_dir(dir) {
                for entry in entries.flatten() {
                    if let Ok(name) = entry.file_name().into_string() {
                        path_bins.insert(name);
                    }
                }
            }
        }
    }

    let papirus_installed = Path::new("/usr/share/icons/Papirus").exists()
        || Path::new("/usr/share/icons/Papirus-Dark").exists()
        || dirs::data_local_dir()
            .map(|d| d.join("icons/Papirus").exists() || d.join("icons/Papirus-Dark").exists())
            .unwrap_or(false);

    let de = crate::desktop::DesktopEnv::detect();
    let mut installed = HashSet::new();
    for tpl in registry.all() {
        let found = if matches!(tpl.id.as_str(), "gtk4" | "gtk3") {
            true
        } else if tpl.id == "gnome-shell" {
            de.is_gnome_family() || path_bins.contains("gnome-shell")
        } else if tpl.id == "papirus-icons" {
            papirus_installed
        } else if (tpl.id == "kcolorscheme" || tpl.id == "qt") && de.is_kde() {
            true
        } else if tpl.id == "hyprland" && de.kind == crate::desktop::DesktopKind::Hyprland {
            true
        } else if tpl.id == "sway" && de.kind == crate::desktop::DesktopKind::Sway {
            true
        } else if tpl.id == "niri" && de.kind == crate::desktop::DesktopKind::Niri {
            true
        } else if tpl.id == "labwc" && de.kind == crate::desktop::DesktopKind::Labwc {
            true
        } else if path_bins.contains(&tpl.id) {
            true
        } else {
            tpl.files.iter().any(|f| {
                f.output_paths.iter().any(|out| {
                    let expanded = expand_env_path(out);
                    top_config_subdir(&expanded)
                        .map(|d| d.exists())
                        .unwrap_or(false)
                })
            })
        };
        if found {
            installed.insert(tpl.id.clone());
        }
    }
    installed
}

fn top_config_subdir(path: &Path) -> Option<PathBuf> {
    let cfg = dirs::config_dir()?;
    if let Ok(rel) = path.strip_prefix(&cfg) {
        let first = rel.components().next()?;
        return Some(cfg.join(first));
    }
    None
}

/// Optional live refresh of community templates list info check (bundled templates are already complete).
pub fn count_enabled(registry: &TemplateRegistry, config: &AppConfig) -> usize {
    registry
        .all()
        .iter()
        .filter(|t| config.is_template_enabled(&t.id))
        .count()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::palette::PaletteRegistry;

    #[test]
    fn loads_all_bundled_official_and_community_templates() {
        let reg = TemplateRegistry::load_all();
        let (official, community) = reg.counts();
        assert_eq!(official, 23);
        assert!(community >= 130, "expected >=130 community templates, got {community}");
        assert!(reg.find("gtk4").is_some());
        assert!(reg.find("gnome-shell").is_some());
        assert!(reg.find("ptyxis").is_some());
        assert!(reg.find("kitty").is_some());
        assert!(reg.find("ghostty").is_some());
        assert!(reg.find("discord").is_some());
        assert!(reg.find("gnome-text-editor").is_some());
    }

    #[test]
    fn renders_noctalia_template_tokens_and_filters() {
        let pal_reg = PaletteRegistry::load_all();
        let tokyo = pal_reg.find_by_name("Tokyo-Night").unwrap();
        let ctx = RenderContext::new(tokyo, ThemeVariant::Dark, None);

        let sample = "bg={{colors.surface.default.hex}} fg={{ colors.primary.default.hex_stripped }} alpha={{ colors.primary.default.rgba | set_alpha: 0.5 }} mode={{ mode }}";
        let rendered = ctx.render(sample, "/tmp/cfg");
        assert!(rendered.contains("bg=#1a1b26"));
        assert!(rendered.contains("fg=7aa2f7"));
        assert!(rendered.contains("rgba(122, 162, 247, 0.50)"));
        assert!(rendered.contains("mode=dark"));
    }

    #[test]
    fn renders_if_blocks_correctly() {
        let pal_reg = PaletteRegistry::load_all();
        let nord = pal_reg.find_by_name("Nord").unwrap();
        let dark_ctx = RenderContext::new(nord, ThemeVariant::Dark, None);
        let light_ctx = RenderContext::new(nord, ThemeVariant::Light, None);

        let tpl = r#"<* if mode | replace: "dark", "" *>LIGHT<* else *>DARK<* endif *>"#;
        assert_eq!(dark_ctx.render(tpl, ""), "DARK");
        assert_eq!(light_ctx.render(tpl, ""), "LIGHT");
    }

    #[test]
    fn renders_ptyxis_palette_cleanly() {
        let pal_reg = PaletteRegistry::load_all();
        let tpl_reg = TemplateRegistry::load_all();
        let tokyo = pal_reg.find_by_name("Tokyo-Night").unwrap();
        let ptyxis = tpl_reg.find("ptyxis").unwrap();
        let ctx = RenderContext::new(tokyo, ThemeVariant::Dark, None);
        let rendered = ctx.render(&ptyxis.files[0].content, "/tmp");
        assert!(rendered.contains("[Palette]"));
        assert!(rendered.contains("[Dark]"));
        assert!(rendered.contains("[Light]"));
        assert!(rendered.contains("TitlebarBackground=#24283b"));
        assert!(rendered.contains("Background=#1a1b26"));
        assert!(!rendered.contains("{{"), "Unexpanded placeholder found:\n{rendered}");
    }

    #[test]
    fn papirus_bundles_helper_and_resolves_relative_output_path() {
        let tpl_reg = TemplateRegistry::load_all();
        let papirus = tpl_reg.find("papirus-icons").expect("papirus-icons missing");
        assert!(papirus.scripts.contains_key("apply.sh"));
        assert!(
            papirus.scripts.contains_key("papirus-folders"),
            "papirus-folders helper script must be bundled"
        );
        let base = Path::new("/tmp/test-papirus");
        let resolved = expand_env_path_with_base("colors-final", base);
        assert_eq!(resolved, PathBuf::from("/tmp/test-papirus/colors-final"));
    }

    #[test]
    fn renders_fastfetch_template_as_valid_json() {
        let pal_reg = PaletteRegistry::load_all();
        let tpl_reg = TemplateRegistry::load_all();
        let tokyo = pal_reg.find_by_name("Tokyo-Night").unwrap();
        let ff = tpl_reg.find("fastfetch").expect("fastfetch missing");
        assert_eq!(
            ff.files[0].output_paths,
            vec!["$XDG_CONFIG_HOME/fastfetch/config.jsonc"]
        );
        let ctx = RenderContext::new(tokyo, ThemeVariant::Dark, None);
        let rendered = ctx.render(&ff.files[0].content, "/tmp");
        assert!(!rendered.contains("{{"));
        let val: serde_json::Value =
            serde_json::from_str(&rendered).expect("Fastfetch template must render valid JSON");
        assert_eq!(val["logo"]["type"], "none");
        assert_eq!(val["display"]["color"]["keys"], "#7aa2f7");
        assert_eq!(val["display"]["bar"]["width"], 7);
        assert_eq!(val["modules"].as_array().unwrap().len(), 22);
    }

    #[test]
    fn renders_starship_template_cleanly() {
        let pal_reg = PaletteRegistry::load_all();
        let tpl_reg = TemplateRegistry::load_all();
        let tokyo = pal_reg.find_by_name("Tokyo-Night").unwrap();
        let st = tpl_reg.find("starship").expect("starship missing");
        assert_eq!(
            st.files[0].output_paths,
            vec!["$XDG_CONFIG_HOME/starship.toml"]
        );
        let ctx = RenderContext::new(tokyo, ThemeVariant::Dark, None);
        let rendered = ctx.render(&st.files[0].content, "/tmp");
        assert!(!rendered.contains("{{"), "Unexpanded placeholder:\n{rendered}");
        assert!(rendered.contains("palette = \"kroma\""));
        assert!(rendered.contains("[palettes.kroma]"));
        assert!(rendered.contains("primary = \"#7aa2f7\""));
    }

    #[test]
    fn renders_pywalfox_template_with_all_16_colors() {
        let pal_reg = PaletteRegistry::load_all();
        let tpl_reg = TemplateRegistry::load_all();
        let tokyo = pal_reg.find_by_name("Tokyo-Night").unwrap();
        let pf = tpl_reg.find("pywalfox").expect("pywalfox missing");
        assert!(pf.scripts.contains_key("apply.sh"));
        assert!(pf.files[0].post_hook.is_some());
        let ctx = RenderContext::new(tokyo, ThemeVariant::Dark, None);
        let rendered = ctx.render(&pf.files[0].content, "/tmp");
        assert!(!rendered.contains("{{"));
        let val: serde_json::Value =
            serde_json::from_str(&rendered).expect("Pywalfox must render valid JSON");
        assert_eq!(val["special"]["background"], "#1a1b26");
        assert_eq!(val["special"]["foreground"], "#c0caf5");
        for i in 0..16 {
            let key = format!("color{i}");
            let hex = val["colors"][&key]
                .as_str()
                .expect("missing color slot");
            assert!(
                hex.starts_with('#') && hex.len() == 7,
                "invalid hex for {key}: '{hex}'"
            );
        }
    }

    #[test]
    fn alacritty_apply_and_undo_emit_valid_toml() {
        let tpl_reg = TemplateRegistry::load_all();
        let alac = tpl_reg.find("alacritty").expect("alacritty missing");
        let apply_script = alac.scripts.get("apply.sh").expect("apply.sh missing");
        let undo_script = alac.scripts.get("undo.sh").expect("undo.sh missing");

        let tmp_cfg = std::env::temp_dir().join(format!("kroma-test-alac-{}", std::process::id()));
        let alac_dir = tmp_cfg.join("alacritty");
        fs::create_dir_all(&alac_dir).unwrap();
        let cfg_path = alac_dir.join("alacritty.toml");

        let cases = [
            // Multi-line import without trailing comma
            "[general]\nimport = [\n    \"~/.config/alacritty/themes/other.toml\"\n]\n",
            // Single-line import
            "[general]\nimport = [\"~/.config/alacritty/themes/other.toml\"]\n",
            // Already broken missing comma before kroma.toml
            "[general]\nimport = [\n    \"~/.config/alacritty/themes/noctalia.toml\"\n    \"~/.config/alacritty/themes/kroma.toml\",\n]\n",
        ];

        for (i, initial) in cases.iter().enumerate() {
            fs::write(&cfg_path, initial).unwrap();
            let status = Command::new("bash")
                .arg("-c")
                .arg(apply_script)
                .env("XDG_CONFIG_HOME", &tmp_cfg)
                .status()
                .unwrap();
            assert!(status.success(), "apply.sh failed on case {i}");

            let check = Command::new("python3")
                .args([
                    "-c",
                    "import sys, tomllib; d = tomllib.load(open(sys.argv[1], 'rb')); assert any('kroma.toml' in p for p in d['general']['import']), d",
                    &cfg_path.to_string_lossy(),
                ])
                .status()
                .unwrap();
            assert!(check.success(), "apply.sh produced invalid TOML on case {i}:\n{}", fs::read_to_string(&cfg_path).unwrap());

            let undo_st = Command::new("bash")
                .arg("-c")
                .arg(undo_script)
                .env("XDG_CONFIG_HOME", &tmp_cfg)
                .status()
                .unwrap();
            assert!(undo_st.success(), "undo.sh failed on case {i}");

            let check_undo = Command::new("python3")
                .args([
                    "-c",
                    "import sys, tomllib; d = tomllib.load(open(sys.argv[1], 'rb')); assert not any('kroma.toml' in p for p in d['general']['import']), d",
                    &cfg_path.to_string_lossy(),
                ])
                .status()
                .unwrap();
            assert!(check_undo.success(), "undo.sh produced invalid TOML on case {i}:\n{}", fs::read_to_string(&cfg_path).unwrap());
        }

        let _ = fs::remove_dir_all(&tmp_cfg);
    }

    #[test]
    fn undo_template_removes_static_and_dynamic_theme_files_and_prunes_kroma_dirs() {
        let base = std::env::temp_dir().join(format!(
            "kroma-test-undo-files-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&base);
        let app_themes_dir = base.join("myeditor/themes");
        let kroma_subdir = base.join("yazi/flavors/kroma.yazi");
        let dyn_dir = base.join("dynamic-app/snippets");

        let static_file = app_themes_dir.join("kroma.json");
        let subdir_file = kroma_subdir.join("flavor.toml");
        let dyn_file = dyn_dir.join("kroma.css");

        let tpl = AppTemplate {
            id: "test-cleanup-tpl".to_string(),
            name: "Test Cleanup".to_string(),
            category: "editor".to_string(),
            source: TemplateSource::Community,
            description: "Synthetic template for undo file cleanup test".to_string(),
            documentation_url: None,
            script_subdir: "test-cleanup-tpl".to_string(),
            files: vec![
                TemplateFile {
                    key: "static".to_string(),
                    filename: "kroma.json".to_string(),
                    content: "theme = {{ colors.primary.default.hex }}".to_string(),
                    output_paths: vec![
                        static_file.to_string_lossy().into_owned(),
                        subdir_file.to_string_lossy().into_owned(),
                    ],
                    output_path_dynamic: None,
                    post_hook: None,
                    undo_hook: None,
                },
                TemplateFile {
                    key: "dynamic".to_string(),
                    filename: "kroma.css".to_string(),
                    content: "/* {{ colors.primary.default.hex }} */".to_string(),
                    output_paths: vec![],
                    output_path_dynamic: Some(format!(
                        "printf '%s\\n' '{}'",
                        dyn_file.to_string_lossy()
                    )),
                    post_hook: None,
                    undo_hook: None,
                },
            ],
            scripts: BTreeMap::new(),
        };

        let pal_reg = PaletteRegistry::load_all();
        let tokyo = pal_reg.find_by_name("Tokyo-Night").unwrap();
        let ctx = RenderContext::new(tokyo, ThemeVariant::Dark, None);

        let data_dir = base.join("kroma-data");
        apply_single_template_with_data_dir(&tpl, &ctx, false, &data_dir).expect("apply failed");
        assert!(static_file.exists());
        assert!(subdir_file.exists());
        assert!(dyn_file.exists());

        let removed = undo_template_with_data_dir(&tpl, &data_dir).expect("undo failed");
        assert_eq!(removed, 3, "Expected all 3 generated theme files to be removed");
        assert!(!static_file.exists(), "Static theme file was not removed");
        assert!(!subdir_file.exists(), "Kroma subdir theme file was not removed");
        assert!(!dyn_file.exists(), "Dynamic theme file was not removed");

        // Empty Kroma-owned subdirectory should be pruned, while app-owned folders remain
        assert!(!kroma_subdir.exists(), "Empty kroma.yazi dir should be pruned");
        assert!(app_themes_dir.exists(), "App-owned themes dir must be preserved");
        assert!(dyn_dir.exists(), "App-owned snippets dir must be preserved");

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn remove_lines_from_file_strips_only_kroma_lines() {
        let tmp = std::env::temp_dir().join(format!("kroma-test-lines-{}.ini", std::process::id()));
        fs::write(
            &tmp,
            "font=JetBrainsMono\ninclude=~/.config/fuzzel/themes/kroma\nwidth=40\n",
        )
        .unwrap();

        let changed = remove_lines_from_file(&tmp, |l| {
            l.trim().starts_with("include=") && l.contains("kroma")
        });
        assert!(changed);
        assert_eq!(
            fs::read_to_string(&tmp).unwrap(),
            "font=JetBrainsMono\nwidth=40\n"
        );
        let _ = fs::remove_file(&tmp);
    }
}
