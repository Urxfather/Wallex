pub mod desktop_wallpaper;
pub mod download_manager;
pub mod image_loader;
pub mod keyring;
pub mod live_engine;
pub mod palette_service;
pub mod remote_uploader;
pub mod sidebar_tint_controller;
pub mod source_importer;
pub mod thumbnail_cache;
pub mod video_probe;
pub mod waywallen_engine;

pub use desktop_wallpaper::DesktopWallpaperService;
pub use download_manager::DownloadManager;
pub use image_loader::{
    compute_preview_target_bounds, CancelToken, ImageLoaderService, TextureKind,
    DEFAULT_PREVIEW_MAX_H, DEFAULT_PREVIEW_MAX_W,
};
pub use keyring::{DesktopKeyring, SecretString};
pub use live_engine::{LiveEngineBackend, LivePlaybackManager, LivePlaybackState, RecoveryOutcome};
pub use palette_service::PaletteService;
pub use remote_uploader::{
    collect_images_in_folder, create_remote_category, format_eta_secs, format_speed_mbps,
    generate_static_thumbnail, inspect_local_image, parse_tags_input,
    start_live_upload_batch_cancellable, start_upload_batch, start_upload_batch_cancellable,
    upload_live_wallpaper_to_cloud, upload_live_wallpaper_to_cloud_with_options,
    delete_remote_live_wallpaper, update_remote_live_wallpaper, LiveBatchEvent, LiveBatchJobSpec,
    LiveCloudUploadCheckpoint, LiveCloudUploadRequest, LiveCloudUploadResult,
    LiveCloudUploadTimings, RemoteCategoryOutcome, StaticUploadCheckpoint, UploadCollection,
    UploadEvent, UploadJobSpec, UploadStage, ValidatedLocalImage, MAX_PARALLEL_LIVE_UPLOADS,
    UPLOAD_CATEGORIES,
};
pub use sidebar_tint_controller::{sample_widgets_leftmost_thirds, SidebarTintController};
pub use source_importer::{
    discover_source_categories, start_source_import, ImportCancelHandle, SourceCategoryEntry,
    SourceDiscoveryResult, SourceImportEvent, SourceImportMode, SourceImportSpec,
    WALLEX_SOURCE_CATEGORIES,
};
pub use thumbnail_cache::ThumbnailCache;
pub use video_probe::{
    collect_videos_in_folder, compute_preview_window_size, compute_video_content_id,
    ffmpeg_thumb_spawn_count, generate_video_thumbnail, generate_video_thumbnail_with_options,
    is_valid_thumbnail_file, prepare_custom_thumbnail_for_upload, probe_video_file,
    probe_video_file_cancellable, resolve_fast_preview_video, validate_and_normalize_thumbnail,
    validate_video_extension, PreparedCustomThumbnail, VideoMetadata,
};
pub use waywallen_engine::{
    DesktopRenderReadiness, WaywallenApplyOutcome, WaywallenDisplay, WaywallenEngine,
    WaywallenInstallation, WaywallenTelemetry, LEGACY_EXTENSION_UUID, WAYWALLEN_EXTENSION_UUID,
};
