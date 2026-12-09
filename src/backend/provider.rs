use crate::storage::SqliteStorage;
use crate::utils::color::SidebarPalette;
use crate::wallpaper::{
    deduplicate_published_wallpapers, reconcile_categories_with_wallpapers, AdminOverview,
    AdminSessionToken, AuthError, CategoryInfo, DownloadRecord, MyMediaImportSummary,
    ProcessingJob, ProcessingProgress, SourceConfig, StorageStats, Wallpaper,
};
use std::collections::HashSet;
use std::path::PathBuf;

/// Repository abstraction allowing seamless replacement of local SQLite storage
/// with a remote Cloudflare Workers + D1 + R2 API client in future versions.
pub trait WallpaperRepository: Send + Sync {
    fn list_explore_wallpapers(&self) -> Result<Vec<Wallpaper>, String>;
    fn list_community_wallpapers(&self) -> Result<Vec<Wallpaper>, String>;
    fn list_my_media_wallpapers(&self) -> Result<Vec<Wallpaper>, String>;
    fn list_all_published(&self) -> Result<Vec<Wallpaper>, String>;
    fn list_favorites(&self) -> Result<Vec<Wallpaper>, String>;
    fn list_categories(&self) -> Result<Vec<CategoryInfo>, String>;
    fn toggle_favorite(&self, wallpaper_id: &str) -> Result<bool, String>;
    fn mark_wallpaper_viewed(&self, wallpaper_id: &str) -> Result<bool, String>;
    fn save_palette(&self, wallpaper_id: &str, palette: &SidebarPalette) -> Result<(), String>;
    fn list_downloads(&self) -> Result<Vec<DownloadRecord>, String>;
    fn record_download(&self, rec: &DownloadRecord) -> Result<(), String>;
    fn remove_download(&self, id: &str) -> Result<(), String>;
    fn import_my_media(&self, paths: &[PathBuf]) -> MyMediaImportSummary;
    fn remove_my_media(&self, id: &str) -> Result<bool, String>;
    fn trigger_remote_refresh(&self, _force: bool) -> Option<async_channel::Receiver<bool>> {
        None
    }
    fn check_connectivity(&self) -> Option<async_channel::Receiver<bool>> {
        None
    }
}

/// Administrative backend contract enforcing independent token authentication and
/// role authorization on every call (never relying on UI button hiding).
pub trait AdminApiService: Send + Sync {
    fn has_admin_configured(&self) -> Result<bool, AuthError>;
    fn bootstrap_admin(
        &self,
        username: &str,
        passphrase: &str,
    ) -> Result<AdminSessionToken, AuthError>;
    fn sign_in(&self, username: &str, passphrase: &str) -> Result<AdminSessionToken, AuthError>;
    fn sign_out(&self, token: &AdminSessionToken) -> Result<(), String>;

    fn get_overview(&self, token: Option<&AdminSessionToken>) -> Result<AdminOverview, AuthError>;
    fn list_sources(&self, token: Option<&AdminSessionToken>) -> Result<Vec<SourceConfig>, AuthError>;
    fn add_source(
        &self,
        token: Option<&AdminSessionToken>,
        name: &str,
        url: &str,
        adapter_type: &str,
    ) -> Result<SourceConfig, AuthError>;
    fn set_source_enabled(
        &self,
        token: Option<&AdminSessionToken>,
        id: &str,
        enabled: bool,
    ) -> Result<(), AuthError>;
    fn set_source_ai_enabled(
        &self,
        token: Option<&AdminSessionToken>,
        id: &str,
        ai_enabled: bool,
    ) -> Result<(), AuthError>;
    fn remove_source(&self, token: Option<&AdminSessionToken>, id: &str) -> Result<(), AuthError>;

    fn get_processing_progress(
        &self,
        token: Option<&AdminSessionToken>,
    ) -> Result<ProcessingProgress, AuthError>;
    fn list_jobs(&self, token: Option<&AdminSessionToken>) -> Result<Vec<ProcessingJob>, AuthError>;
    fn start_processing(&self, token: Option<&AdminSessionToken>) -> Result<ProcessingProgress, AuthError>;
    fn pause_processing(&self, token: Option<&AdminSessionToken>) -> Result<ProcessingProgress, AuthError>;
    fn step_processing(&self, token: Option<&AdminSessionToken>) -> Result<ProcessingProgress, AuthError>;
    fn retry_failed_jobs(&self, token: Option<&AdminSessionToken>) -> Result<usize, AuthError>;

    fn list_managed_wallpapers(
        &self,
        token: Option<&AdminSessionToken>,
    ) -> Result<Vec<Wallpaper>, AuthError>;
    fn set_wallpaper_published(
        &self,
        token: Option<&AdminSessionToken>,
        id: &str,
        published: bool,
    ) -> Result<(), AuthError>;
    fn remove_wallpaper(&self, token: Option<&AdminSessionToken>, id: &str) -> Result<(), AuthError>;
    fn list_categories_admin(&self, token: Option<&AdminSessionToken>) -> Result<Vec<CategoryInfo>, AuthError>;
    fn add_category(
        &self,
        token: Option<&AdminSessionToken>,
        name: &str,
        description: &str,
        icon_name: &str,
        accent_hex: &str,
    ) -> Result<CategoryInfo, AuthError>;
    fn get_storage_stats(&self, token: Option<&AdminSessionToken>) -> Result<StorageStats, AuthError>;
}

#[derive(Clone)]
pub struct LocalSqliteRepository {
    storage: SqliteStorage,
}

impl LocalSqliteRepository {
    pub fn new(storage: SqliteStorage) -> Self {
        Self { storage }
    }
    pub fn list_viewed_ids(&self) -> Result<HashSet<String>, String> {
        self.storage.list_viewed_ids()
    }

    pub fn list_wallpapers(&self, include_unpublished: bool) -> Result<Vec<Wallpaper>, String> {
        self.storage.list_wallpapers(include_unpublished)
    }
}

impl WallpaperRepository for LocalSqliteRepository {
    /// Returns integrated Explore feed combining Curated, Community, and My Media wallpapers,
    /// deduplicating by ID, canonical filename, and content hash.
    fn list_explore_wallpapers(&self) -> Result<Vec<Wallpaper>, String> {
        let all = self.storage.list_wallpapers(false)?;
        Ok(deduplicate_published_wallpapers(all))
    }

    fn list_community_wallpapers(&self) -> Result<Vec<Wallpaper>, String> {
        let all = self.storage.list_wallpapers(false)?;
        Ok(all
            .into_iter()
            .filter(|w| w.collection == "community")
            .collect())
    }

    fn list_my_media_wallpapers(&self) -> Result<Vec<Wallpaper>, String> {
        let all = self.storage.list_wallpapers(false)?;
        Ok(all
            .into_iter()
            .filter(|w| w.collection == "my_media")
            .collect())
    }

    fn list_all_published(&self) -> Result<Vec<Wallpaper>, String> {
        self.storage.list_wallpapers(false)
    }

    fn list_favorites(&self) -> Result<Vec<Wallpaper>, String> {
        let all = self.storage.list_wallpapers(false)?;
        Ok(all.into_iter().filter(|w| w.is_favorite).collect())
    }

    fn list_categories(&self) -> Result<Vec<CategoryInfo>, String> {
        let mut cats = self.storage.list_categories()?;
        if let Ok(all) = self.list_explore_wallpapers() {
            reconcile_categories_with_wallpapers(&mut cats, &all);
        }
        Ok(cats)
    }

    fn toggle_favorite(&self, wallpaper_id: &str) -> Result<bool, String> {
        self.storage.toggle_favorite(wallpaper_id)
    }

    fn mark_wallpaper_viewed(&self, wallpaper_id: &str) -> Result<bool, String> {
        self.storage.mark_wallpaper_viewed(wallpaper_id)
    }

    fn save_palette(&self, wallpaper_id: &str, palette: &SidebarPalette) -> Result<(), String> {
        self.storage.save_wallpaper_palette(wallpaper_id, palette)
    }

    fn list_downloads(&self) -> Result<Vec<DownloadRecord>, String> {
        self.storage.list_downloads()
    }

    fn record_download(&self, rec: &DownloadRecord) -> Result<(), String> {
        self.storage.add_download(rec)
    }

    fn remove_download(&self, id: &str) -> Result<(), String> {
        self.storage.remove_download(id)
    }

    fn import_my_media(&self, paths: &[PathBuf]) -> MyMediaImportSummary {
        self.storage.import_my_media_paths(paths)
    }

    fn remove_my_media(&self, id: &str) -> Result<bool, String> {
        self.storage.remove_my_media_raw(id)
    }
}
