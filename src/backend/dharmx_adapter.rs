use serde::{Deserialize, Serialize};

/// Schema adapter for future ingestion of DharmX Walls metadata
/// (`https://dharmx.is-a.dev/walls/` and `https://github.com/dharmx/walls`).
/// Explicitly preserves source attribution and license verification flags so
/// upstream assets are never assumed freely redistributable without audit.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DharmxUpstreamEntry {
    pub relative_path: String,
    pub category_hint: String,
    pub repository_url: String,
    pub preview_site_url: String,
    pub detected_author: Option<String>,
    pub license_status: LicenseAuditStatus,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LicenseAuditStatus {
    RequiresAttributionReview,
    ExplicitPermissive,
    RestrictedDoNotMirror,
}

pub struct DharmxSourceAdapter;

impl DharmxSourceAdapter {
    pub const SITE_URL: &'static str = "https://dharmx.is-a.dev/walls/";
    pub const REPO_URL: &'static str = "https://github.com/dharmx/walls";

    pub fn normalize_category(folder_name: &str) -> &'static str {
        let lower = folder_name.trim().to_ascii_lowercase();
        match lower.as_str() {
            "abstract" => "Abstract",
            "anime" | "manga" => "Anime",
            "architecture" | "brutalism" => "Architecture",
            "aerial" | "drone" => "Aerial",
            "minimal" | "minimalist" | "nord" | "gruvbox" => "Minimal",
            "nature" | "forest" | "plants" => "Nature",
            "landscape" | "scenery" | "mountains" => "Landscape",
            "space" | "astronomy" | "cosmos" => "Space",
            "cars" | "automotive" => "Cars",
            "tech" | "technology" | "cyberpunk" => "Technology",
            "dark" | "oled" | "amoled" => "Dark",
            "illustration" | "art" | "digital" => "Illustration",
            _ => "Other",
        }
    }

    pub fn build_attribution_label(entry: &DharmxUpstreamEntry) -> String {
        let author = entry
            .detected_author
            .as_deref()
            .unwrap_or("Upstream Creator (See Repo)");
        format!("{author} · {}", Self::SITE_URL)
    }
}
