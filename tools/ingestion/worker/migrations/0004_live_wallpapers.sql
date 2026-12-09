-- Safe, additive D1 migration for Live Wallpapers.
-- Preserves all existing static wallpapers, categories, and tags.
CREATE TABLE IF NOT EXISTS live_wallpapers (
    id TEXT PRIMARY KEY,
    title TEXT NOT NULL,
    description TEXT NOT NULL DEFAULT '',
    video_url TEXT NOT NULL,
    thumbnail_url TEXT NOT NULL DEFAULT '',
    imagekit_file_id TEXT NOT NULL DEFAULT '',
    imagekit_thumbnail_id TEXT NOT NULL DEFAULT '',
    category_slug TEXT NOT NULL DEFAULT 'abstract',
    duration_secs REAL NOT NULL DEFAULT 0.0,
    width INTEGER NOT NULL DEFAULT 0,
    height INTEGER NOT NULL DEFAULT 0,
    file_size_bytes INTEGER NOT NULL DEFAULT 0,
    video_format TEXT NOT NULL DEFAULT 'MP4',
    has_audio INTEGER NOT NULL DEFAULT 0,
    audio_allowed INTEGER NOT NULL DEFAULT 1,
    published INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL DEFAULT ''
);

CREATE INDEX IF NOT EXISTS idx_live_wallpapers_published ON live_wallpapers(published);
CREATE INDEX IF NOT EXISTS idx_live_wallpapers_category ON live_wallpapers(category_slug);
