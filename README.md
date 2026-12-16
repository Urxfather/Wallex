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
- 🎬 **True 4K Live Video Wallpapers (MP4 & WebM)** — Includes a curated collection of **15 trending true 4K (`3840 × 2160`) live wallpapers** spanning anime, cyberpunk, futuristic cities, space, nature, relaxing scenery, abstract art, and gaming — powered by [Waywallen](https://github.com/waywallen/waywallen) + `waywallen-gnome` on Fedora GNOME Wayland, with optional audio (**With Audio** / **Without Audio** silent default, live volume & mute), **Apply**, and **Stop & Restore Static**.
- 🖼️ **Automatic Preview Thumbnails** — Uploading a video or static wallpaper automatically generates a clean, bright preview thumbnail with zero manual prep (skipping black or blank intro frames on videos and preserving image aspect ratios). Prefer your own image? Picking a custom thumbnail remains available anytime.
- ⚡ **Smart Performance & GPU Compositing** — GPU Vulkan YUV→RGB shader compositing and hardware-decode probing (`vulkan` / `vaapi` / automatic `sw` fallback), auto-pause on fullscreen apps, screen lock, sleep, and optional battery mode (with legacy GTK4 fallback if Waywallen is not installed).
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

1. Download `wallex-1.3.0-7.fc45.x86_64.rpm` from the [**GitHub Releases**](https://github.com/Urxfather/Wallex/releases) page.
2. Install (or upgrade an older version) with `dnf`:

```bash
sudo dnf install ./wallex-1.3.0-7.fc45.x86_64.rpm
```

3. Launch **Wallex** from your GNOME app grid or terminal:

```bash
wallex
```

4. *(Optional)* Set up hardware-accelerated GNOME Wayland live video wallpapers:

```bash
/usr/libexec/wallex/setup-waywallen.sh
```

> 💡 Removing the package (`sudo dnf remove wallex`) keeps all your saved wallpapers, favorites, downloaded 4K loops, and preferences untouched.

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

#### Live Wallpaper Engine Setup (Waywallen on Fedora GNOME Wayland)
For native GNOME Shell Wayland video wallpapers behind desktop windows and icons:
```bash
./scripts/setup-waywallen.sh
```
This installs the official MIT-licensed **Waywallen** (`v0.6.3`) runtime and **waywallen-gnome** (`v0.4.9`, `org.waywallen.gnome@waywallen.io`) GNOME Shell extension and disables conflicting legacy extensions.
> **Notes on Fedora 45 Wayland & NVIDIA:**
> - If `org.waywallen.gnome@waywallen.io` was just installed for the first time, log out and log back in once so GNOME Shell Wayland loads the new extension.
> - On NVIDIA RTX laptops without `nvidia-vaapi-driver` or `VK_KHR_video_decode_queue`, `waywallen-video-renderer` automatically falls back to CPU H.264 decoding (`sw`) while continuing GPU Vulkan YUV→RGB shading and DMA-BUF compositing. Optionally install `nvidia-vaapi-driver` if VA-API decode acceleration is desired.

---

## 🔧 Admin & Catalog Sync

Wallex ships with an isolated **Admin Console** (`wallex --admin` or `Ctrl+Shift+A`) for managing categories, direct ImageKit uploads, Live Wallpaper video uploads, automatic or custom thumbnail previews, and online-source imports.  
See [tools/ingestion/worker/README.md](tools/ingestion/worker/README.md) for Cloudflare Worker & D1 setup details.

---

## 📄 License

Licensed under the **MIT License**.  
Waywallen and `waywallen-display` (`waywallen-gnome`) components/notices are copyright (c) 2026 hypengw under the **MIT License** (`assets/licenses/`).
