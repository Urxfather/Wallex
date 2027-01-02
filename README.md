<div align="center">

<img src="assets/banner.png" width="100%" alt="Wallex — Native Linux Wallpaper Studio Banner" />

<br />
<br />

<img src="data/icons/hicolor/scalable/apps/io.wallex.Desktop.svg" width="88" height="88" alt="Wallex Adwaita Icon" />

# ✨ Wallex

### **Your Desktop, Your Style. — Discover. Personalize. Transform.**

A fast, native Linux wallpaper studio built with **Rust**, **GTK4**, and **Libadwaita** — featuring an adaptive frosted-glass sidebar, 4K static & live video wallpapers, Smart GNOME Desktop Audio, and strict-confined portal integration.

<p>
  <a href="https://github.com/Urxfather/Wallex/releases/tag/v2.0.1">
    <img src="https://img.shields.io/github/v/release/Urxfather/Wallex?style=for-the-badge&color=2563eb&label=Release" alt="Latest Release" />
  </a>
  <a href="https://snapcraft.io/wallex">
    <img src="https://img.shields.io/badge/Snap_Store-wallex-82BEA0?style=for-the-badge&logo=snapcraft&logoColor=white" alt="Snap Store" />
  </a>
  <a href="https://github.com/Urxfather/Wallex/releases">
    <img src="https://img.shields.io/github/downloads/Urxfather/Wallex/total?style=for-the-badge&color=7c3aed&label=Downloads" alt="GitHub Downloads" />
  </a>
  <a href="#-building-from-source">
    <img src="https://img.shields.io/badge/Rust-GTK4_%2B_Libadwaita-f97316?style=for-the-badge&logo=rust&logoColor=white" alt="Built with Rust + GTK4 + Libadwaita" />
  </a>
  <a href="#-license">
    <img src="https://img.shields.io/github/license/Urxfather/Wallex?style=for-the-badge&color=22c55e" alt="MIT License" />
  </a>
</p>

<p>
  <a href="#-download--install"><strong>📦 Install</strong></a> &nbsp;·&nbsp;
  <a href="#-live-demo--screenshots"><strong>🎬 Live Demo</strong></a> &nbsp;·&nbsp;
  <a href="#-key-features"><strong>🌟 Features</strong></a> &nbsp;·&nbsp;
  <a href="#%EF%B8%8F-architecture--tech-stack"><strong>🧱 Tech Stack</strong></a> &nbsp;·&nbsp;
  <a href="#%EF%B8%8F-building-from-source"><strong>🛠️ Build from Source</strong></a>
</p>

</div>

---

## 📦 Download & Install

### 🟣 Recommended — Snap Store (`v2.0.1`, Strict Confinement)

<div align="left">
  <a href="https://snapcraft.io/wallex">
    <img src="https://snapcraft.io/en/dark/install.svg" alt="Get it from the Snap Store" />
  </a>
</div>

```bash
sudo snap install wallex
snap run wallex
```

### 📋 All Distribution Packages

| Format | Target | Version | Download |
| :--- | :--- | :---: | :--- |
| 🟣 **Snap** | Strict-confined Linux (`amd64`) | `v2.0.1` | [**Snap Store (`wallex`)**](https://snapcraft.io/wallex) · [**`wallex_2.0.1_amd64.snap`**](https://github.com/Urxfather/Wallex/releases/download/v2.0.1/wallex_2.0.1_amd64.snap) |
| 📦 **RPM** | Fedora (`x86_64`) | `v2.0.0` | [**`wallex-2.0.0-1.fc45.x86_64.rpm`**](https://github.com/Urxfather/Wallex/releases/download/v2.0.0/wallex-2.0.0-1.fc45.x86_64.rpm) |
| 🚀 **AppImage** | Portable Linux (`x86_64`) | `v2.0.0` | [**`Wallex-2.0.0-x86_64.AppImage`**](https://github.com/Urxfather/Wallex/releases/download/v2.0.0/Wallex-2.0.0-x86_64.AppImage) |
| 🐧 **DEB** | Debian / Ubuntu (`amd64`) | `v2.0.0` | [**`wallex_2.0.0_amd64.deb`**](https://github.com/Urxfather/Wallex/releases/download/v2.0.0/wallex_2.0.0_amd64.deb) |
| 🧊 **Flatpak** | Cross-Distro Linux (`x86_64`) | `v2.0.0` | [**Manifest (`io.wallex.Desktop`)**](packaging/flatpak/io.wallex.Desktop.yml) |

<details>
<summary><strong>⚡ Quick Install Commands (RPM, AppImage, DEB, Flatpak & Live Wallpaper Setup)</strong></summary>

<br />

**Local Snap Artifact (`v2.0.1`):**
```bash
sudo snap install --dangerous ./wallex_2.0.1_amd64.snap
snap run wallex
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

**Flatpak (Local Build):**
```bash
./scripts/build-flatpak.sh
flatpak install --user dist/io.wallex.Desktop-2.0.0-x86_64.flatpak
```

*(Optional)* **Hardware-composited GNOME Wayland live video wallpapers:**
```bash
/usr/libexec/wallex/setup-waywallen.sh
```

</details>

---

## 🎬 Live Demo & Screenshots

### 🔍 Explore Dashboard *(Animated Walkthrough)*

> Discover and browse curated, community, and local wallpapers in one unified gallery with real-time adaptive frosted-glass theming.

<div align="center">
  <img src="assets/screenshots/explore-dashboard.gif" width="100%" alt="Wallex Explore Dashboard Animated Demo" />
</div>

<br />

<table>
  <tr>
    <td width="50%" valign="top">
      <h4>🗂️ Categories</h4>
      <p>Find wallpapers through organized themes with live counts and newest-first previews.</p>
      <img src="assets/screenshots/categories.png" width="100%" alt="Categories Dashboard" />
    </td>
    <td width="50%" valign="top">
      <h4>🎬 Live Wallpapers</h4>
      <p>Enjoy hardware-accelerated 4K MP4/WebM animated wallpapers on your desktop.</p>
      <img src="assets/screenshots/live-wallpapers.png" width="100%" alt="Live Wallpapers Dashboard" />
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <h4>🌐 Community & My Media</h4>
      <p>Explore community picks or import local images &amp; MP4s privately on your PC.</p>
      <img src="assets/screenshots/community.png" width="100%" alt="Community Dashboard" />
    </td>
    <td width="50%" valign="top">
      <h4>💻 My Devices</h4>
      <p>View active display wallpaper state and manage connected monitors.</p>
      <img src="assets/screenshots/my-devices.png" width="100%" alt="My Devices Dashboard" />
    </td>
  </tr>
</table>

---

## 🌟 Key Features

<table>
  <tr>
    <td width="50%" valign="top">
      <h4>🎨 Adaptive Frosted-Glass Sidebar</h4>
      <p>Dynamically tints the sidebar glass in OKLab color space from hovered, scrolled, or previewed wallpapers — with <strong>Expanded</strong>, <strong>Compact</strong>, and <strong>Collapsed</strong> modes.</p>
    </td>
    <td width="50%" valign="top">
      <h4>🎬 Hardware Live Wallpapers</h4>
      <p>4K MP4 &amp; WebM desktop playback powered by <a href="https://github.com/waywallen/waywallen">Waywallen</a> with Vulkan/VA-API decode, <code>New</code> badges, and smooth in-app previews.</p>
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <h4>🔊 Smart GNOME Desktop Audio</h4>
      <p>Audio plays automatically only when viewing the bare GNOME desktop, and mutes instantly over windows, Overview, App Grid, Alt+Tab, and lock screens.</p>
    </td>
    <td width="50%" valign="top">
      <h4>🔒 Strict Confinement &amp; Portals</h4>
      <p>Applies wallpapers safely via <code>org.freedesktop.portal.Wallpaper</code> with Wayland/X11 parent-window association and keyring-backed credential storage.</p>
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <h4>💾 Local-First My Media</h4>
      <p>Import personal images, folders, and local MP4 live wallpapers directly on your PC — never auto-uploaded to external servers.</p>
    </td>
    <td width="50%" valign="top">
      <h4>📴 Offline Mode &amp; LRU Cache</h4>
      <p>Automatic offline detection (<strong>Downloads</strong> / <strong>Continue Offline</strong>) and configurable LRU cache limit (<strong>100 MB – 1 GB</strong>) in Settings.</p>
    </td>
  </tr>
</table>

---

## 🧱 Architecture & Tech Stack

| Layer | Technology |
| :--- | :--- |
| **Language** | Rust (2021 Edition) |
| **UI Toolkit** | GTK4 (`gtk4-rs`) + Libadwaita (`libadwaita-rs`) |
| **Local Storage** | SQLite (`rusqlite`) + LRU Disk Thumbnail Cache |
| **Live Engine** | [Waywallen](https://github.com/waywallen/waywallen) + GNOME Shell Extension (`desktopAudio.js`) |
| **Sandboxing** | XDG Desktop Portals (`SetWallpaperFile`), Snap `core24`, Flatpak |

---

## 🛠️ Building from Source

#### 1. Install Dependencies (Fedora)
```bash
sudo dnf install gtk4-devel libadwaita-devel graphene-devel sqlite-devel rust cargo
```

#### 2. Clone, Build & Run
```bash
git clone https://github.com/Urxfather/Wallex.git
cd Wallex
cargo build --release
./target/release/wallex
```

---

## 📄 License

Licensed under the **MIT License** — see [`LICENSE`](LICENSE) for details.  
Waywallen and `waywallen-display` notices are located in [`assets/licenses/`](assets/licenses/).

<div align="center">
  <br />
  <sub>Built with ❤️ for the Linux desktop · <a href="https://github.com/Urxfather/Wallex/stargazers">⭐ Star Wallex on GitHub</a></sub>
</div>
