<div align="center">

<img src="assets/icons/hicolor/scalable/apps/io.wallex.Desktop.svg" width="84" height="84" alt="Wallex Icon" />

# ✨ Wallex

**A fast, native Linux wallpaper studio built with Rust, GTK4, and Libadwaita.**

Discover curated and community wallpapers, browse by theme, preview in full resolution, and apply backgrounds to your Linux desktop in one click — all with a frosted-glass interface that adapts live to the colors of your wallpapers.

[![Platform](https://img.shields.io/badge/Platform-Fedora%20%2F%20Linux-3584e4?style=flat-square&logo=linux&logoColor=white)](#installation-on-fedora)
[![Built With](https://img.shields.io/badge/Built%20with-Rust%20%2B%20GTK4-f97316?style=flat-square&logo=rust&logoColor=white)](#building-from-source)
[![License](https://img.shields.io/badge/License-MIT-22c55e?style=flat-square)](#license)

</div>

---

## 🌟 Highlights

- 🎨 **Adaptive Frosted-Glass Sidebar** — Smoothly samples colors from the wallpaper you hover, scroll past, or preview to tint the sidebar in real time.
- 🎬 **Live Video Wallpapers (MP4 & WebM)** — Dedicated **Live Wallpapers** gallery with video thumbnails, looping previews, optional original audio (**With Audio** / **Without Audio** silent default, volume & mute), and one-click **Apply** / **Stop & Restore Static** on Fedora GNOME Wayland.
- ⚡ **Smart Performance Management** — Hardware-accelerated decoding where supported (NVIDIA NVDEC / GStreamer) with automatic software fallback, plus auto-pause on fullscreen apps, screen lock, sleep, and optional battery mode.
- 🖼️ **Explore & Full-Resolution Preview** — Browse Curated, Community, and local My Media wallpapers in an adaptive or 16:10 grid, and inspect full-resolution artwork with keyboard navigation (`←` / `→` / `Esc`).
- 🗂️ **Theme Categories** — Jump straight into collections like *Abstract*, *Anime*, *Linux*, *Architecture*, *Minimal*, *Nature*, *Space*, and more.
- 🔍 **Instant Search & Filtering** — Filter by source, category, tags, or search terms from the floating bottom dock.
- ⚡ **One-Click Desktop Apply** — Sets your desktop background cleanly across GNOME and Linux desktop sessions, with support for light/dark URI sync and fit modes.
- 📴 **Offline Mode & Smart Cache** — Detects offline startups with a choice to open **Downloads** or **Continue Offline** using only cached wallpapers, plus a configurable LRU cache limit (**100 MB – 1 GB**) in Settings.
- 📁 **Local My Media & Favorites** — Import your own wallpaper folders without uploading them, bookmark favorites, and manage local downloads.

---

## 📸 Screenshots

### 🏠 Explore Dashboard
![Wallex Explore Dashboard](docs/screenshots/explore.png)

### 🎬 Live Wallpapers & Audio Controls
![Wallex Live Wallpapers](docs/screenshots/live-wallpapers.png)

### ▶️ Live Video Preview
![Wallex Live Video Preview](docs/screenshots/live-preview.png)

### 🗂️ Category Browsing
![Wallex Categories](docs/screenshots/categories.png)

### 🔍 Search & Category Filtering
![Wallex Search and Filtering](docs/screenshots/search-filter.png)

### 🖼️ Full-Resolution Preview
![Wallex Wallpaper Preview](docs/screenshots/preview.png)

### 🌐 Community & My Media
![Wallex Community](docs/screenshots/community.png)

### ⚙️ Settings & Cache Control
![Wallex Settings](docs/screenshots/settings.png)

---

## 📦 Installation on Fedora

### Option 1: Install the Fedora RPM (Recommended)

1. Download the latest `.rpm` package from the [**GitHub Releases**](https://github.com/Urxfather/Wallex/releases) page.
2. Install it with `dnf`:

```bash
sudo dnf install ./wallex-*.x86_64.rpm
```

3. Launch **Wallex** from your GNOME app grid or terminal:

```bash
wallex
```

> 💡 Uninstalling the RPM removes only the application files — your saved wallpapers, favorites, and settings remain safe.

---

### Option 2: Build from Source

#### Requirements (Fedora)
```bash
sudo dnf install gtk4-devel libadwaita-devel graphene-devel sqlite-devel rust cargo
```

#### Build & Run
```bash
git clone https://github.com/Urxfather/Wallex.git
cd Wallex
cargo build --release
./target/release/wallex
```

#### Optional: Install Desktop Launcher & Icon Locally
```bash
./scripts/install-local-icon.sh
```

---

## 🔧 Admin & Catalog Sync

Wallex ships with an isolated **Admin Console** (`wallex --admin` or `Ctrl+Shift+A`) for managing categories, direct ImageKit uploads, and online-source imports.  
See [tools/ingestion/worker/README.md](tools/ingestion/worker/README.md) for Cloudflare Worker & D1 setup details.

---

## 📄 License

Licensed under the **MIT License**.
