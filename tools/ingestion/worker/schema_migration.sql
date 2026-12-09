-- Wallex D1 schema bootstrap for the legacy, currently empty wallex-db.
-- The existing tables were verified to contain zero rows before this reset.
-- Do not run against a database containing data: this drops the old tables.

PRAGMA foreign_keys = OFF;

DROP TABLE IF EXISTS wallpaper_tags;
DROP TABLE IF EXISTS wallpapers;
DROP TABLE IF EXISTS tags;
DROP TABLE IF EXISTS categories;

CREATE TABLE categories (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    slug TEXT NOT NULL UNIQUE,
    name TEXT NOT NULL UNIQUE,
    description TEXT DEFAULT ''
);

CREATE TABLE wallpapers (
    id TEXT PRIMARY KEY,
    title TEXT NOT NULL,
    description TEXT NOT NULL DEFAULT '',
    category_slug TEXT NOT NULL DEFAULT 'other',
    image_url TEXT NOT NULL,
    thumbnail_url TEXT NOT NULL DEFAULT '',
    imagekit_file_id TEXT NOT NULL DEFAULT '',
    imagekit_thumbnail_id TEXT NOT NULL DEFAULT '',
    width INTEGER NOT NULL DEFAULT 0,
    height INTEGER NOT NULL DEFAULT 0,
    format TEXT NOT NULL DEFAULT '',
    file_size_bytes INTEGER NOT NULL DEFAULT 0,
    source_name TEXT NOT NULL DEFAULT '',
    source_url TEXT NOT NULL DEFAULT '',
    original_url TEXT NOT NULL DEFAULT '',
    collection TEXT NOT NULL DEFAULT 'curated',
    sha256_hash TEXT,
    phash_hex TEXT NOT NULL DEFAULT '',
    license_status TEXT NOT NULL DEFAULT 'requires_attribution_review',
    ai_model_name TEXT NOT NULL DEFAULT '',
    ai_model_version TEXT NOT NULL DEFAULT '',
    ai_confidence REAL NOT NULL DEFAULT 0.0,
    needs_review INTEGER NOT NULL DEFAULT 0,
    ingested_at TEXT NOT NULL DEFAULT ''
);

CREATE TABLE tags (
    slug TEXT PRIMARY KEY,
    name TEXT NOT NULL UNIQUE
);

CREATE TABLE wallpaper_tags (
    wallpaper_id TEXT NOT NULL,
    tag_slug TEXT NOT NULL,
    PRIMARY KEY (wallpaper_id, tag_slug),
    FOREIGN KEY (wallpaper_id) REFERENCES wallpapers(id) ON DELETE CASCADE,
    FOREIGN KEY (tag_slug) REFERENCES tags(slug) ON DELETE CASCADE
);

CREATE UNIQUE INDEX idx_wallpapers_sha256_unique
    ON wallpapers(sha256_hash)
    WHERE sha256_hash IS NOT NULL AND sha256_hash != '';
CREATE INDEX idx_wallpapers_original_url ON wallpapers(original_url);
CREATE INDEX idx_wallpapers_phash ON wallpapers(phash_hex);
CREATE INDEX idx_wallpapers_needs_review ON wallpapers(needs_review);
CREATE INDEX idx_wallpapers_collection ON wallpapers(collection);

PRAGMA foreign_keys = ON;
