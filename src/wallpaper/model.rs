use crate::utils::color::SidebarPalette;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Wallpaper {
    pub id: String,
    pub title: String,
    pub category: String,
    pub tags: Vec<String>,
    pub filename: String,
    pub width: u32,
    pub height: u32,
    pub aspect_ratio: String,
    pub collection: String, // "curated" | "community" | "my_media"
    pub author: String,
    pub source_name: String,
    pub source_url: String,
    pub license: String,
    pub likes_count: u32,
    pub file_size_bytes: u64,
    pub sort_order: i32,
    #[serde(default)]
    pub is_favorite: bool,
    #[serde(default = "default_true")]
    pub published: bool,
    #[serde(default)]
    pub palette: Option<SidebarPalette>,
    #[serde(default)]
    pub content_hash: Option<String>,
    #[serde(default)]
    pub ingested_at: Option<String>,
    #[serde(default)]
    pub is_viewed: bool,
    #[serde(default)]
    pub thumbnail_url: Option<String>,
}

fn default_true() -> bool {
    true
}

impl Wallpaper {
    pub fn resolution_label(&self) -> String {
        if self.width >= 3840 || self.height >= 2160 {
            "4K".to_string()
        } else if self.width >= 2560 || self.height >= 1440 {
            "1440p".to_string()
        } else if self.width >= 1920 || self.height >= 1080 {
            "1080p".to_string()
        } else {
            format!("{}×{}", self.width, self.height)
        }
    }

    pub fn dimensions_label(&self) -> String {
        format!("{} × {}", self.width, self.height)
    }

    pub fn aspect_float(&self) -> f64 {
        if self.height == 0 {
            16.0 / 9.0
        } else {
            self.width as f64 / self.height as f64
        }
    }

    pub fn source_badge(&self) -> &'static str {
        match self.collection.as_str() {
            "my_media" => "My Media",
            "community" => "Community",
            _ => "Curated",
        }
    }

    pub fn thumbnail_source(&self) -> &str {
        self.thumbnail_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&self.filename)
    }

    pub fn is_new(&self) -> bool {
        if self.is_viewed {
            return false;
        }
        self.ingested_at
            .as_deref()
            .map(is_within_last_7_days)
            .unwrap_or(false)
    }
}

/// Curated icon options matching bundled symbolic icon assets.
pub const AVAILABLE_CATEGORY_ICONS: &[(&str, &str)] = &[
    ("wallex-cat-abstract-symbolic", "Abstract"),
    ("wallex-cat-anime-symbolic", "Anime"),
    ("wallex-cat-arch-symbolic", "Architecture"),
    ("wallex-cat-aerial-symbolic", "Aerial"),
    ("wallex-cat-minimal-symbolic", "Minimal"),
    ("wallex-cat-nature-symbolic", "Nature"),
    ("wallex-cat-landscape-symbolic", "Landscape"),
    ("wallex-cat-space-symbolic", "Space"),
    ("wallex-cat-cars-symbolic", "Cars"),
    ("wallex-cat-tech-symbolic", "Technology"),
    ("wallex-cat-dark-symbolic", "Dark"),
    ("wallex-cat-illustration-symbolic", "Illustration"),
    ("wallex-cat-other-symbolic", "Other"),
    ("wallex-tag-symbolic", "Tag"),
    ("wallex-explore-symbolic", "Explore"),
    ("wallex-categories-symbolic", "Grid"),
];

pub const AVAILABLE_CATEGORY_COLORS: &[(&str, &str)] = &[
    ("#8b5cf6", "Violet"),
    ("#a855f7", "Purple"),
    ("#f43f5e", "Rose"),
    ("#ef4444", "Red"),
    ("#f97316", "Orange"),
    ("#eab308", "Amber"),
    ("#22c55e", "Emerald"),
    ("#14b8a6", "Teal"),
    ("#06b6d4", "Cyan"),
    ("#38bdf8", "Sky"),
    ("#3b82f6", "Blue"),
    ("#ec4899", "Pink"),
    ("#64748b", "Slate"),
];

pub fn slugify_category_name(name: &str) -> String {
    let mut out = String::new();
    let mut prev_dash = false;
    for ch in name.trim().chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash && !out.is_empty() {
            out.push('-');
            prev_dash = true;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    out
}

pub fn validate_category_input(
    name: &str,
    icon_name: &str,
    accent_hex: &str,
) -> Result<(String, String, String, String), String> {
    let clean_name = name.split_whitespace().collect::<Vec<_>>().join(" ");
    let char_len = clean_name.chars().count();
    if char_len < 2 {
        return Err("Category name must be at least 2 characters.".into());
    }
    if char_len > 48 {
        return Err("Category name must be 48 characters or fewer.".into());
    }
    let slug = slugify_category_name(&clean_name);
    if slug.len() < 2 || slug.len() > 48 {
        return Err("Category name must contain at least 2 letters or numbers.".into());
    }

    let clean_icon = icon_name.trim();
    if clean_icon.is_empty()
        || !clean_icon
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err("Select a valid category icon.".into());
    }

    let clean_hex = accent_hex.trim().to_ascii_uppercase();
    let hex_digits = clean_hex.strip_prefix('#').unwrap_or("");
    if hex_digits.len() != 6 || !hex_digits.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err("Accent color must be a valid 6-digit hex color like #8b5cf6.".into());
    }

    Ok((slug, clean_name, clean_icon.to_string(), clean_hex))
}

/// Canonicalizes any category slug or display name (`"tech"`/`"Technology"` -> `"technology"`, etc.).
pub fn canonical_category_slug(raw: &str) -> String {
    let trimmed = raw.trim().to_ascii_lowercase();
    match trimmed.as_str() {
        "tech" | "technology" => "technology".into(),
        "arch" | "architecture" => "architecture".into(),
        "minimal" | "minimalist" | "minimalism" => "minimal".into(),
        "illustration" | "digital" | "art" | "artwork" => "illustration".into(),
        "anime" | "manga" => "anime".into(),
        _ => trimmed,
    }
}

/// Consistent category matching across category card counts and opened category grids.
pub fn wallpaper_matches_category(wp: &Wallpaper, category_name_or_slug: &str) -> bool {
    let target = category_name_or_slug.trim();
    if target.is_empty() {
        return true;
    }
    wp.category.eq_ignore_ascii_case(target)
        || canonical_category_slug(&wp.category) == canonical_category_slug(target)
}

/// Filters strictly to published entries and removes ID and non-empty `content_hash` duplicates.
pub fn deduplicate_published_wallpapers(items: Vec<Wallpaper>) -> Vec<Wallpaper> {
    let mut seen_ids = std::collections::HashSet::with_capacity(items.len());
    let mut seen_hashes = std::collections::HashSet::with_capacity(items.len());
    let mut out = Vec::with_capacity(items.len());

    for w in items {
        if !w.published {
            continue;
        }
        if !seen_ids.insert(w.id.clone()) {
            continue;
        }
        if let Some(ref hash) = w.content_hash {
            let clean = hash.trim().to_ascii_lowercase();
            if !clean.is_empty() && !seen_hashes.insert(clean) {
                continue;
            }
        }
        out.push(w);
    }
    out
}

/// Updates every category's `wallpaper_count` and missing `cover_filename` from the exact
/// same published, merged, deduplicated wallpaper catalog displayed by the gallery grid.
pub fn reconcile_categories_with_wallpapers(
    categories: &mut [CategoryInfo],
    published_wallpapers: &[Wallpaper],
) {
    for cat in categories.iter_mut() {
        let matches: Vec<&Wallpaper> = published_wallpapers
            .iter()
            .filter(|w| {
                w.published
                    && (wallpaper_matches_category(w, &cat.slug)
                        || wallpaper_matches_category(w, &cat.name))
            })
            .collect();
        cat.wallpaper_count = matches.len();
        if cat.cover_filename.is_none() {
            cat.cover_filename = matches.first().map(|w| w.thumbnail_source().to_string());
        }
    }
}

/// Orders the default Explore feed with the newest ingested wallpapers first.
/// Items without an ingestion timestamp remain below timestamped catalog entries.
pub fn compare_wallpapers_newest_first(a: &Wallpaper, b: &Wallpaper) -> std::cmp::Ordering {
    let a_time = a
        .ingested_at
        .as_deref()
        .and_then(parse_timestamp_utc_secs);
    let b_time = b
        .ingested_at
        .as_deref()
        .and_then(parse_timestamp_utc_secs);

    b_time
        .cmp(&a_time)
        .then_with(|| a.sort_order.cmp(&b.sort_order))
        .then_with(|| a.title.to_lowercase().cmp(&b.title.to_lowercase()))
}

pub fn is_within_last_7_days(ingested_at: &str) -> bool {
    const SEVEN_DAYS_SECS: i64 = 7 * 86_400;
    let Some(ts) = parse_timestamp_utc_secs(ingested_at) else {
        return false;
    };
    let Ok(now_dur) = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) else {
        return false;
    };
    let now = now_dur.as_secs() as i64;
    let delta = now - ts;
    (-300..=SEVEN_DAYS_SECS).contains(&delta)
}

pub fn parse_timestamp_utc_secs(raw: &str) -> Option<i64> {
    let s = raw.trim();
    if !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()) {
        let mut val = s.parse::<i64>().ok()?;
        // Support Unix millisecond timestamps as well as Unix seconds.
        if val >= 1_000_000_000_000 {
            val /= 1000;
        }
        return (val > 0).then_some(val);
    }
    if s.len() < 19 {
        return None;
    }
    let bytes = s.as_bytes();
    let parse_u = |start: usize, len: usize| -> Option<i64> {
        let slice = s.get(start..start + len)?;
        if !slice.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        slice.parse::<i64>().ok()
    };

    if bytes.get(4) != Some(&b'-') || bytes.get(7) != Some(&b'-') {
        return None;
    }
    let sep = *bytes.get(10)?;
    if sep != b'T' && sep != b't' && sep != b' ' {
        return None;
    }
    if bytes.get(13) != Some(&b':') || bytes.get(16) != Some(&b':') {
        return None;
    }

    let year = parse_u(0, 4)?;
    let month = parse_u(5, 2)?;
    let day = parse_u(8, 2)?;
    let hour = parse_u(11, 2)?;
    let minute = parse_u(14, 2)?;
    let second = parse_u(17, 2)?;

    if !(1970..=9999).contains(&year)
        || !(1..=12).contains(&month)
        || !(0..=23).contains(&hour)
        || !(0..=59).contains(&minute)
        || !(0..=60).contains(&second)
    {
        return None;
    }
    let is_leap = (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0);
    let max_day = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap {
                29
            } else {
                28
            }
        }
        _ => return None,
    };
    if !(1..=max_day).contains(&day) {
        return None;
    }

    let mut rest = &s[19..];
    if let Some(after_dot) = rest.strip_prefix('.') {
        let frac_len = after_dot
            .bytes()
            .take_while(|b| b.is_ascii_digit())
            .count();
        if frac_len == 0 {
            return None;
        }
        rest = &after_dot[frac_len..];
    }

    let tz_offset_secs = if rest.is_empty() || rest == "Z" || rest == "z" {
        0i64
    } else if let Some(sign_first) = rest.as_bytes().first().copied() {
        if sign_first != b'+' && sign_first != b'-' {
            return None;
        }
        let sign = if sign_first == b'+' { 1i64 } else { -1i64 };
        let tz = &rest[1..];
        let (off_h, off_m) = if tz.len() == 5 && tz.as_bytes()[2] == b':' {
            (
                tz[0..2].parse::<i64>().ok()?,
                tz[3..5].parse::<i64>().ok()?,
            )
        } else if tz.len() == 4 && tz.bytes().all(|b| b.is_ascii_digit()) {
            (
                tz[0..2].parse::<i64>().ok()?,
                tz[2..4].parse::<i64>().ok()?,
            )
        } else {
            return None;
        };
        if !(0..=23).contains(&off_h) || !(0..=59).contains(&off_m) {
            return None;
        }
        sign * (off_h * 3600 + off_m * 60)
    } else {
        return None;
    };

    // Howard Hinnant's days_from_civil algorithm (Unix epoch 1970-01-01 = day 0)
    let y = year - if month <= 2 { 1 } else { 0 };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let m_adj = month + if month > 2 { -3 } else { 9 };
    let doy = (153 * m_adj + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;

    let civil_secs = days * 86_400 + hour * 3600 + minute * 60 + second;
    Some(civil_secs - tz_offset_secs)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ExploreSourceFilter {
    #[default]
    All,
    Curated,
    Community,
    MyMedia,
}

impl ExploreSourceFilter {
    pub fn label(&self) -> &'static str {
        match self {
            Self::All => "All Sources",
            Self::Curated => "Curated",
            Self::Community => "Community",
            Self::MyMedia => "My Media",
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct MyMediaImportSummary {
    pub added: usize,
    pub skipped_duplicate: usize,
    pub skipped_invalid: usize,
    pub added_items: Vec<Wallpaper>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CategoryInfo {
    pub slug: String,
    pub name: String,
    pub description: String,
    pub icon_name: String,
    pub accent_hex: String,
    pub wallpaper_count: usize,
    pub cover_filename: Option<String>,
    pub sort_order: i32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DownloadRecord {
    pub id: String,
    pub wallpaper_id: String,
    pub title: String,
    pub filename: String,
    pub file_path: String,
    pub status: DownloadStatus,
    pub file_size_bytes: u64,
    pub width: u32,
    pub height: u32,
    pub created_at: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DownloadStatus {
    Completed,
    InProgress,
    Failed,
}

impl DownloadStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Completed => "Completed",
            Self::InProgress => "Downloading",
            Self::Failed => "Failed",
        }
    }

    pub fn from_db(s: &str) -> Self {
        match s {
            "InProgress" | "Downloading" => Self::InProgress,
            "Failed" => Self::Failed,
            _ => Self::Completed,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceInfo {
    pub id: String,
    pub name: String,
    pub device_type: String,
    pub os_label: String,
    pub display_resolution: String,
    pub is_live_local: bool,
    pub is_connected: bool,
    pub current_wallpaper_title: String,
    pub current_wallpaper_path: Option<String>,
    pub sync_status: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum SortOrder {
    #[default]
    Featured,
    MostLiked,
    TitleAsc,
    HighestRes,
}

impl SortOrder {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Featured => "Featured",
            Self::MostLiked => "Most Liked",
            Self::TitleAsc => "Title A–Z",
            Self::HighestRes => "Resolution",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum GridLayoutMode {
    #[default]
    AdaptiveAspect,
    UniformGrid,
}

impl GridLayoutMode {
    pub fn label(&self) -> &'static str {
        match self {
            Self::AdaptiveAspect => "Adaptive Aspect",
            Self::UniformGrid => "Uniform 16:10",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum GridDensity {
    Compact,
    #[default]
    Balanced,
    Large,
}

impl GridDensity {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Compact => "Compact",
            Self::Balanced => "Balanced",
            Self::Large => "Large",
        }
    }

    pub fn target_row_height(&self) -> f64 {
        match self {
            Self::Compact => 175.0,
            Self::Balanced => 225.0,
            Self::Large => 285.0,
        }
    }

    pub fn uniform_columns(&self, width: f64) -> usize {
        let min_col = match self {
            Self::Compact => 220.0,
            Self::Balanced => 290.0,
            Self::Large => 380.0,
        };
        ((width / min_col).floor() as usize).clamp(1, 5)
    }

    pub fn gap(&self) -> f64 {
        match self {
            Self::Compact => 6.0,
            Self::Balanced => 8.0,
            Self::Large => 12.0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum ThemePreference {
    #[default]
    Dark,
    Light,
    System,
}

impl ThemePreference {
    pub fn index(&self) -> u32 {
        match self {
            Self::Dark => 0,
            Self::Light => 1,
            Self::System => 2,
        }
    }

    pub fn from_index(idx: u32) -> Self {
        match idx {
            1 => Self::Light,
            2 => Self::System,
            _ => Self::Dark,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum WallpaperFitMode {
    #[default]
    Zoom,
    Scaled,
    Centered,
    Stretched,
    Spanned,
}

impl WallpaperFitMode {
    pub fn gsettings_value(&self) -> &'static str {
        match self {
            Self::Zoom => "zoom",
            Self::Scaled => "scaled",
            Self::Centered => "centered",
            Self::Stretched => "stretched",
            Self::Spanned => "spanned",
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::Zoom => "Fill (Zoom)",
            Self::Scaled => "Fit (Scaled)",
            Self::Centered => "Centered",
            Self::Stretched => "Stretched",
            Self::Spanned => "Spanned Across Displays",
        }
    }

    pub fn index(&self) -> u32 {
        match self {
            Self::Zoom => 0,
            Self::Scaled => 1,
            Self::Centered => 2,
            Self::Stretched => 3,
            Self::Spanned => 4,
        }
    }

    pub fn from_index(idx: u32) -> Self {
        match idx {
            1 => Self::Scaled,
            2 => Self::Centered,
            3 => Self::Stretched,
            4 => Self::Spanned,
            _ => Self::Zoom,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum ImageQuality {
    #[default]
    Original,
    High,
    Balanced,
}

impl ImageQuality {
    pub fn index(&self) -> u32 {
        match self {
            Self::Original => 0,
            Self::High => 1,
            Self::Balanced => 2,
        }
    }

    pub fn from_index(idx: u32) -> Self {
        match idx {
            1 => Self::High,
            2 => Self::Balanced,
            _ => Self::Original,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum WindowControlStyle {
    #[default]
    Default,
    MacOS,
}

impl WindowControlStyle {
    pub fn index(&self) -> u32 {
        match self {
            Self::Default => 0,
            Self::MacOS => 1,
        }
    }

    pub fn from_index(idx: u32) -> Self {
        match idx {
            1 => Self::MacOS,
            _ => Self::Default,
        }
    }
}

pub const DEFAULT_CACHE_LIMIT_MB: u32 = 100;
pub const MIN_CACHE_LIMIT_MB: u32 = 100;
pub const MAX_CACHE_LIMIT_MB: u32 = 1024;

pub fn clamp_cache_limit_mb(mb: u32) -> u32 {
    mb.clamp(MIN_CACHE_LIMIT_MB, MAX_CACHE_LIMIT_MB)
}

pub fn format_cache_limit_label(mb: u32) -> String {
    let clamped = clamp_cache_limit_mb(mb);
    if clamped >= 1024 {
        "1 GB".to_string()
    } else {
        format!("{clamped} MB")
    }
}

fn default_cache_limit_mb() -> u32 {
    DEFAULT_CACHE_LIMIT_MB
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppSettings {
    pub theme: ThemePreference,
    pub dynamic_sidebar_colors: bool,
    pub reduced_motion: bool,
    pub grid_layout: GridLayoutMode,
    pub grid_density: GridDensity,
    pub download_dir: String,
    pub image_quality: ImageQuality,
    pub default_fit_mode: WallpaperFitMode,
    pub sync_dark_and_light_uri: bool,
    #[serde(default)]
    pub window_control_style: WindowControlStyle,
    #[serde(default = "default_cache_limit_mb")]
    pub cache_limit_mb: u32,
    #[serde(default)]
    pub live_wallpaper: crate::wallpaper::LiveWallpaperSettings,
}

impl AppSettings {
    pub fn default_with_dir(download_dir: String) -> Self {
        Self {
            theme: ThemePreference::Dark,
            dynamic_sidebar_colors: true,
            reduced_motion: false,
            grid_layout: GridLayoutMode::AdaptiveAspect,
            grid_density: GridDensity::Balanced,
            download_dir,
            image_quality: ImageQuality::Original,
            default_fit_mode: WallpaperFitMode::Zoom,
            sync_dark_and_light_uri: true,
            window_control_style: WindowControlStyle::Default,
            cache_limit_mb: DEFAULT_CACHE_LIMIT_MB,
            live_wallpaper: crate::wallpaper::LiveWallpaperSettings::default(),
        }
    }
}

// --- Admin & Backend Models ---

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Role {
    User,
    Admin,
}

#[derive(Debug, Clone)]
pub struct AdminSessionToken {
    pub token: String,
    pub username: String,
    pub role: Role,
    pub expires_at: i64,
}

#[derive(Debug, Clone)]
pub enum AuthError {
    Unauthenticated(String),
    Forbidden(String),
    InvalidCredentials(String),
    SessionExpired,
    NoAdminConfigured,
    Storage(String),
}

impl std::fmt::Display for AuthError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unauthenticated(m) => write!(f, "Unauthenticated: {m}"),
            Self::Forbidden(m) => write!(f, "Forbidden: {m}"),
            Self::InvalidCredentials(m) => write!(f, "Invalid credentials: {m}"),
            Self::SessionExpired => write!(f, "Admin session has expired"),
            Self::NoAdminConfigured => write!(f, "No admin operator account configured yet"),
            Self::Storage(m) => write!(f, "Storage error: {m}"),
        }
    }
}

impl std::error::Error for AuthError {}

#[derive(Debug, Clone)]
pub struct AdminOverview {
    pub total_wallpapers: usize,
    pub published_wallpapers: usize,
    pub total_categories: usize,
    pub total_sources: usize,
    pub processed_images: usize,
    pub failed_jobs: usize,
    pub storage_usage_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SourceConfig {
    pub id: String,
    pub name: String,
    pub url: String,
    pub adapter_type: String,
    pub enabled: bool,
    #[serde(default = "default_true")]
    pub ai_enabled: bool,
    pub last_scan_status: String,
    pub last_scan_at: Option<i64>,
    pub discovered_count: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProcessingStage {
    Idle,
    Discovering,
    ClassifyingOpenClip,
    EmbeddingOnnx,
    UploadingR2,
    Paused,
    Completed,
}

impl ProcessingStage {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Idle => "Idle",
            Self::Discovering => "Discovering Sources",
            Self::ClassifyingOpenClip => "Classifying (OpenCLIP Mock)",
            Self::EmbeddingOnnx => "ONNX Runtime Tagging (Mock)",
            Self::UploadingR2 => "Syncing to R2 Bucket (Mock)",
            Self::Paused => "Paused",
            Self::Completed => "Batch Complete",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProcessingJob {
    pub id: String,
    pub source_id: String,
    pub wallpaper_title: String,
    pub stage: String,
    pub status: String, // "Queued" | "Succeeded" | "Failed" | "Paused"
    pub error_message: Option<String>,
    pub updated_at: i64,
}

#[derive(Debug, Clone)]
pub struct ProcessingProgress {
    pub active: bool,
    pub paused: bool,
    pub stage: ProcessingStage,
    pub discovered: usize,
    pub classified: usize,
    pub uploaded: usize,
    pub failed: usize,
    pub total: usize,
}

#[derive(Debug, Clone)]
pub struct StorageStats {
    pub total_usage_bytes: u64,
    pub image_count: usize,
    pub thumbnail_count: usize,
    pub thumbnail_bytes: u64,
    pub db_bytes: u64,
    pub remote_allowance_label: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stub_wallpaper(id: &str, title: &str, ingested_at: Option<&str>) -> Wallpaper {
        Wallpaper {
            id: id.into(),
            title: title.into(),
            category: "Other".into(),
            tags: Vec::new(),
            filename: "https://example.com/a.jpg".into(),
            width: 1280,
            height: 683,
            aspect_ratio: "1280:683".into(),
            collection: "community".into(),
            author: "Test".into(),
            source_name: "Test".into(),
            source_url: String::new(),
            license: "Test".into(),
            likes_count: 0,
            file_size_bytes: 1000,
            sort_order: 0,
            is_favorite: false,
            published: true,
            palette: None,
            content_hash: None,
            ingested_at: ingested_at.map(str::to_string),
            is_viewed: false,
            thumbnail_url: None,
        }
    }

    #[test]
    fn test_explore_newest_first_ordering_and_resolution_label() {
        let mut items = vec![
            stub_wallpaper("old", "Untimestamped", None),
            stub_wallpaper("box", "Box", Some("2026-12-07T06:32:43.895Z")),
            stub_wallpaper("city", "City", Some("2026-12-07T06:33:02.146Z")),
            stub_wallpaper("older", "ThirtyTwo", Some("2026-12-06T15:07:42.933Z")),
        ];
        items.sort_by(compare_wallpapers_newest_first);
        let ids: Vec<&str> = items.iter().map(|w| w.id.as_str()).collect();
        assert_eq!(ids, vec!["city", "box", "older", "old"]);
        assert_eq!(items[1].dimensions_label(), "1280 × 683");
        assert_eq!(items[1].resolution_label(), "1280×683");
    }

    #[test]
    fn test_category_reconciliation_updates_stale_nonzero_counts_consistently() {
        let mut anime_w1 = stub_wallpaper("a1", "Local Anime 1", None);
        anime_w1.category = "Anime".into();
        let mut anime_w2 = stub_wallpaper("a2", "Local Anime 2", None);
        anime_w2.category = "anime".into();
        let mut anime_w3 = stub_wallpaper("a3", "Local Anime 3", None);
        anime_w3.category = "Anime".into();
        anime_w3.content_hash = Some("abc123".into());

        // Duplicate content_hash + unpublished must both be excluded
        let mut anime_dup = stub_wallpaper("a4-dup", "Remote Dup", None);
        anime_dup.category = "Anime".into();
        anime_dup.content_hash = Some("ABC123".into());
        let mut anime_unpub = stub_wallpaper("a5-unpub", "Unpublished", None);
        anime_unpub.category = "Anime".into();
        anime_unpub.published = false;

        let mut merged = vec![anime_w1, anime_w2, anime_w3, anime_dup, anime_unpub];
        for i in 1..=5 {
            let mut r = stub_wallpaper(&format!("remote-anime-{i}"), &format!("Remote Anime {i}"), None);
            r.category = "Anime".into();
            merged.push(r);
        }
        let deduped = deduplicate_published_wallpapers(merged);
        assert_eq!(deduped.len(), 8);

        let mut cats = vec![CategoryInfo {
            slug: "anime".into(),
            name: "Anime".into(),
            description: String::new(),
            icon_name: "wallex-cat-anime-symbolic".into(),
            accent_hex: "#f43f5e".into(),
            wallpaper_count: 3, // Stale local-only nonzero count!
            cover_filename: None,
            sort_order: 2,
        }];
        reconcile_categories_with_wallpapers(&mut cats, &deduped);
        assert_eq!(cats[0].wallpaper_count, 8);
        assert_eq!(
            deduped.iter().filter(|w| wallpaper_matches_category(w, "Anime")).count(),
            cats[0].wallpaper_count
        );
    }

    #[test]
    fn test_parse_timestamp_utc_secs_supports_unix_epoch_and_is_within_7_days() {
        assert_eq!(parse_timestamp_utc_secs("1766720000"), Some(1766720000));
        assert_eq!(parse_timestamp_utc_secs("1766720000000"), Some(1766720000));
        assert_eq!(parse_timestamp_utc_secs("0"), None);
        assert_eq!(parse_timestamp_utc_secs("not-a-timestamp"), None);

        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        assert!(is_within_last_7_days(&(now - 120).to_string()));
        assert!(!is_within_last_7_days(&(now - (8 * 86_400)).to_string()));
    }
}
