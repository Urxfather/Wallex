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
}

impl LiveWallpaper {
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

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LiveDownloadRecord {
    pub wallpaper_id: String,
    pub title: String,
    pub local_video_path: String,
    pub local_thumbnail_path: String,
    pub file_size_bytes: u64,
    pub created_at: i64,
}
