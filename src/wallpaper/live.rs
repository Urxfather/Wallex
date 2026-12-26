use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum LiveAudioMode {
    #[default]
    WithoutAudio,
    WithAudio,
}

impl LiveAudioMode {
    pub fn index(self) -> u32 {
        match self {
            Self::WithoutAudio => 0,
            Self::WithAudio => 1,
        }
    }

    pub fn from_index(idx: u32) -> Self {
        match idx {
            1 => Self::WithAudio,
            _ => Self::WithoutAudio,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::WithoutAudio => "Without Audio (Silent)",
            Self::WithAudio => "With Audio",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum LivePlaybackQuality {
    #[default]
    Auto,
    High,
    Balanced,
    PowerSaver,
}

impl LivePlaybackQuality {
    pub fn index(self) -> u32 {
        match self {
            Self::Auto => 0,
            Self::High => 1,
            Self::Balanced => 2,
            Self::PowerSaver => 3,
        }
    }

    pub fn from_index(idx: u32) -> Self {
        match idx {
            1 => Self::High,
            2 => Self::Balanced,
            3 => Self::PowerSaver,
            _ => Self::Auto,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto (GPU Preferred)",
            Self::High => "High (Hardware Decode)",
            Self::Balanced => "Balanced",
            Self::PowerSaver => "Power Saver (Low FPS)",
        }
    }

    pub fn waywallen_fps(self) -> &'static str {
        match self {
            Self::High => "60",
            Self::PowerSaver => "24",
            Self::Auto | Self::Balanced => "30",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum LiveEnginePreference {
    #[default]
    Auto,
    Waywallen,
    LegacyGtk,
}

impl LiveEnginePreference {
    pub fn index(self) -> u32 {
        match self {
            Self::Auto => 0,
            Self::Waywallen => 1,
            Self::LegacyGtk => 2,
        }
    }

    pub fn from_index(idx: u32) -> Self {
        match idx {
            1 => Self::Waywallen,
            2 => Self::LegacyGtk,
            _ => Self::Auto,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto (Waywallen Primary)",
            Self::Waywallen => "Waywallen Engine",
            Self::LegacyGtk => "Legacy GTK4 Fallback",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum WaywallenHwdec {
    #[default]
    Auto,
    Vulkan,
    Vaapi,
    None,
}

impl WaywallenHwdec {
    pub fn index(self) -> u32 {
        match self {
            Self::Auto => 0,
            Self::Vulkan => 1,
            Self::Vaapi => 2,
            Self::None => 3,
        }
    }

    pub fn from_index(idx: u32) -> Self {
        match idx {
            1 => Self::Vulkan,
            2 => Self::Vaapi,
            3 => Self::None,
            _ => Self::Auto,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Vulkan => "vulkan",
            Self::Vaapi => "vaapi",
            Self::None => "none",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto (Vulkan -> VA-API -> SW)",
            Self::Vulkan => "Vulkan (with SW Fallback)",
            Self::Vaapi => "VA-API (with SW Fallback)",
            Self::None => "Software Decode Only",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct LiveWallpaperSettings {
    pub audio_mode: LiveAudioMode,
    pub volume: f64,
    pub muted: bool,
    pub playback_quality: LivePlaybackQuality,
    #[serde(default)]
    pub engine_preference: LiveEnginePreference,
    #[serde(default)]
    pub hwdec_mode: WaywallenHwdec,
    pub pause_on_fullscreen: bool,
    pub pause_on_lock: bool,
    pub pause_on_sleep: bool,
    pub pause_on_battery: bool,
    pub restore_on_login: bool,
    pub active_live_wallpaper_id: Option<String>,
    pub previous_static_wallpaper_uri: Option<String>,
}

impl Default for LiveWallpaperSettings {
    fn default() -> Self {
        Self {
            audio_mode: LiveAudioMode::WithoutAudio,
            volume: 0.75,
            muted: true,
            playback_quality: LivePlaybackQuality::Auto,
            engine_preference: LiveEnginePreference::Auto,
            hwdec_mode: WaywallenHwdec::Auto,
            pause_on_fullscreen: true,
            pause_on_lock: true,
            pause_on_sleep: true,
            pause_on_battery: false,
            restore_on_login: false,
            active_live_wallpaper_id: None,
            previous_static_wallpaper_uri: None,
        }
    }
}

impl LiveWallpaperSettings {
    /// Effective mute state: `WithoutAudio` ALWAYS forces muted regardless of `muted` flag.
    pub fn effective_muted(&self, has_audio: bool, audio_allowed: bool) -> bool {
        if self.audio_mode == LiveAudioMode::WithoutAudio || !has_audio || !audio_allowed {
            true
        } else {
            self.muted
        }
    }

    /// Effective volume in `0.0..=1.0`, guaranteed `0.0` when silent.
    pub fn effective_volume(&self, has_audio: bool, audio_allowed: bool) -> f64 {
        if self.effective_muted(has_audio, audio_allowed) {
            0.0
        } else {
            self.volume.clamp(0.0, 1.0)
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LiveWallpaper {
    pub id: String,
    pub title: String,
    pub description: String,
    pub video_url: String,
    pub thumbnail_url: String,
    pub category_slug: String,
    pub duration_secs: f64,
    pub width: u32,
    pub height: u32,
    pub file_size_bytes: u64,
    pub video_format: String,
    pub has_audio: bool,
    pub audio_allowed: bool,
    pub published: bool,
    #[serde(default)]
    pub is_favorite: bool,
    #[serde(default)]
    pub last_used_at: Option<i64>,
    pub created_at: String,
    #[serde(default)]
    pub is_test_entry: bool,
    #[serde(default)]
    pub is_viewed: bool,
}

impl LiveWallpaper {
    pub fn created_at_utc_secs(&self) -> Option<i64> {
        crate::wallpaper::parse_timestamp_utc_secs(&self.created_at)
    }

    pub fn is_new(&self) -> bool {
        if self.is_viewed || self.is_test_entry {
            return false;
        }
        crate::wallpaper::is_within_last_7_days(&self.created_at)
    }

    pub fn resolution_label(&self) -> String {
        if self.width > 0 && self.height > 0 {
            format!("{}×{}", self.width, self.height)
        } else {
            "HD Video".to_string()
        }
    }

    pub fn duration_label(&self) -> String {
        let secs = self.duration_secs.round().max(0.0) as u64;
        if secs >= 60 {
            format!("{}:{:02}", secs / 60, secs % 60)
        } else {
            format!("{:.1}s", self.duration_secs.max(0.0))
        }
    }

    pub fn audio_badge_label(&self) -> &'static str {
        if !self.has_audio {
            "No Audio Track"
        } else if !self.audio_allowed {
            "Audio Disabled"
        } else {
            "Audio Available"
        }
    }
}

pub fn compare_live_wallpapers_newest_first(
    a: &LiveWallpaper,
    b: &LiveWallpaper,
) -> std::cmp::Ordering {
    b.created_at_utc_secs()
        .cmp(&a.created_at_utc_secs())
        .then_with(|| b.created_at.cmp(&a.created_at))
        .then_with(|| a.is_test_entry.cmp(&b.is_test_entry))
        .then_with(|| a.title.to_lowercase().cmp(&b.title.to_lowercase()))
        .then_with(|| a.id.cmp(&b.id))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stub_live(id: &str, created_at: &str, is_test_entry: bool) -> LiveWallpaper {
        LiveWallpaper {
            id: id.into(),
            title: id.into(),
            description: String::new(),
            video_url: "/tmp/v.mp4".into(),
            thumbnail_url: "/tmp/t.jpg".into(),
            category_slug: "abstract".into(),
            duration_secs: 8.0,
            width: 3840,
            height: 2160,
            file_size_bytes: 10_000,
            video_format: "MP4".into(),
            has_audio: true,
            audio_allowed: true,
            published: true,
            is_favorite: false,
            last_used_at: None,
            created_at: created_at.into(),
            is_test_entry,
            is_viewed: false,
        }
    }

    #[test]
    fn test_live_wallpaper_newest_first_sorting_and_new_badge() {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        let recent_epoch = (now - 30).to_string();
        let older_iso = "2026-12-09T14:00:00Z";
        let oldest_epoch = (now - 60 * 86_400).to_string();

        let test_entry = stub_live("test-seed", older_iso, true);
        let newest = stub_live("new-upload", &recent_epoch, false);
        let stale = stub_live("stale-upload", &oldest_epoch, false);
        let undated = stub_live("undated", "", false);

        assert!(newest.is_new());
        assert!(!test_entry.is_new());
        assert!(!stale.is_new());
        assert!(!undated.is_new());

        let mut viewed_newest = newest.clone();
        viewed_newest.is_viewed = true;
        assert!(!viewed_newest.is_new());

        let mut items = vec![
            undated.clone(),
            test_entry.clone(),
            stale.clone(),
            newest.clone(),
        ];
        items.sort_by(compare_live_wallpapers_newest_first);
        let ids: Vec<&str> = items.iter().map(|w| w.id.as_str()).collect();
        assert_eq!(ids, vec!["new-upload", "test-seed", "stale-upload", "undated"]);
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LiveDownloadRecord {
    pub wallpaper_id: String,
    pub title: String,
    pub local_video_path: String,
    pub local_thumbnail_path: String,
    pub file_size_bytes: u64,
    pub created_at: i64,
}
