Name:           wallex
Version:        1.1.0
Release:        1%{?dist}
Summary:        Native Linux GTK4 & Libadwaita wallpaper studio
License:        MIT
URL:            https://github.com/Urxfather/Wallex

Requires:       gtk4
Requires:       libadwaita
Requires:       sqlite-libs
Requires:       hicolor-icon-theme

%description
Wallex is a native Linux desktop wallpaper application written in Rust with
GTK4, Libadwaita, and SQLite. It features a live adaptive frosted-glass
sidebar, full-resolution wallpaper preview, category browsing, search and
filtering, one-click desktop background application, offline mode, and
configurable LRU cache management.

%install
rm -rf %{buildroot}
install -Dm0755 %{_sourcedir}/wallex %{buildroot}%{_bindir}/wallex
install -Dm0644 %{_sourcedir}/assets/io.wallex.Desktop.desktop %{buildroot}%{_datadir}/applications/io.wallex.Desktop.desktop
install -Dm0644 %{_sourcedir}/assets/icons/hicolor/scalable/apps/io.wallex.Desktop.svg %{buildroot}%{_datadir}/icons/hicolor/scalable/apps/io.wallex.Desktop.svg
mkdir -p %{buildroot}%{_datadir}/wallex/assets
cp -a %{_sourcedir}/assets/. %{buildroot}%{_datadir}/wallex/assets/
rm -f %{buildroot}%{_datadir}/wallex/assets/io.wallex.Desktop.desktop

%post
/usr/bin/gtk-update-icon-cache -f -t %{_datadir}/icons/hicolor >/dev/null 2>&1 || :
/usr/bin/update-desktop-database %{_datadir}/applications >/dev/null 2>&1 || :

%postun
/usr/bin/gtk-update-icon-cache -f -t %{_datadir}/icons/hicolor >/dev/null 2>&1 || :
/usr/bin/update-desktop-database %{_datadir}/applications >/dev/null 2>&1 || :

%files
%{_bindir}/wallex
%{_datadir}/applications/io.wallex.Desktop.desktop
%{_datadir}/icons/hicolor/scalable/apps/io.wallex.Desktop.svg
%{_datadir}/wallex/assets

%changelog
* Wed Dec 09 2026 Wallex Contributors <noreply@github.com> - 1.1.0-1
- Add Category management in Admin Console
- Add Offline startup choice (Downloads vs Continue Offline) and auto-reconnect
- Add configurable Settings LRU cache limit (100 MB - 1 GB)
- Harden ingestion upload streaming, timeouts, retries, and SHA-256 reconciliation
