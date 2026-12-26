pub const WALLEX_CSS: &str = r#"
/* ==========================================================================
   WALLEX — Native GTK4 / Libadwaita Dark Charcoal & Frosted-Glass Theme
   ========================================================================== */

window.wallex-root,
window.wallex-root.csd {
    font-family: "Inter", "Adwaita Sans", "Cantarell", "Noto Sans", sans-serif;
    font-size: 13px;
    background-color: #131418;
    color: rgba(255, 255, 255, 0.92);
    border-radius: 8px;
}

window.wallex-root > contents {
    border-radius: 8px;
}

window.wallex-root.csd:not(.maximized):not(.fullscreen) > contents {
    box-shadow: none;
}

window.wallex-root.maximized,
window.wallex-root.maximized > contents,
window.wallex-root.fullscreen,
window.wallex-root.fullscreen > contents {
    border-radius: 0px;
    box-shadow: none;
}

window.wallex-root.wallex-light,
window.wallex-root.wallex-light.csd {
    background-color: #f1f4f9;
    color: #171921;
}

/* Typography Hierarchy */
window.wallex-root .title-3 {
    font-size: 16.5px;
    font-weight: 700;
    letter-spacing: -0.018em;
}

window.wallex-root .title-4 {
    font-size: 13.5px;
    font-weight: 650;
    letter-spacing: -0.01em;
}

window.wallex-root .caption-heading {
    font-size: 12px;
    font-weight: 650;
    letter-spacing: -0.005em;
}

window.wallex-root .caption {
    font-size: 11.5px;
    font-weight: 500;
}

window.wallex-root textview {
    font-family: "Adwaita Mono", "Noto Sans Mono", monospace;
    font-size: 11.5px;
}

/* Integrated seamless topbar */
.wallex-headerbar {
    background: transparent;
    border-bottom: 1px solid rgba(255, 255, 255, 0.045);
    box-shadow: none;
    min-height: 46px;
    padding: 4px 14px 4px 12px;
}

.wallex-light .wallex-headerbar {
    border-bottom: 1px solid rgba(15, 23, 42, 0.07);
}

.wallex-title {
    font-size: 16px;
    font-weight: 600;
    letter-spacing: -0.015em;
}

.wallex-subtitle {
    font-size: 11.5px;
    font-weight: 500;
    opacity: 0.60;
}

/* Compact Sidebar Branding & Glossy Navigation */
.wallex-brand-title {
    font-size: 16px;
    font-weight: 600;
    letter-spacing: -0.02em;
    color: #ffffff;
}

.wallex-brand-badge {
    padding: 1px 6px;
    min-height: 16px;
    border-radius: 999px;
    font-size: 10px;
    font-weight: 600;
    letter-spacing: 0.03em;
    color: rgba(255, 255, 255, 0.92);
    background-color: rgba(255, 255, 255, 0.14);
    border: 1px solid rgba(255, 255, 255, 0.18);
}

.wallex-light .wallex-brand-badge {
    color: #0f172a;
    background-color: rgba(15, 23, 42, 0.08);
    border: 1px solid rgba(15, 23, 42, 0.12);
}

window.wallex-root button.nav-item {
    background-image: none;
    background-color: transparent;
    border: none;
    border-radius: 12px;
    padding: 0 10px 0 14px;
    min-height: 38px;
    color: rgba(255, 255, 255, 0.72);
    font-size: 15px;
    font-weight: 500;
    text-shadow: none;
    box-shadow: none;
    outline: none;
    transition: background-color 140ms ease, color 140ms ease;
}

window.wallex-root button.nav-item image.nav-row-icon {
    color: rgba(255, 255, 255, 0.72);
    -gtk-icon-shadow: none;
}

window.wallex-root button.nav-item:hover {
    background-image: none;
    background-color: rgba(255, 255, 255, 0.06);
    color: rgba(255, 255, 255, 0.92);
}

window.wallex-root button.nav-item:hover image.nav-row-icon {
    color: rgba(255, 255, 255, 0.92);
}

window.wallex-root button.nav-item.nav-active,
window.wallex-root button.nav-item.nav-active:hover {
    background-image: none;
    background-color: rgba(255, 255, 255, 0.12);
    border: none;
    color: #ffffff;
    font-weight: 500;
    box-shadow: none;
}

window.wallex-root button.nav-item.nav-active image.nav-row-icon {
    color: #ffffff;
}

window.wallex-root.wallex-light button.nav-item {
    color: rgba(18, 22, 32, 0.76);
    text-shadow: none;
}

window.wallex-root.wallex-light button.nav-item image.nav-row-icon {
    color: rgba(18, 22, 32, 0.76);
    -gtk-icon-shadow: none;
}

window.wallex-root.wallex-light button.nav-item:hover {
    background-color: rgba(18, 22, 32, 0.07);
    color: #121620;
}

window.wallex-root.wallex-light button.nav-item.nav-active,
window.wallex-root.wallex-light button.nav-item.nav-active:hover {
    background-image: none;
    background-color: rgba(255, 255, 255, 0.72);
    border: 1px solid rgba(18, 22, 32, 0.11);
    color: #0f172a;
    box-shadow: 0 2px 8px rgba(15, 23, 42, 0.07);
}

window.wallex-root.wallex-light button.nav-item.nav-active image.nav-row-icon {
    color: #0f172a;
}

.sidebar-footer-card {
    background: rgba(255, 255, 255, 0.075);
    border: 1px solid rgba(255, 255, 255, 0.12);
    border-radius: 10px;
    padding: 8px 10px;
}

.wallex-light .sidebar-footer-card {
    background: rgba(255, 255, 255, 0.52);
    border: 1px solid rgba(15, 23, 42, 0.10);
}

.sidebar-status-title {
    font-size: 12px;
    font-weight: 600;
    color: rgba(255, 255, 255, 0.92);
}

.wallex-light .sidebar-status-title {
    color: #141824;
}

.sidebar-status-sub {
    font-size: 10.5px;
    font-weight: 500;
    color: rgba(255, 255, 255, 0.62);
}

.wallex-light .sidebar-status-sub {
    color: rgba(15, 23, 42, 0.60);
}

.sidebar-version-text {
    font-size: 10.5px;
    font-weight: 500;
    letter-spacing: 0.01em;
    color: rgba(255, 255, 255, 0.55);
}

.wallex-light .sidebar-version-text {
    color: rgba(15, 23, 42, 0.56);
}

/* Optional macOS-inspired Circular Window Controls (Right Side) */
.macos-win-controls {
    padding: 0 2px;
}

window.wallex-root button.macos-ctrl-btn {
    min-width: 12px;
    min-height: 12px;
    padding: 0;
    margin: 0;
    border-radius: 999px;
    background-image: none;
    border: 1px solid rgba(0, 0, 0, 0.15);
    box-shadow: inset 0 1px 0 rgba(255, 255, 255, 0.28);
    outline: none;
    transition: background-color 110ms ease, border-color 110ms ease, opacity 110ms ease;
}

window.wallex-root button.macos-ctrl-btn .macos-glyph {
    opacity: 0;
    transition: opacity 110ms ease;
}

window.wallex-root .macos-win-controls:hover button.macos-ctrl-btn .macos-glyph {
    opacity: 1;
}

window.wallex-root button.macos-btn-min {
    background-color: #febc2e;
    border-color: rgba(0, 0, 0, 0.15);
}

window.wallex-root button.macos-btn-min:hover {
    background-color: #ffc542;
}

window.wallex-root button.macos-btn-min:active {
    background-color: #d99c18;
}

window.wallex-root button.macos-btn-max {
    background-color: #28c840;
    border-color: rgba(0, 0, 0, 0.15);
}

window.wallex-root button.macos-btn-max:hover {
    background-color: #36d64e;
}

window.wallex-root button.macos-btn-max:active {
    background-color: #1ba32f;
}

window.wallex-root button.macos-btn-close {
    background-color: #ff5f57;
    border-color: rgba(0, 0, 0, 0.15);
}

window.wallex-root button.macos-btn-close:hover {
    background-color: #ff7169;
}

window.wallex-root button.macos-btn-close:active {
    background-color: #db443c;
}

window.wallex-root:backdrop button.macos-ctrl-btn,
window.wallex-root:backdrop button.macos-btn-min,
window.wallex-root:backdrop button.macos-btn-max,
window.wallex-root:backdrop button.macos-btn-close {
    background-color: rgba(142, 142, 148, 0.48);
    border-color: rgba(0, 0, 0, 0.12);
    box-shadow: inset 0 1px 0 rgba(255, 255, 255, 0.12);
}

window.wallex-root:backdrop button.macos-ctrl-btn:hover {
    background-color: rgba(162, 162, 168, 0.62);
}

/* Compact glass pills & CTA pills */
.pill-glass {
    background: rgba(255, 255, 255, 0.08);
    border: 1px solid rgba(255, 255, 255, 0.08);
    border-radius: 999px;
    padding: 6px 14px;
    font-size: 11.5px;
    font-weight: 600;
    color: rgba(255, 255, 255, 0.88);
    min-height: 26px;
    box-shadow: inset 0 1px 0 rgba(255, 255, 255, 0.12);
}

.wallex-light .pill-glass {
    background: rgba(15, 23, 42, 0.06);
    border: 1px solid rgba(15, 23, 42, 0.09);
    color: #1e293b;
}

window.wallex-root button.pill-btn {
    background-image: none;
    background-color: rgba(255, 255, 255, 0.08);
    border: 1px solid rgba(255, 255, 255, 0.09);
    border-radius: 999px;
    padding: 6px 14px;
    min-height: 28px;
    font-size: 12px;
    font-weight: 600;
    color: rgba(255, 255, 255, 0.90);
    box-shadow: inset 0 1px 0 rgba(255, 255, 255, 0.12);
}

window.wallex-root button.pill-btn:hover {
    background-color: rgba(255, 255, 255, 0.14);
}

window.wallex-root button.pill-btn.pill-active {
    background-image: none;
    background-color: #0a84ff;
    border-color: rgba(147, 197, 253, 0.42);
    color: #ffffff;
}

window.wallex-root.wallex-light button.pill-btn {
    background-color: rgba(15, 23, 42, 0.07);
    border: 1px solid rgba(15, 23, 42, 0.10);
    color: #1e293b;
}

window.wallex-root.wallex-light button.pill-btn.pill-active {
    background-color: #0a84ff;
    color: #ffffff;
}

window.wallex-root button.pill-accent {
    background-image: linear-gradient(180deg, #1b8fff 0%, #0a84ff 100%);
    background-color: #0a84ff;
    border: 1px solid rgba(255, 255, 255, 0.20);
    border-radius: 999px;
    padding: 6px 16px;
    min-height: 30px;
    font-size: 12px;
    font-weight: 600;
    color: #ffffff;
    box-shadow: inset 0 1px 0 rgba(255, 255, 255, 0.25), 0 3px 12px rgba(10, 132, 255, 0.35);
}

window.wallex-root button.pill-accent:hover {
    background-image: linear-gradient(180deg, #359cff 0%, #1c8dff 100%);
    background-color: #1c8dff;
}

window.wallex-root button.pill-accent:disabled,
window.wallex-root button.pill-accent:disabled label {
    background-image: none;
    background-color: rgba(255, 255, 255, 0.10);
    border-color: rgba(255, 255, 255, 0.08);
    color: rgba(255, 255, 255, 0.42);
    box-shadow: none;
}

window.wallex-root.wallex-light button.pill-accent:disabled,
window.wallex-root.wallex-light button.pill-accent:disabled label {
    background-image: none;
    background-color: rgba(15, 23, 42, 0.08);
    border-color: rgba(15, 23, 42, 0.08);
    color: rgba(15, 23, 42, 0.38);
    box-shadow: none;
}

window.wallex-root button.pill-accent,
window.wallex-root button.pill-accent label,
window.wallex-root button.pill-accent image,
window.wallex-root button.pill-active,
window.wallex-root button.pill-active label,
window.wallex-root button.pill-active image,
window.wallex-root.wallex-light button.pill-accent,
window.wallex-root.wallex-light button.pill-accent label,
window.wallex-root.wallex-light button.pill-accent image,
window.wallex-root.wallex-light button.pill-active,
window.wallex-root.wallex-light button.pill-active label,
window.wallex-root.wallex-light button.pill-active image {
    color: #ffffff;
}

window.wallex-root button.pill-danger {
    background-image: none;
    background-color: rgba(225, 29, 72, 0.18);
    border: 1px solid rgba(251, 113, 133, 0.32);
    border-radius: 999px;
    padding: 4px 12px;
    min-height: 28px;
    font-size: 12px;
    font-weight: 600;
    color: #fecdd3;
    box-shadow: none;
}

window.wallex-root button.pill-danger:hover {
    background-color: rgba(225, 29, 72, 0.32);
}

window.wallex-root.wallex-light button.pill-danger {
    background-color: rgba(225, 29, 72, 0.10);
    color: #be123c;
}

window.wallex-root button.icon-pill-btn {
    background-image: none;
    background-color: rgba(255, 255, 255, 0.08);
    border: 1px solid rgba(255, 255, 255, 0.09);
    border-radius: 999px;
    min-width: 32px;
    min-height: 32px;
    padding: 0;
    color: rgba(255, 255, 255, 0.88);
    box-shadow: inset 0 1px 0 rgba(255, 255, 255, 0.10);
}

window.wallex-root button.icon-pill-btn:hover {
    background-color: rgba(255, 255, 255, 0.15);
}

window.wallex-root.wallex-light button.icon-pill-btn {
    background-color: rgba(15, 23, 42, 0.06);
    border: 1px solid rgba(15, 23, 42, 0.09);
    color: #1e293b;
}

window.wallex-root button.preview-close-btn {
    background-color: rgba(255, 255, 255, 0.14);
    border: 1px solid rgba(255, 255, 255, 0.24);
    min-width: 34px;
    min-height: 34px;
    color: #ffffff;
}

window.wallex-root button.preview-close-btn:hover {
    background-color: rgba(239, 68, 68, 0.85);
    border-color: rgba(248, 113, 113, 0.9);
    color: #ffffff;
}

window.wallex-root.wallex-light button.preview-close-btn {
    background-color: rgba(15, 23, 42, 0.10);
    border: 1px solid rgba(15, 23, 42, 0.20);
    color: #0f172a;
}

window.wallex-root.wallex-light button.preview-close-btn:hover {
    background-color: rgba(220, 38, 38, 0.90);
    border-color: rgba(220, 38, 38, 0.95);
    color: #ffffff;
}

/* Floating bottom dock toolbar */
.floating-dock {
    background: rgba(24, 24, 30, 0.80);
    border: 1px solid rgba(255, 255, 255, 0.10);
    border-radius: 999px;
    padding: 6px 10px;
    box-shadow: inset 0 1px 0 rgba(255, 255, 255, 0.12), 0 12px 32px rgba(0, 0, 0, 0.50);
}

.wallex-light .floating-dock {
    background: rgba(255, 255, 255, 0.88);
    border: 1px solid rgba(15, 23, 42, 0.10);
    box-shadow: inset 0 1px 0 rgba(255, 255, 255, 0.70), 0 10px 28px rgba(15, 23, 42, 0.14);
}

.floating-search {
    background: rgba(255, 255, 255, 0.07);
    border: 1px solid rgba(255, 255, 255, 0.08);
    border-radius: 999px;
    padding: 0 12px;
    min-height: 32px;
    min-width: 200px;
    font-size: 12.5px;
    color: #ffffff;
}

.floating-search:focus-within {
    border-color: rgba(96, 165, 250, 0.55);
    background: rgba(255, 255, 255, 0.10);
}

.wallex-light .floating-search,
window.wallex-root.wallex-light entry.floating-search,
window.wallex-root.wallex-light .floating-search {
    background: rgba(15, 23, 42, 0.06);
    border: 1px solid rgba(15, 23, 42, 0.11);
    color: #0f172a;
    caret-color: #2563eb;
}

window.wallex-root.wallex-light .floating-search > text {
    background: transparent;
    border: none;
    box-shadow: none;
    color: #0f172a;
    caret-color: #2563eb;
}

window.wallex-root.wallex-light .floating-search > text > placeholder {
    color: rgba(15, 23, 42, 0.55);
}

window.wallex-root.wallex-light .floating-search image,
window.wallex-root.wallex-light button image,
window.wallex-root.wallex-light .wallex-headerbar image,
window.wallex-root.wallex-light .floating-dock image {
    color: #1e293b;
}

window.wallex-root.wallex-light button.nav-item image {
    color: #1e293b;
}

window.wallex-root.wallex-light button.tile-fav-pill image,
window.wallex-root.wallex-light button.tile-fav-pill label,
window.wallex-root.wallex-light button.pill-accent image,
window.wallex-root.wallex-light button.pill-accent label,
window.wallex-root.wallex-light button.pill-active image,
window.wallex-root.wallex-light button.pill-active label {
    color: #ffffff;
}

/* Cards & surfaces */
.surface-card {
    background: #1a1b21;
    border: 1px solid rgba(255, 255, 255, 0.08);
    border-radius: 12px;
    padding: 14px;
}

.wallex-light .surface-card {
    background: #ffffff;
    border: 1px solid rgba(15, 23, 42, 0.08);
    box-shadow: 0 2px 10px rgba(15, 23, 42, 0.04);
}

.category-card {
    background: #1a1b21;
    border: 1px solid rgba(255, 255, 255, 0.08);
    border-radius: 12px;
    padding: 0;
    transition: transform 170ms ease, border-color 170ms ease;
}

.category-card:hover {
    border-color: rgba(255, 255, 255, 0.22);
}

.wallex-light .category-card {
    background: #ffffff;
    border: 1px solid rgba(15, 23, 42, 0.09);
}

.badge-chip {
    background: rgba(255, 255, 255, 0.10);
    border-radius: 999px;
    padding: 2px 9px;
    font-size: 11px;
    font-weight: 600;
}

.badge-chip-community {
    background: rgba(168, 85, 247, 0.20);
    border: 1px solid rgba(192, 132, 252, 0.28);
    color: #e9d5ff;
    border-radius: 999px;
    padding: 2px 9px;
    font-size: 11px;
    font-weight: 600;
}

.wallex-light .badge-chip-community {
    background: rgba(147, 51, 234, 0.10);
    color: #6b21a8;
}

.badge-chip-demo {
    background: rgba(245, 158, 11, 0.18);
    border: 1px solid rgba(251, 191, 36, 0.28);
    color: #fde68a;
    border-radius: 999px;
    padding: 2px 9px;
    font-size: 11px;
    font-weight: 600;
}

.wallex-light .badge-chip-demo {
    background: rgba(217, 119, 6, 0.10);
    color: #92400e;
}

.badge-chip-live {
    background: rgba(34, 197, 94, 0.18);
    border: 1px solid rgba(74, 222, 128, 0.28);
    color: #bbf7d0;
    border-radius: 999px;
    padding: 2px 9px;
    font-size: 11px;
    font-weight: 600;
}

.wallex-light .badge-chip-live {
    background: rgba(22, 163, 74, 0.12);
    color: #166534;
}

.badge-chip-new {
    background: rgba(61, 112, 240, 0.90);
    border: 1px solid rgba(255, 255, 255, 0.28);
    color: #ffffff;
    border-radius: 999px;
    padding: 2px 9px;
    font-size: 11px;
    font-weight: 700;
}

.wallex-light .badge-chip-new {
    background: #2563eb;
    border: 1px solid rgba(255, 255, 255, 0.35);
    color: #ffffff;
}

/* Preview immersive canvas */
.preview-backdrop {
    background: #0c0d11;
}

.wallex-light .preview-backdrop {
    background: #e9edf3;
}

.preview-info-bar {
    background: rgba(20, 20, 26, 0.84);
    border: 1px solid rgba(255, 255, 255, 0.10);
    border-radius: 14px;
    padding: 11px 16px;
    box-shadow: 0 12px 32px rgba(0, 0, 0, 0.45);
}

.wallex-light .preview-info-bar {
    background: rgba(255, 255, 255, 0.90);
    border: 1px solid rgba(15, 23, 42, 0.09);
}

/* Admin Window accent */
.admin-banner {
    background: linear-gradient(90deg, rgba(239, 68, 68, 0.18), rgba(245, 158, 11, 0.12));
    border: 1px solid rgba(248, 113, 113, 0.28);
    border-radius: 12px;
    padding: 10px 14px;
}

.stat-value {
    font-size: 22px;
    font-weight: 800;
    letter-spacing: -0.02em;
}

.stat-label {
    font-size: 11.5px;
    opacity: 0.65;
}

/* Tile Favorite Overlay Pill */
window.wallex-root button.tile-fav-pill {
    background-image: none;
    background-color: rgba(20, 20, 24, 0.55);
    border: 1px solid rgba(255, 255, 255, 0.14);
    border-radius: 999px;
    padding: 3px 9px;
    min-height: 24px;
    color: #ffffff;
    font-size: 11px;
    font-weight: 600;
    box-shadow: none;
}

window.wallex-root button.tile-fav-pill:hover {
    background-color: rgba(20, 20, 24, 0.78);
}

window.wallex-root button.tile-fav-pill.is-fav {
    background-image: none;
    background-color: rgba(20, 20, 24, 0.68);
    border-color: rgba(255, 255, 255, 0.34);
    color: #ffffff;
}

/* Category Card Overlay Scrim */
box.cat-scrim-wrap {
    background: linear-gradient(180deg, rgba(12, 12, 16, 0.0) 0%, rgba(12, 12, 16, 0.62) 48%, rgba(12, 12, 16, 0.88) 100%);
    color: #ffffff;
}

/* Monochrome startup loading overlay */
.wallex-loading-overlay {
    background: rgba(12, 13, 17, 0.72);
}

.wallex-light .wallex-loading-overlay {
    background: rgba(241, 245, 249, 0.78);
}

.wallex-loading-label {
    font-size: 12px;
    font-weight: 600;
    letter-spacing: 0.03em;
    color: rgba(255, 255, 255, 0.76);
}

.wallex-light .wallex-loading-label {
    color: rgba(15, 23, 42, 0.70);
}

.preview-error-card {
    background: rgba(16, 17, 24, 0.86);
    border: 1px solid rgba(255, 255, 255, 0.14);
    border-radius: 14px;
    padding: 16px 20px;
    box-shadow: 0 12px 32px rgba(0, 0, 0, 0.48);
}

.wallex-light .preview-error-card {
    background: rgba(255, 255, 255, 0.92);
    border: 1px solid rgba(15, 23, 42, 0.12);
    color: #0f172a;
}
"#;