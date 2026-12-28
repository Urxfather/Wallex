<div align="center">

<img src="assets/icons/hicolor/scalable/apps/io.wallex.Desktop.svg" width="84" height="84" alt="Wallex Icon" />

# ✨ Wallex

**A fast, native Linux wallpaper studio built with Rust, GTK4, and Libadwaita.**

Discover curated, community, and live 4K wallpapers, organize by theme, and apply backgrounds cleanly across GNOME & Linux desktops — featuring a live adaptive frosted-glass sidebar.

[![Version](https://img.shields.io/badge/Version-v2.0.1-2563eb?style=flat-square)](https://github.com/Urxfather/Wallex/releases/tag/v2.0.1)
[![Platform](https://img.shields.io/badge/Linux-Snap%20%7C%20RPM%20%7C%20AppImage%20%7C%20DEB-3584e4?style=flat-square&logo=linux&logoColor=white)](#-download--install)
[![Built With](https://img.shields.io/badge/Built%20with-Rust%20%2B%20GTK4-f97316?style=flat-square&logo=rust&logoColor=white)](#-building-from-source)
[![License](https://img.shields.io/badge/License-MIT-22c55e?style=flat-square)](#-license)

</div>

---

## 📦 Download & Install

Download the latest **Snap (`v2.0.1`)** from [**GitHub Releases (`v2.0.1`)**](https://github.com/Urxfather/Wallex/releases/tag/v2.0.1), or grab **RPM / AppImage / DEB (`v2.0.0`)** from [**GitHub Releases (`v2.0.0`)**](https://github.com/Urxfather/Wallex/releases/tag/v2.0.0):

| Format | Target | Download |
| :--- | :--- | :--- |
| 🟣 **Snap (`v2.0.1`)** | Strict-confined Linux (`amd64`) | [**Snap Store (`wallex`)**](https://snapcraft.io/wallex) · [**`wallex_2.0.1_amd64.snap`**](https://github.com/Urxfather/Wallex/releases/download/v2.0.1/wallex_2.0.1_amd64.snap) |
| 📦 **RPM Package (`v2.0.0`)** | Fedora (`x86_64`) | [**`wallex-2.0.0-1.fc45.x86_64.rpm`**](https://github.com/Urxfather/Wallex/releases/download/v2.0.0/wallex-2.0.0-1.fc45.x86_64.rpm) |
| 🚀 **AppImage (`v2.0.0`)** | Portable Linux (`x86_64`) | [**`Wallex-2.0.0-x86_64.AppImage`**](https://github.com/Urxfather/Wallex/releases/download/v2.0.0/Wallex-2.0.0-x86_64.AppImage) |
| 🐧 **DEB Package (`v2.0.0`)** | Debian / Ubuntu (`amd64`) | [**`wallex_2.0.0_amd64.deb`**](https://github.com/Urxfather/Wallex/releases/download/v2.0.0/wallex_2.0.0_amd64.deb) |
| 🧊 **Flatpak (Flathub)** | Cross-Distro Linux (`x86_64`) | [**Manifest & Metadata (`io.wallex.Desktop`)**](packaging/flatpak/io.wallex.Desktop.yml) |

### Quick Install

**Snap (strict confinement — [View on Snap Store](https://snapcraft.io/wallex)):**

[![Get it from the Snap Store](https://snapcraft.io/en/dark/install.svg)](https://snapcraft.io/wallex)

```bash
# Install from the Snap Store (latest/stable):
sudo snap install wallex
snap run wallex

# Or install the downloaded release artifact locally:
sudo snap install --dangerous ./wallex_2.0.1_amd64.snap
```

**Flatpak (Flathub — pending approval / local build):**
```bash
# Once published on Flathub:
flatpak install flathub io.wallex.Desktop
flatpak run io.wallex.Desktop

# Or build locally from source:
./scripts/build-flatpak.sh
flatpak install --user dist/io.wallex.Desktop-2.0.0-x86_64.flatpak
```

**Fedora (RPM):**
```bash
sudo dnf install ./wallex-2.0.0-1.fc45.x86_64.rpm
```

**Portable Linux (AppImage):**
```bash
chmod +x Wallex-2.0.0-x86_64.AppImage
./Wallex-2.0.0-x86_64.AppImage
```

**Debian / Ubuntu (DEB):**
```bash
sudo apt install ./wallex_2.0.0_amd64.deb
```

*(Optional)* For hardware-composited GNOME Wayland live video wallpapers:
```bash
/usr/libexec/wallex/setup-waywallen.sh
```

---

## 📸 Screenshots

### 🔍 Explore Dashboard
**Explore:** Discover and browse wallpapers in one place.

![Explore Dashboard](assets/screenshots/explore-dashboard.gif)

---

### 🗂️ Categories
**Categories:** Find wallpapers through organized categories.

![Categories Dashboard](assets/screenshots/categories.png)

---

### 🎬 Live Wallpapers
**Live Wallpapers:** Enjoy animated wallpapers on your desktop.

![Live Wallpapers Dashboard](assets/screenshots/live-wallpapers.png)

---

### 🌐 Community
**Community:** Discover wallpapers and connect with the community.

![Community Dashboard](assets/screenshots/community.png)

---

### 💻 My Devices
**My Devices:** View and manage your connected devices.

![My Devices Dashboard](assets/screenshots/my-devices.png)

---

## 🌟 What's in Wallex v2.0.0

- 🎨 **Adaptive Frosted-Glass Sidebar** — Dynamically tints the sidebar glass from hovered, scrolled, or previewed wallpapers in real time.
- 🔍 **Explore & Full-Resolution Previews** — Fast browsing across curated, community, and local collections with crisp high-resolution previews and **New** badges.
- 🗂️ **Organized Categories** — Browse wallpapers across themed categories with synchronized live counts and custom category creation in Admin.
- 🎬 **Live Video Wallpapers (MP4 & WebM)** — Hardware-accelerated desktop playback powered by [Waywallen](https://github.com/waywallen/waywallen) with newest-first ordering, `New` badges, and immediate refresh after publishing.
- 🔊 **Smart GNOME Desktop Audio** — Live wallpaper audio automatically plays only when viewing the bare GNOME desktop, and immediately mutes over application windows, Overview, App Grid, Alt+Tab, notifications, and lock screens without interrupting video playback.
- ⚡ **Faster Uploads & Bulk Folder Import** — Upload entire live wallpaper folders in one queue with automatic frame thumbnails, speed/ETA telemetry, cancel, and retry.
- 📴 **Offline Mode & Cache Control** — Graceful offline startup switcher (**Downloads** / **Continue Offline**) and configurable LRU cache limit (**100 MB – 1 GB**) in Settings.

---

## 🛠️ Building from Source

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

---

## 📄 License

Licensed under the **MIT License**.  
Waywallen and `waywallen-display` (`waywallen-gnome`) notices are located in [`assets/licenses/`](assets/licenses/).
