/// Modern Material You + Libadwaita CSS design system for Kroma.
/// Adapts live to every applied palette via `@card_bg_color`, `@accent_bg_color`,
/// `@accent_color`, and `currentColor`.
pub const BASE_APP_CSS: &str = r#"
/* ── Sidebar Brand & Navigation ─────────────────────────────────────────── */

.kroma-brand-badge {
    font-size: 10px;
    font-weight: 700;
    padding: 2px 7px;
    border-radius: 999px;
    background-color: alpha(@accent_bg_color, 0.20);
    color: @accent_color;
}

.kroma-nav-list row {
    border-radius: 10px;
    margin: 2px 8px;
    padding: 2px 4px;
    transition: background-color 140ms ease;
}

.kroma-nav-row {
    padding: 7px 8px;
}

.kroma-nav-badge {
    font-size: 11px;
    font-weight: 700;
    padding: 1px 7px;
    border-radius: 999px;
    background-color: alpha(currentColor, 0.09);
}

/* ── Sidebar Pinned Live Theme Dock ─────────────────────────────────────── */

.kroma-sidebar-dock {
    margin: 10px;
    padding: 12px;
    border-radius: 16px;
    background-color: alpha(currentColor, 0.05);
    border: 1px solid alpha(currentColor, 0.09);
}

.kroma-dock-strip {
    min-height: 7px;
    border-radius: 999px;
    overflow: hidden;
}

.kroma-seg-box {
    background-color: alpha(currentColor, 0.06);
    border-radius: 999px;
    padding: 3px;
}

.kroma-seg-btn {
    border-radius: 999px;
    padding: 4px 10px;
    min-height: 24px;
    font-size: 12px;
    font-weight: 600;
    border: none;
    background: transparent;
    transition: background-color 140ms ease, color 140ms ease;
}

.kroma-seg-btn:checked {
    background-color: @accent_bg_color;
    color: @accent_fg_color;
}

/* ── Studio Cards & Elevated Surfaces ───────────────────────────────────── */

.kroma-card-surface {
    border-radius: 20px;
    padding: 20px;
    background-color: var(--card-bg-color, @card_bg_color);
    border: 1px solid alpha(currentColor, 0.08);
    box-shadow: 0 2px 10px alpha(black, 0.08);
}

.kroma-studio-hero {
    border-radius: 22px;
    padding: 22px;
    background-color: var(--card-bg-color, @card_bg_color);
    border: 1px solid alpha(currentColor, 0.10);
    box-shadow: 0 4px 18px alpha(black, 0.10);
}

.kroma-toolbar-card {
    border-radius: 16px;
    padding: 12px 14px;
    background-color: var(--card-bg-color, @card_bg_color);
    border: 1px solid alpha(currentColor, 0.08);
}

.kroma-eyebrow {
    font-size: 11px;
    font-weight: 800;
    letter-spacing: 0.9px;
    opacity: 0.65;
}

.kroma-mono {
    font-family: monospace;
    font-size: 11px;
}

/* ── Wallpaper Thumbnails & Glass Overlays ──────────────────────────────── */

.kroma-thumb-frame {
    border-radius: 14px;
    overflow: hidden;
    border: 1px solid alpha(currentColor, 0.12);
}

.kroma-thumb-btn {
    padding: 0;
    border-radius: 15px;
    border: 2px solid transparent;
    background: transparent;
    transition: border-color 150ms ease, opacity 150ms ease;
}

.kroma-thumb-btn:hover {
    border-color: alpha(@accent_bg_color, 0.85);
}

.kroma-glass-pill {
    background-color: rgba(14, 16, 22, 0.72);
    color: #f4f6fb;
    border-radius: 999px;
    padding: 3px 10px;
    font-size: 11px;
    font-weight: 700;
    border: 1px solid rgba(255, 255, 255, 0.15);
}

/* ── Swatches & Color Chips ─────────────────────────────────────────────── */

.kroma-swatch {
    min-width: 28px;
    min-height: 28px;
    border-radius: 999px;
    border: 2px solid alpha(currentColor, 0.18);
    transition: transform 140ms ease;
}

.kroma-swatch-sm {
    min-width: 20px;
    min-height: 20px;
    border-radius: 999px;
    border: 1px solid alpha(currentColor, 0.16);
}

.kroma-mini-dot {
    min-width: 13px;
    min-height: 13px;
    border-radius: 999px;
    border: 1px solid alpha(currentColor, 0.14);
}

/* ── Interactive 10-Scheme Gallery Cards ────────────────────────────────── */

.kroma-scheme-card {
    border-radius: 15px;
    padding: 10px 11px;
    border: 2px solid alpha(currentColor, 0.10);
    transition: border-color 150ms ease, box-shadow 150ms ease;
}

.kroma-scheme-card:hover {
    border-color: alpha(@accent_bg_color, 0.65);
}

.kroma-scheme-card-active {
    border-color: @accent_bg_color;
    box-shadow: 0 0 0 1px alpha(@accent_bg_color, 0.45);
}

.kroma-scheme-chip {
    border-radius: 9px;
    padding: 7px 8px;
}

.kroma-scheme-tag {
    font-size: 10px;
    font-weight: 700;
    padding: 1px 6px;
    border-radius: 999px;
    background-color: alpha(currentColor, 0.12);
}

/* ── Mini-Window Noctalia Theme Cards ───────────────────────────────────── */

.kroma-theme-card {
    border-radius: 18px;
    padding: 12px;
    border: 2px solid alpha(currentColor, 0.09);
    transition: border-color 150ms ease, box-shadow 150ms ease;
}

.kroma-theme-card:hover {
    border-color: alpha(@accent_bg_color, 0.68);
}

.kroma-theme-card-active {
    border-color: @accent_bg_color;
    box-shadow: 0 0 0 1px alpha(@accent_bg_color, 0.45);
}

.kroma-mock-window {
    border-radius: 11px;
    padding: 8px;
    border: 1px solid alpha(currentColor, 0.10);
}

.kroma-mock-dot {
    min-width: 8px;
    min-height: 8px;
    border-radius: 999px;
}

.kroma-mock-sidebar {
    min-width: 28px;
    min-height: 36px;
    border-radius: 6px;
}

.kroma-mock-pill {
    min-height: 10px;
    min-width: 34px;
    border-radius: 999px;
}

.kroma-mock-line {
    min-height: 6px;
    border-radius: 999px;
    opacity: 0.45;
}

/* ── Wallhaven Gallery Cards ────────────────────────────────────────────── */

.kroma-wh-card {
    border-radius: 18px;
    padding: 10px;
    background-color: var(--card-bg-color, @card_bg_color);
    border: 1px solid alpha(currentColor, 0.08);
    box-shadow: 0 2px 8px alpha(black, 0.07);
}

/* ── Pills, Filters & App Template Rows ─────────────────────────────────── */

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
    background-color: alpha(currentColor, 0.09);
}

.kroma-pill-custom {
    background-color: alpha(@success_color, 0.22);
    color: @success_color;
}

.kroma-pill-installed {
    background-color: alpha(@success_color, 0.18);
    color: @success_color;
}

.kroma-pill-score {
    background-color: alpha(@accent_bg_color, 0.18);
    color: @accent_color;
}

.kroma-filter-btn {
    border-radius: 999px;
    padding: 4px 12px;
    font-size: 12px;
    font-weight: 600;
}

.kroma-tpl-row {
    padding: 11px 14px;
}

.kroma-tpl-icon-badge {
    min-width: 36px;
    min-height: 36px;
    border-radius: 10px;
    background-color: alpha(@accent_bg_color, 0.14);
    color: @accent_color;
}

/* ── Preview Modal Stage ────────────────────────────────────────────────── */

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

pub fn format_file_size(bytes: u64) -> String {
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

pub fn category_icon_name(category: &str) -> &'static str {
    match category {
        "system" => "preferences-system-symbolic",
        "terminal" => "utilities-terminal-symbolic",
        "editor" => "accessories-text-editor-symbolic",
        "browser" => "web-browser-symbolic",
        "chat" => "mail-send-symbolic",
        "audio" => "audio-x-generic-symbolic",
        "launcher" => "system-search-symbolic",
        "ai" => "system-run-symbolic",
        "gaming" => "input-gaming-symbolic",
        "compositor" => "preferences-desktop-display-symbolic",
        _ => "application-x-executable-symbolic",
    }
}

/// Strips inline Markdown links (`[label](url)` -> `label`), bold (`**`), and backticks from
/// community template descriptions so they render cleanly in GTK labels.
pub fn clean_markdown_snippet(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let bytes = raw.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'[' {
            if let Some(close_br) = raw[i + 1..].find(']') {
                let after_br = i + 1 + close_br + 1;
                if raw[after_br..].starts_with('(') {
                    if let Some(close_par) = raw[after_br + 1..].find(')') {
                        out.push_str(&raw[i + 1..i + 1 + close_br]);
                        i = after_br + 1 + close_par + 1;
                        continue;
                    }
                }
            }
        }
        let ch = raw[i..].chars().next().unwrap();
        if ch != '`' && ch != '*' {
            out.push(ch);
        }
        i += ch.len_utf8();
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleans_inline_markdown_from_descriptions() {
        assert_eq!(
            clean_markdown_snippet("Applies to [eza](https://github.com/eza-community/eza), via `theme.yml`."),
            "Applies to eza, via theme.yml."
        );
        assert_eq!(
            clean_markdown_snippet("Generates the **Matugen** OBS Studio theme."),
            "Generates the Matugen OBS Studio theme."
        );
    }
}
