use crate::backend::dharmx_adapter::{DharmxSourceAdapter, DharmxUpstreamEntry, LicenseAuditStatus};
use crate::backend::provider::AdminApiService;
use crate::services::ThumbnailCache;
use crate::storage::{sqlite::epoch_now, SqliteStorage};
use crate::utils::paths::AppPaths;
use crate::wallpaper::{
    AdminOverview, AdminSessionToken, AuthError, CategoryInfo, ProcessingJob, ProcessingProgress,
    ProcessingStage, SourceConfig, StorageStats, Wallpaper,
};
use std::sync::{Arc, Mutex};

/// Documents the planned remote backend architecture without faking live network connections
/// or hardcoding cloud credentials.
#[derive(Debug, Clone)]
pub struct CloudflareStackBlueprint {
    pub workers_endpoint_configured: bool,
    pub d1_database_binding: &'static str,
    pub r2_bucket_binding: &'static str,
    pub github_actions_pipeline: &'static str,
    pub ai_classifier_runtime: &'static str,
}

impl Default for CloudflareStackBlueprint {
    fn default() -> Self {
        let configured = std::env::var("WALLEX_API_URL")
            .map(|v| !v.trim().is_empty())
            .unwrap_or(true);
        Self {
            workers_endpoint_configured: configured,
            d1_database_binding: "wallex-db (Cloudflare D1)",
            r2_bucket_binding: "wallex-media-r2 (Planned)",
            github_actions_pipeline: ".github/workflows/ingest-walls.yml (Planned)",
            ai_classifier_runtime: "OpenCLIP ViT-B/32 + ONNX Runtime (Mock Local Pipeline)",
        }
    }
}

#[derive(Clone)]
pub struct MockAdminApiService {
    storage: SqliteStorage,
    paths: AppPaths,
    thumbs: ThumbnailCache,
    progress: Arc<Mutex<ProcessingProgress>>,
}

impl MockAdminApiService {
    pub fn new(storage: SqliteStorage, paths: AppPaths, thumbs: ThumbnailCache) -> Self {
        Self {
            storage,
            paths,
            thumbs,
            progress: Arc::new(Mutex::new(ProcessingProgress {
                active: false,
                paused: false,
                stage: ProcessingStage::Idle,
                discovered: 36,
                classified: 36,
                uploaded: 0,
                failed: 1,
                total: 37,
            })),
        }
    }

    fn require_admin(&self, token: Option<&AdminSessionToken>) -> Result<String, AuthError> {
        self.storage.verify_admin_session(token)
    }
}

impl AdminApiService for MockAdminApiService {
    fn has_admin_configured(&self) -> Result<bool, AuthError> {
        self.storage.has_admin_account()
    }

    fn bootstrap_admin(
        &self,
        username: &str,
        passphrase: &str,
    ) -> Result<AdminSessionToken, AuthError> {
        self.storage.register_initial_admin(username, passphrase)
    }

    fn sign_in(&self, username: &str, passphrase: &str) -> Result<AdminSessionToken, AuthError> {
        self.storage.authenticate_admin(username, passphrase)
    }

    fn sign_out(&self, token: &AdminSessionToken) -> Result<(), String> {
        self.storage.record_audit(&token.username, "auth_logout", "Operator signed out");
        self.storage.revoke_admin_session(token)
    }

    fn get_overview(&self, token: Option<&AdminSessionToken>) -> Result<AdminOverview, AuthError> {
        let _actor = self.require_admin(token)?;
        let walls = self
            .storage
            .list_wallpapers(true)
            .map_err(AuthError::Storage)?;
        let cats = self.storage.list_categories().map_err(AuthError::Storage)?;
        let sources = self
            .storage
            .list_sources_raw()
            .map_err(AuthError::Storage)?;
        let jobs = self
            .storage
            .list_processing_jobs_raw()
            .map_err(AuthError::Storage)?;

        let published_wallpapers = walls.iter().filter(|w| w.published).count();
        let processed_images = jobs.iter().filter(|j| j.status == "Succeeded").count() + walls.len();
        let failed_jobs = jobs.iter().filter(|j| j.status == "Failed").count();
        let media_bytes: u64 = walls.iter().map(|w| w.file_size_bytes).sum();
        let (_, thumb_bytes) = self.thumbs.disk_stats();

        Ok(AdminOverview {
            total_wallpapers: walls.len(),
            published_wallpapers,
            total_categories: cats.len(),
            total_sources: sources.len(),
            processed_images,
            failed_jobs,
            storage_usage_bytes: media_bytes + thumb_bytes + self.storage.db_size_bytes(),
        })
    }

    fn list_sources(&self, token: Option<&AdminSessionToken>) -> Result<Vec<SourceConfig>, AuthError> {
        let _actor = self.require_admin(token)?;
        self.storage.list_sources_raw().map_err(AuthError::Storage)
    }

    fn add_source(
        &self,
        token: Option<&AdminSessionToken>,
        name: &str,
        url: &str,
        adapter_type: &str,
    ) -> Result<SourceConfig, AuthError> {
        let actor = self.require_admin(token)?;
        if name.trim().is_empty() || url.trim().is_empty() {
            return Err(AuthError::Storage("Source name and URL cannot be empty".into()));
        }
        let created = self
            .storage
            .add_source_raw(name, url, adapter_type)
            .map_err(AuthError::Storage)?;
        let detail = if adapter_type == "dharmx-github-schema" {
            let sample_entry = DharmxUpstreamEntry {
                relative_path: "minimal/sample.jpg".into(),
                category_hint: DharmxSourceAdapter::normalize_category("minimal").into(),
                repository_url: DharmxSourceAdapter::REPO_URL.into(),
                preview_site_url: DharmxSourceAdapter::SITE_URL.into(),
                detected_author: None,
                license_status: LicenseAuditStatus::RequiresAttributionReview,
            };
            format!(
                "Added source {} ({})",
                created.url,
                DharmxSourceAdapter::build_attribution_label(&sample_entry)
            )
        } else {
            format!("Added source {}", created.url)
        };
        self.storage.record_audit(&actor, "source_add", &detail);
        Ok(created)
    }

    fn set_source_enabled(
        &self,
        token: Option<&AdminSessionToken>,
        id: &str,
        enabled: bool,
    ) -> Result<(), AuthError> {
        let actor = self.require_admin(token)?;
        self.storage
            .toggle_source_raw(id, enabled)
            .map_err(AuthError::Storage)?;
        self.storage.record_audit(
            &actor,
            "source_toggle",
            &format!("Source {id} enabled={enabled}"),
        );
        Ok(())
    }

    fn set_source_ai_enabled(
        &self,
        token: Option<&AdminSessionToken>,
        id: &str,
        ai_enabled: bool,
    ) -> Result<(), AuthError> {
        let actor = self.require_admin(token)?;
        self.storage
            .set_source_ai_enabled_raw(id, ai_enabled)
            .map_err(AuthError::Storage)?;
        self.storage.record_audit(
            &actor,
            "source_ai_toggle",
            &format!("Source {id} ai_enabled={ai_enabled}"),
        );
        Ok(())
    }

    fn remove_source(&self, token: Option<&AdminSessionToken>, id: &str) -> Result<(), AuthError> {
        let actor = self.require_admin(token)?;
        self.storage
            .remove_source_raw(id)
            .map_err(AuthError::Storage)?;
        self.storage
            .record_audit(&actor, "source_remove", &format!("Removed source {id}"));
        Ok(())
    }

    fn get_processing_progress(
        &self,
        token: Option<&AdminSessionToken>,
    ) -> Result<ProcessingProgress, AuthError> {
        let _actor = self.require_admin(token)?;
        self.progress
            .lock()
            .map(|p| p.clone())
            .map_err(|e| AuthError::Storage(e.to_string()))
    }

    fn list_jobs(&self, token: Option<&AdminSessionToken>) -> Result<Vec<ProcessingJob>, AuthError> {
        let _actor = self.require_admin(token)?;
        self.storage
            .list_processing_jobs_raw()
            .map_err(AuthError::Storage)
    }

    fn start_processing(&self, token: Option<&AdminSessionToken>) -> Result<ProcessingProgress, AuthError> {
        let actor = self.require_admin(token)?;
        let mut p = self
            .progress
            .lock()
            .map_err(|e| AuthError::Storage(e.to_string()))?;
        p.active = true;
        p.paused = false;
        p.stage = ProcessingStage::Discovering;
        p.discovered = 36;
        p.classified = 12;
        p.uploaded = 0;
        p.total = 36;
        self.storage.record_audit(
            &actor,
            "pipeline_start",
            "Started local OpenCLIP/ONNX mock batch pipeline",
        );
        Ok(p.clone())
    }

    fn pause_processing(&self, token: Option<&AdminSessionToken>) -> Result<ProcessingProgress, AuthError> {
        let actor = self.require_admin(token)?;
        let mut p = self
            .progress
            .lock()
            .map_err(|e| AuthError::Storage(e.to_string()))?;
        if p.active {
            p.paused = true;
            p.active = false;
            p.stage = ProcessingStage::Paused;
            self.storage
                .record_audit(&actor, "pipeline_pause", "Paused mock processing batch");
        }
        Ok(p.clone())
    }

    fn step_processing(&self, token: Option<&AdminSessionToken>) -> Result<ProcessingProgress, AuthError> {
        let _actor = self.require_admin(token)?;
        let mut p = self
            .progress
            .lock()
            .map_err(|e| AuthError::Storage(e.to_string()))?;
        if !p.active || p.paused {
            return Ok(p.clone());
        }
        match p.stage {
            ProcessingStage::Discovering => {
                p.stage = ProcessingStage::ClassifyingOpenClip;
                p.classified = (p.classified + 8).min(p.total);
            }
            ProcessingStage::ClassifyingOpenClip => {
                if p.classified < p.total {
                    p.classified = (p.classified + 8).min(p.total);
                } else {
                    p.stage = ProcessingStage::EmbeddingOnnx;
                }
            }
            ProcessingStage::EmbeddingOnnx => {
                p.stage = ProcessingStage::UploadingR2;
                p.uploaded = (p.uploaded + 12).min(p.total);
            }
            ProcessingStage::UploadingR2 => {
                if p.uploaded < p.total {
                    p.uploaded = (p.uploaded + 12).min(p.total);
                } else {
                    p.stage = ProcessingStage::Completed;
                    p.active = false;
                    let _ = self.storage.upsert_processing_job_raw(&ProcessingJob {
                        id: format!("job-batch-{}", epoch_now()),
                        source_id: "src-local-curated".into(),
                        wallpaper_title: "Full Catalog Pass (36 assets)".into(),
                        stage: "OpenCLIP + ONNX Mock Sync".into(),
                        status: "Succeeded".into(),
                        error_message: None,
                        updated_at: epoch_now(),
                    });
                }
            }
            _ => {
                p.active = false;
            }
        }
        Ok(p.clone())
    }

    fn retry_failed_jobs(&self, token: Option<&AdminSessionToken>) -> Result<usize, AuthError> {
        let actor = self.require_admin(token)?;
        let retried = self
            .storage
            .retry_failed_jobs_raw()
            .map_err(AuthError::Storage)?;
        if let Ok(mut p) = self.progress.lock() {
            p.failed = 0;
        }
        self.storage.record_audit(
            &actor,
            "jobs_retry",
            &format!("Retried {retried} failed processing jobs"),
        );
        Ok(retried)
    }

    fn list_managed_wallpapers(
        &self,
        token: Option<&AdminSessionToken>,
    ) -> Result<Vec<Wallpaper>, AuthError> {
        let _actor = self.require_admin(token)?;
        self.storage
            .list_wallpapers(true)
            .map_err(AuthError::Storage)
    }

    fn set_wallpaper_published(
        &self,
        token: Option<&AdminSessionToken>,
        id: &str,
        published: bool,
    ) -> Result<(), AuthError> {
        let actor = self.require_admin(token)?;
        self.storage
            .set_wallpaper_published_raw(id, published)
            .map_err(AuthError::Storage)?;
        self.storage.record_audit(
            &actor,
            "wallpaper_publish",
            &format!("Set wallpaper {id} published={published}"),
        );
        Ok(())
    }

    fn remove_wallpaper(&self, token: Option<&AdminSessionToken>, id: &str) -> Result<(), AuthError> {
        let actor = self.require_admin(token)?;
        self.storage
            .delete_wallpaper_raw(id)
            .map_err(AuthError::Storage)?;
        self.storage
            .record_audit(&actor, "wallpaper_delete", &format!("Removed wallpaper {id}"));
        Ok(())
    }

    fn list_categories_admin(&self, token: Option<&AdminSessionToken>) -> Result<Vec<CategoryInfo>, AuthError> {
        let _actor = self.require_admin(token)?;
        self.storage.list_categories().map_err(AuthError::Storage)
    }

    fn add_category(
        &self,
        token: Option<&AdminSessionToken>,
        name: &str,
        description: &str,
        icon_name: &str,
        accent_hex: &str,
    ) -> Result<CategoryInfo, AuthError> {
        let actor = self.require_admin(token)?;
        let created = self
            .storage
            .add_category_raw(name, description, icon_name, accent_hex)
            .map_err(AuthError::Storage)?;
        self.storage.record_audit(
            &actor,
            "category_add",
            &format!("Added category '{}' (slug='{}', icon='{}', accent='{}')", created.name, created.slug, created.icon_name, created.accent_hex),
        );
        Ok(created)
    }

    fn get_storage_stats(&self, token: Option<&AdminSessionToken>) -> Result<StorageStats, AuthError> {
        let _actor = self.require_admin(token)?;
        let walls = self
            .storage
            .list_wallpapers(true)
            .map_err(AuthError::Storage)?;
        let media_bytes: u64 = walls.iter().map(|w| w.file_size_bytes).sum();
        let (thumb_count, thumb_bytes) = self.thumbs.disk_stats();
        let db_bytes = self.storage.db_size_bytes();
        let _ = &self.paths;

        Ok(StorageStats {
            total_usage_bytes: media_bytes + thumb_bytes + db_bytes,
            image_count: walls.len(),
            thumbnail_count: thumb_count,
            thumbnail_bytes: thumb_bytes,
            db_bytes,
            remote_allowance_label: "Cloudflare R2: Offline / Not Connected (Local Storage Only)"
                .to_string(),
        })
    }
}
