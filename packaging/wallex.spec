Name:           wallex
Version:        2.0.0
Release:        1%{?dist}
Summary:        Native Linux GTK4 & Libadwaita wallpaper studio
License:        MIT
URL:            https://github.com/Urxfather/Wallex

Requires:       gtk4
Requires:       libadwaita
Requires:       sqlite-libs
Requires:       hicolor-icon-theme
Recommends:     ffmpeg
Suggests:       nvidia-vaapi-driver

%description
Wallex is a native Linux desktop wallpaper application written in Rust with
GTK4, Libadwaita, and SQLite. It features a live adaptive frosted-glass
sidebar, full-resolution wallpaper preview, category browsing, search and
filtering, one-click desktop background application, offline mode,
configurable LRU cache management, and Live Video Wallpapers powered by
Waywallen (GNOME Shell Wayland DMA-BUF engine) with optional original audio
and safe GTK4 fallback.

%install
rm -rf %{buildroot}
install -Dm0755 %{_sourcedir}/wallex %{buildroot}%{_bindir}/wallex
install -Dm0755 %{_sourcedir}/setup-waywallen.sh %{buildroot}%{_libexecdir}/wallex/setup-waywallen.sh
install -Dm0644 %{_sourcedir}/assets/licenses/WAYWALLEN-MIT.txt %{buildroot}%{_datadir}/licenses/%{name}/WAYWALLEN-MIT.txt
install -Dm0644 %{_sourcedir}/assets/licenses/WAYWALLEN-DISPLAY-MIT.txt %{buildroot}%{_datadir}/licenses/%{name}/WAYWALLEN-DISPLAY-MIT.txt
install -Dm0644 %{_sourcedir}/assets/io.wallex.Desktop.desktop %{buildroot}%{_datadir}/applications/io.wallex.Desktop.desktop
install -Dm0644 %{_sourcedir}/assets/icons/hicolor/scalable/apps/io.wallex.Desktop.svg %{buildroot}%{_datadir}/icons/hicolor/scalable/apps/io.wallex.Desktop.svg
mkdir -p %{buildroot}%{_datadir}/wallex/assets
cp -a %{_sourcedir}/assets/. %{buildroot}%{_datadir}/wallex/assets/
rm -f %{buildroot}%{_datadir}/wallex/assets/io.wallex.Desktop.desktop
rm -rf %{buildroot}%{_datadir}/wallex/assets/screenshots %{buildroot}%{_datadir}/wallex/assets/demo
# Note: GNOME extensions are staged under %{_datadir}/wallex/assets/gnome-shell-extension/
# rather than installed system-wide into %{_datadir}/gnome-shell/extensions/, preventing
# automatic conflicts with Waywallen (org.waywallen.gnome@waywallen.io).

%post
/usr/bin/gtk-update-icon-cache -f -t %{_datadir}/icons/hicolor >/dev/null 2>&1 || :
/usr/bin/update-desktop-database %{_datadir}/applications >/dev/null 2>&1 || :

%postun
/usr/bin/gtk-update-icon-cache -f -t %{_datadir}/icons/hicolor >/dev/null 2>&1 || :
/usr/bin/update-desktop-database %{_datadir}/applications >/dev/null 2>&1 || :

%files
%{_bindir}/wallex
%{_libexecdir}/wallex/setup-waywallen.sh
%{_datadir}/licenses/%{name}/WAYWALLEN-MIT.txt
%{_datadir}/licenses/%{name}/WAYWALLEN-DISPLAY-MIT.txt
%{_datadir}/applications/io.wallex.Desktop.desktop
%{_datadir}/icons/hicolor/scalable/apps/io.wallex.Desktop.svg
%{_datadir}/wallex/assets

%changelog
* Sat Dec 26 2026 Wallex Contributors <noreply@github.com> - 2.0.0-1
- Release Wallex v2.0.0 across RPM, AppImage, and DEB packages
- Sort live wallpapers newest-first with 7-day New badges and immediate UI refresh after upload
- Add GNOME Desktop-Only smart live wallpaper audio (auto-plays on visible desktop, auto-mutes over windows, Overview, Alt+Tab, notifications, and lock screen)
- Add bulk folder live wallpaper upload, streaming progress/ETA speed improvements, and reliable thumbnail generation
- Add in-app media preview dialog and hardened Waywallen/Blur my Shell desktop integration

* Wed Dec 16 2026 Wallex Contributors <noreply@github.com> - 1.3.0-7
- Add 15 verified 4K (3840x2160) Live Wallpapers across anime, cyberpunk, sci-fi, space, nature, abstract, and gaming themes
- Fix automatic thumbnail generation for both video and static wallpapers (non-black frame detection, aspect-ratio preservation, optional custom override, clear error handling)
- Fix Worker thumbnail URL query-parameter formatting and repair existing D1 thumbnail URLs
- Sync Live Wallpapers gallery and Admin Live Panel with Cloudflare Worker + ImageKit online catalog

* Sun Dec 13 2026 Wallex Contributors <noreply@github.com> - 1.3.0-6
- Fix Blur my Shell DockSurface background manager discovery (dash.bg_manager instead of nonexistent dash.blur.bg_manager)
- Invalidate DualKawaseBlurEffect/ShaderEffect static blur cache and set _bms_live_input on active live wallpaper surfaces
- Guard disposed overview Clutter.Clone entries during shell relayouts

* Sun Dec 13 2026 Wallex Contributors <noreply@github.com> - 1.3.0-5
- Fix login-time dock/taskbar Blur my Shell background sync via override-style/show signals and healthy clone checks
- Fix top panel showing Render/Live Wallpaper on empty desktop by wrapping Shell.WindowTracker.focus_app and clearing Mutter input focus via unset_input_focus

* Sun Dec 13 2026 Wallex Contributors <noreply@github.com> - 1.3.0-4
- Fix login-time dock/taskbar Blur my Shell background synchronization when DashBlur initializes after Waywallen enablement
- Prevent Waywallen renderer window from taking focus or leaking io.github.waywallen.WaywallenRenderer into the GNOME top panel

* Sat Dec 12 2026 Wallex Contributors <noreply@github.com> - 1.3.0-3
- Synchronize Waywallen GNOME 51.1 desktop actors on session unlock, monitor changes, and late actor swaps
- Synchronize Blur my Shell panel, dock/taskbar, notification center, and status area background clones on live attach and Restore on Login

* Fri Dec 11 2026 Wallex Contributors <noreply@github.com> - 1.3.0-2
- Fix live wallpaper disappearing from desktop after GNOME lock/unlock (D-Bus ScreenSaver/logind events + full desktop readiness checks + clean reattachment)
- Fix black desktop after logout/login (pre-Shell systemd login sanitizer, session readiness wait, safe startup state machine + rollback)

* Fri Dec 11 2026 Wallex Contributors <noreply@github.com> - 1.3.0-1
- Integrate Waywallen v0.6.3 + waywallen-gnome v0.4.9 as primary GNOME Wayland Live Wallpaper engine
- Disable Waywallen GNOME extension on static wallpaper apply & live stop to prevent black background fallback
- Implement bounded renderer crash recovery (max 3 retries, cooldown, static restore fallback) and XDG_SESSION_ID propagation
- Implement WebSocket protobuf control client (library auto-detect/scan, live volume, hwdec, auto-replay)
- Enforce single-engine exclusivity and safe migration from legacy GTK4 fallback renderer
- Stage official MIT license notices for Waywallen and waywallen-display; remove silent extension conflict

* Wed Dec 09 2026 Wallex Contributors <noreply@github.com> - 1.2.0-1
- Add complete Live Wallpaper system (MP4/WebM gallery, video preview, audio/silent modes)
- Add dedicated Admin Console Live Wallpapers management & upload workflow
- Add GNOME Wayland background extension & power/lock/fullscreen auto-pause
- Add Category management in Admin Console
- Add Offline startup choice (Downloads vs Continue Offline) and auto-reconnect
- Add configurable Settings LRU cache limit (100 MB - 1 GB)
- Harden ingestion upload streaming, timeouts, retries, and SHA-256 reconciliation
