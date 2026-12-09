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

pub use desktop_wallpaper::DesktopWallpaperService;
pub use download_manager::DownloadManager;
pub use image_loader::{
    compute_preview_target_bounds, CancelToken, ImageLoaderService, TextureKind,
    DEFAULT_PREVIEW_MAX_H, DEFAULT_PREVIEW_MAX_W,
};
pub use keyring::{DesktopKeyring, SecretString};
pub use live_engine::{LivePlaybackManager, LivePlaybackState};
pub use palette_service::PaletteService;
pub use remote_uploader::{
    collect_images_in_folder, create_remote_category, inspect_local_image, parse_tags_input,
    start_upload_batch, RemoteCategoryOutcome, UploadCollection, UploadEvent, UploadJobSpec,
    UploadStage, ValidatedLocalImage, UPLOAD_CATEGORIES,
};
pub use sidebar_tint_controller::{sample_widgets_leftmost_thirds, SidebarTintController};
pub use source_importer::{
    discover_source_categories, start_source_import, ImportCancelHandle, SourceCategoryEntry,
    SourceDiscoveryResult, SourceImportEvent, SourceImportMode, SourceImportSpec,
    WALLEX_SOURCE_CATEGORIES,
};
pub use thumbnail_cache::ThumbnailCache;
pub use video_probe::{
    generate_video_thumbnail, probe_video_file, validate_video_extension, VideoMetadata,
};
