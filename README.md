<p align="center">
  <img src="assets/kroma-128.png" width="112" height="112" alt="Kroma logo" />
</p>

<h1 align="center">Kroma</h1>

<p align="center">
  <strong>Universal standalone adaptive Linux theme switcher built in Rust + GTK4 / Libadwaita</strong>
</p>

Kroma extracts the dominant colors from your wallpaper, matches **135+ official & community Noctalia palettes** or generates **10 dynamic Material Design 3 & Noctalia color schemes**, browses & previews wallpapers directly from **Wallhaven.cc**, and synchronizes `kroma.*` themes across **157 applications, terminals, shells, and compositors** — across any Linux Desktop Environment or Window Manager.

---

## Features

- **Adaptive Wallpaper Theming (10 Dynamic Schemes)**:
  - **Material Design 3**: `Tonal Spot`, `Content`, `Fruit Salad`, `Rainbow`, `Monochrome`
  - **Noctalia Custom**: `Vibrant`, `Faithful`, `Soft`, `Dysfunctional`, `Muted`
  - Perceptual OKLab clustering with hue-preserving OKLCH gamut mapping and dominance-first color extraction.
- **135+ Curated Themes**: Bundled official & community Noctalia palettes plus one-click live catalog sync.
- **Built-in Wallhaven Browser & Full-Size Preview**: Search, filter by category/ratio/theme color, preview full-resolution wallpapers with Prev/Next & keyboard navigation, and apply in one click.
- **157 Application & Compositor Templates (`kroma.*`)**:
  - Includes **GTK4/Libadwaita**, **GTK3**, **GNOME Shell (`Kroma`)**, **Ptyxis**, **Alacritty**, **Kitty**, **Ghostty**, **Starship**, **Fastfetch**, **Pywalfox**, **Papirus Icons**, **Hyprland**, **Sway**, **Niri**, **KDE KColorScheme**, **Neovim**, **VS Code**, **Discord**, and more.
- **Lightweight & Event-Driven**: Zero idle CPU polling (native `gsettings monitor` / `xfconf-query -m` / event-driven GTK main loop) and lazy tab initialization.

---

## Supported Desktop Environments & Window Managers

| Environment | Wallpaper Read/Set | Live Watcher | Native Integration |
| :--- | :--- | :--- | :--- |
| **GNOME / Budgie** | `gsettings` (incl. `.jxl` & XML slideshows) | `gsettings monitor` (0% idle CPU) | GTK4/3 `kroma.css`, `accent-color`, GNOME Shell `Kroma` theme |
| **KDE Plasma 5/6** | `plasma-apply-wallpaperimage` / `qdbus` / `appletsrc` | Lightweight watcher | `kcolorscheme` (`plasma-apply-colorscheme`), Qt5ct/Qt6ct, GTK4/3 |
| **Hyprland** | `swww` / `awww` / `hyprpaper` / `swaybg` | Lightweight watcher | `hyprland` template, GTK `settings.ini` + `kroma.css`, Portal |
| **Sway / Niri / Labwc / Wayland WMs** | `swww` / `awww` / `swaymsg` / `swaybg` / `wbg` | Lightweight watcher | `sway` / `niri` / `labwc` / `mango` / `scroll` templates, GTK + Portal |
| **XFCE** | `xfconf-query` | `xfconf-query -m` (0% idle CPU) | `xsettings` theme + icons, GTK4/3 `kroma.css` + `settings.ini` |
| **Cinnamon / MATE** | `gsettings` | `gsettings monitor` (0% idle CPU) | Native GTK/icon theme sync + `kroma.css` |
| **COSMIC** | `CosmicBackground/v1/all` | Lightweight watcher | `cosmic` template + GTK4/3 `kroma.css` |
| **i3 / bspwm / Openbox / Awesome / DWM (X11)** | `feh` / `nitrogen` / `xwallpaper` / `hsetroot` | Lightweight watcher | GTK4/3 `kroma.css` + `settings.ini`, all app templates |

---

## Installation

### Option A: AppImage (Portable, Zero Build)

Download `Kroma-v*-x86_64.AppImage` from [GitHub Releases](https://github.com/thatmechguy/kroma/releases/latest), make it executable, and run it:

```bash
curl -fsSL https://api.github.com/repos/thatmechguy/kroma/releases/latest \
  | grep -o 'https://[^"]*x86_64\.AppImage' \
  | head -n 1 \
  | xargs curl -fSL -o ~/Applications/Kroma.AppImage
chmod +x ~/Applications/Kroma.AppImage
~/Applications/Kroma.AppImage install   # Optional: creates .desktop launcher & icons
~/Applications/Kroma.AppImage           # Launch Kroma
```

*(Make sure `mkdir -p ~/Applications` exists first, or save the AppImage anywhere you prefer. Running `Kroma.AppImage install` registers a `.desktop` launcher pointing directly to your AppImage.)*

### Option B: Prebuilt Binary (Tarball)

Download the latest `kroma-v*-x86_64-linux.tar.gz` archive from the [GitHub Releases](https://github.com/thatmechguy/kroma/releases/latest) page, or run:

```bash
# Install runtime libraries first if not already present (GTK4 + Libadwaita)
curl -fsSL https://api.github.com/repos/thatmechguy/kroma/releases/latest \
  | grep -o 'https://[^"]*x86_64-linux\.tar\.gz' \
  | head -n 1 \
  | xargs curl -fSL -o /tmp/kroma.tar.gz

tar -xzf /tmp/kroma.tar.gz -C /tmp
/tmp/kroma-*/install-release.sh
rm -rf /tmp/kroma.tar.gz /tmp/kroma-*
```

Pass `--enable-watcher` to `/tmp/kroma-*/install-release.sh` to also enable the automatic wallpaper watcher daemon. Both `install-release.sh` and `install.sh` automatically create the application launcher (`~/.local/share/applications/dev.kroma.ThemeSwitcher.desktop`) and install scalable SVG + PNG icons.

### Option C: Build from Source

#### 1. Install Build & Runtime Dependencies

Kroma requires Rust (`cargo`) and GTK4 + Libadwaita development libraries.

#### Arch Linux / CachyOS / EndeavourOS / Manjaro
```bash
sudo pacman -S --needed base-devel rust pkgconf gtk4 libadwaita librsvg
# Optional: JPEG XL wallpaper support (GNOME default wallpapers) & GTK3 theme base
sudo pacman -S --needed libjxl adw-gtk-theme
```

#### Fedora / Nobara / RHEL-based
```bash
sudo dnf install gcc pkgconf-pkg-config rust cargo gtk4-devel libadwaita-devel librsvg2-tools
# Optional: JPEG XL support & GTK3 theme base
sudo dnf install libjxl-utils adw-gtk3-theme
```

#### Ubuntu / Debian / Pop!_OS / Mint
```bash
sudo apt update
sudo apt install build-essential pkg-config libgtk-4-dev libadwaita-1-dev librsvg2-bin curl
# Install Rust via rustup if not already installed:
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
# Optional: JPEG XL wallpaper decoding
sudo apt install libjxl-tools
```

#### openSUSE Tumbleweed / Leap
```bash
sudo zypper install gcc pkg-config rust cargo gtk4-devel libadwaita-devel rsvg-convert libjxl-tools
```

#### 2. Clone & Install Kroma

```bash
git clone https://github.com/thatmechguy/kroma.git
cd kroma
chmod +x install.sh
./install.sh
```

To also enable the automatic background wallpaper watcher (`kroma-watcher.service`):

```bash
./install.sh --enable-watcher
```

#### Manual Build (without `install.sh`)
```bash
cargo build --release
install -Dm755 target/release/kroma ~/.local/bin/kroma
kroma install              # Installs desktop entry & icons
kroma install --enable-watcher  # Optional: auto-theme whenever your wallpaper changes
```

> Make sure `~/.local/bin` is in your `$PATH` (add `export PATH="$HOME/.local/bin:$PATH"` to `~/.bashrc` or `~/.zshrc` if needed).

---

## Updating

### In-App One-Click Update (Recommended)

Click the **Update** icon in Kroma's header bar (or open the header menu → **Check for Updates**). Kroma automatically detects whether you are running the **AppImage** or a **native Linux binary**, downloads the matching asset from the latest GitHub Release, updates it in place, refreshes the `.desktop` entry, and lets you restart into the new version with one click.

You can also update directly from the terminal:

```bash
kroma update           # Check & update directly in place
kroma update --check   # Only check if a newer release is available
```

### Manual Update from GitHub Releases (Tarball)

Re-run the release installer to pull the latest version, replace `~/.local/bin/kroma`, refresh desktop integration, and automatically restart `kroma-watcher.service` if active:

```bash
curl -fsSL https://api.github.com/repos/thatmechguy/kroma/releases/latest \
  | grep -o 'https://[^"]*x86_64-linux\.tar\.gz' \
  | head -n 1 \
  | xargs curl -fSL -o /tmp/kroma.tar.gz

tar -xzf /tmp/kroma.tar.gz -C /tmp
/tmp/kroma-*/install-release.sh
rm -rf /tmp/kroma.tar.gz /tmp/kroma-*
```

### If Installed from Source (Git)

Pull the latest commits and re-run `./install.sh` (it automatically rebuilds, replaces `~/.local/bin/kroma`, refreshes icons/desktop entry, and restarts the watcher daemon if running):

```bash
cd kroma
git pull origin main
./install.sh
```

Your existing configuration (`~/.config/kroma/config.json`), enabled templates, and downloaded wallpapers are preserved across updates.

### Optional Desktop Extras

- **GNOME Shell Theme**: Install and enable the official **User Themes** GNOME Shell extension (`user-theme@gnome-shell-extensions.gcampax.github.com`) so GNOME Shell automatically loads Kroma's live `Kroma` shell theme.
- **Wayland Window Managers** (`Hyprland`, `Sway`, `Niri`, `Labwc`): Install `swww` (or `hyprpaper`/`swaybg`) for setting wallpapers from Wallhaven.
- **X11 Window Managers** (`i3`, `bspwm`, `Openbox`): Install `feh` or `nitrogen` for setting wallpapers.
- **Firefox / Pywalfox**: Install the `pywalfox` CLI + Firefox extension and enable the **Pywalfox** template in Kroma's **App Theming** tab.

---

## Usage

### Graphical Interface
Launch **Kroma** from your application launcher or run:
```bash
kroma
```

### Command-Line Interface
```bash
kroma                                            # Launch standalone GUI
kroma info                                       # Show detected DE/WM, wallpaper, active theme
kroma sync                                       # Match current wallpaper & apply everywhere
kroma sync --adaptive --scheme tonal-spot        # Generate Material 3 Tonal Spot scheme
kroma sync --adaptive --scheme vibrant           # Generate Noctalia Vibrant scheme
kroma apply "Tokyo-Night"                        # Apply a named palette + enabled kroma.* templates
kroma wallhaven search "minimal"                 # Search Wallhaven wallpapers
kroma wallhaven random "forest" --adaptive       # Fetch random wallpaper & theme your DE/WM
kroma templates list --source official           # List official kroma.* app & compositor templates
kroma templates enable hyprland                  # Enable a compositor or app template
kroma install --enable-watcher                   # Install launcher & systemd watcher daemon
kroma reset                                      # Restore default theme overrides
```

---

## Uninstall

```bash
kroma reset
systemctl --user disable --now kroma-watcher.service 2>/dev/null || true
rm -f ~/.local/bin/kroma \
      ~/.local/share/applications/dev.kroma.ThemeSwitcher.desktop \
      ~/.local/share/icons/hicolor/scalable/apps/dev.kroma.ThemeSwitcher.svg \
      ~/.local/share/icons/hicolor/scalable/apps/kroma.svg \
      ~/.local/share/icons/hicolor/128x128/apps/dev.kroma.ThemeSwitcher.png \
      ~/.local/share/icons/hicolor/256x256/apps/dev.kroma.ThemeSwitcher.png \
      ~/.config/systemd/user/kroma-watcher.service
```

---

## License

MIT — see [LICENSE](LICENSE).
