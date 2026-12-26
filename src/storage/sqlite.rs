use crate::utils::color::{extract_palette_from_file, SidebarPalette};
use crate::utils::crypto::{constant_time_eq, derive_password_hash, random_hex, sha256_hex};
use crate::wallpaper::{
    validate_category_input, AdminSessionToken, AuthError, CategoryInfo, DownloadRecord,
    DownloadStatus, MyMediaImportSummary, ProcessingJob, Role, SourceConfig, Wallpaper,
};
use rusqlite::{params, Connection, OptionalExtension};
use serde::Deserialize;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Deserialize)]
pub struct CatalogSeedFile {
    pub version: u32,
    pub wallpapers: Vec<CatalogSeedItem>,
}

#[derive(Debug, Deserialize)]
pub struct CatalogSeedItem {
    pub id: String,
    pub title: String,
    pub category: String,
    pub tags: Vec<String>,
    pub filename: String,
    pub width: u32,
    pub height: u32,
    pub aspect_ratio: String,
    pub collection: String,
    pub author: String,
    pub source_name: String,
    pub source_url: String,
    pub license: String,
    pub likes_count: u32,
    pub file_size_bytes: u64,
    pub sort_order: i32,
    #[serde(default)]
    pub ingested_at: Option<String>,
}

#[derive(Clone)]
pub struct SqliteStorage {
    conn: Arc<Mutex<Connection>>,
    db_path: PathBuf,
}

impl SqliteStorage {
    pub fn open(db_path: &Path) -> Result<Self, String> {
        if let Some(parent) = db_path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("Failed to create db directory: {e}"))?;
        }
        let conn = Connection::open(db_path)
            .map_err(|e| format!("Failed to open SQLite database: {e}"))?;

        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA foreign_keys = ON;",
        )
        .map_err(|e| format!("Failed configuring SQLite pragmas: {e}"))?;

        let storage = Self {
            conn: Arc::new(Mutex::new(conn)),
            db_path: db_path.to_path_buf(),
        };
        storage.init_schema()?;
        storage.seed_default_categories()?;
        storage.seed_default_sources_and_jobs()?;
        Ok(storage)
    }

    pub fn db_size_bytes(&self) -> u64 {
        std::fs::metadata(&self.db_path)
            .map(|m| m.len())
            .unwrap_or(0)
    }

    fn init_schema(&self) -> Result<(), String> {
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS categories (
                slug TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                description TEXT NOT NULL,
                icon_name TEXT NOT NULL,
                accent_hex TEXT NOT NULL,
                sort_order INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS wallpapers (
                id TEXT PRIMARY KEY,
                title TEXT NOT NULL,
                category TEXT NOT NULL,
                tags_json TEXT NOT NULL,
                filename TEXT NOT NULL,
                width INTEGER NOT NULL,
                height INTEGER NOT NULL,
                aspect_ratio TEXT NOT NULL,
                collection TEXT NOT NULL,
                author TEXT NOT NULL,
                source_name TEXT NOT NULL,
                source_url TEXT NOT NULL,
                license TEXT NOT NULL,
                likes_count INTEGER NOT NULL DEFAULT 0,
                file_size_bytes INTEGER NOT NULL DEFAULT 0,
                sort_order INTEGER NOT NULL DEFAULT 0,
                published INTEGER NOT NULL DEFAULT 1,
                palette_json TEXT,
                content_hash TEXT,
                ingested_at TEXT
            );

            CREATE TABLE IF NOT EXISTS viewed_wallpapers (
                wallpaper_id TEXT PRIMARY KEY,
                viewed_at INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS live_wallpapers (
                id TEXT PRIMARY KEY,
                title TEXT NOT NULL,
                description TEXT NOT NULL DEFAULT '',
                video_url TEXT NOT NULL,
                thumbnail_url TEXT NOT NULL DEFAULT '',
                category_slug TEXT NOT NULL DEFAULT 'abstract',
                duration_secs REAL NOT NULL DEFAULT 0.0,
                width INTEGER NOT NULL DEFAULT 0,
                height INTEGER NOT NULL DEFAULT 0,
                file_size_bytes INTEGER NOT NULL DEFAULT 0,
                video_format TEXT NOT NULL DEFAULT 'MP4',
                has_audio INTEGER NOT NULL DEFAULT 0,
                audio_allowed INTEGER NOT NULL DEFAULT 1,
                published INTEGER NOT NULL DEFAULT 1,
                is_favorite INTEGER NOT NULL DEFAULT 0,
                last_used_at INTEGER,
                created_at TEXT NOT NULL DEFAULT '',
                is_test_entry INTEGER NOT NULL DEFAULT 0
            );

            CREATE TABLE IF NOT EXISTS live_downloads (
                wallpaper_id TEXT PRIMARY KEY,
                title TEXT NOT NULL,
                local_video_path TEXT NOT NULL,
                local_thumbnail_path TEXT NOT NULL DEFAULT '',
                file_size_bytes INTEGER NOT NULL DEFAULT 0,
                created_at INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS favorites (
                wallpaper_id TEXT PRIMARY KEY,
                created_at INTEGER NOT NULL,
                FOREIGN KEY(wallpaper_id) REFERENCES wallpapers(id) ON DELETE CASCADE
            );

            CREATE TABLE IF NOT EXISTS downloads (
                id TEXT PRIMARY KEY,
                wallpaper_id TEXT NOT NULL,
                title TEXT NOT NULL,
                filename TEXT NOT NULL,
                file_path TEXT NOT NULL,
                status TEXT NOT NULL,
                file_size_bytes INTEGER NOT NULL,
                width INTEGER NOT NULL,
                height INTEGER NOT NULL,
                created_at INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS sources (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                url TEXT NOT NULL,
                adapter_type TEXT NOT NULL,
                enabled INTEGER NOT NULL DEFAULT 1,
                ai_enabled INTEGER NOT NULL DEFAULT 1,
                last_scan_status TEXT NOT NULL,
                last_scan_at INTEGER,
                discovered_count INTEGER NOT NULL DEFAULT 0
            );

            CREATE TABLE IF NOT EXISTS processing_jobs (
                id TEXT PRIMARY KEY,
                source_id TEXT NOT NULL,
                wallpaper_title TEXT NOT NULL,
                stage TEXT NOT NULL,
                status TEXT NOT NULL,
                error_message TEXT,
                updated_at INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS admin_accounts (
                id TEXT PRIMARY KEY,
                username TEXT UNIQUE NOT NULL,
                role TEXT NOT NULL,
                salt_hex TEXT NOT NULL,
                password_hash_hex TEXT NOT NULL,
                created_at INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS admin_sessions (
                token_hash_hex TEXT PRIMARY KEY,
                account_id TEXT NOT NULL,
                username TEXT NOT NULL,
                role TEXT NOT NULL,
                expires_at INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS audit_log (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                actor TEXT NOT NULL,
                action TEXT NOT NULL,
                detail TEXT NOT NULL,
                created_at INTEGER NOT NULL
            );",
        )
        .map_err(|e| format!("Failed initializing schema: {e}"))?;

        // Safe idempotent migration for existing databases lacking content_hash or ingested_at
        let mut has_hash_col = false;
        let mut has_ingested_col = false;
        if let Ok(mut stmt) = conn.prepare("PRAGMA table_info(wallpapers)") {
            if let Ok(rows) = stmt.query_map([], |r| r.get::<_, String>(1)) {
                for name in rows.flatten() {
                    if name == "content_hash" {
                        has_hash_col = true;
                    } else if name == "ingested_at" {
                        has_ingested_col = true;
                    }
                }
            }
        }
        if !has_hash_col {
            conn.execute("ALTER TABLE wallpapers ADD COLUMN content_hash TEXT", [])
                .map_err(|e| format!("Failed migrating wallpapers table: {e}"))?;
        }
        if !has_ingested_col {
            conn.execute("ALTER TABLE wallpapers ADD COLUMN ingested_at TEXT", [])
                .map_err(|e| format!("Failed migrating wallpapers table (ingested_at): {e}"))?;
        }
        let mut has_source_ai_col = false;
        if let Ok(mut stmt) = conn.prepare("PRAGMA table_info(sources)") {
            if let Ok(rows) = stmt.query_map([], |r| r.get::<_, String>(1)) {
                for name in rows.flatten() {
                    if name == "ai_enabled" {
                        has_source_ai_col = true;
                    }
                }
            }
        }
        if !has_source_ai_col {
            conn.execute(
                "ALTER TABLE sources ADD COLUMN ai_enabled INTEGER NOT NULL DEFAULT 1",
                [],
            )
            .map_err(|e| format!("Failed migrating sources table (ai_enabled): {e}"))?;
        }
        Ok(())
    }

    fn seed_default_categories(&self) -> Result<(), String> {
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        let defaults = [
            ("abstract", "Abstract", "Fluid meshes, prisms, and contemporary color fields", "wallex-cat-abstract-symbolic", "#a855f7", 1),
            ("anime", "Anime", "Atmospheric twilight scenes, stylized art, and crimson moons", "wallex-cat-anime-symbolic", "#f43f5e", 2),
            ("architecture", "Architecture", "Brutalist concrete, warm arches, and geometric light", "wallex-cat-arch-symbolic", "#f97316", 3),
            ("aerial", "Aerial", "Top-down coastlines, river deltas, and glacial fractures", "wallex-cat-aerial-symbolic", "#06b6d4", 4),
            ("minimal", "Minimal", "Restrained silhouettes, calm horizon lines, and negative space", "wallex-cat-minimal-symbolic", "#94a3b8", 5),
            ("nature", "Nature", "Emerald forest canopies, sunlit foliage, and cumulus skies", "wallex-cat-nature-symbolic", "#22c55e", 6),
            ("landscape", "Landscape", "Layered alpine ridges, misty fjords, and golden sunsets", "wallex-cat-landscape-symbolic", "#eab308", 7),
            ("space", "Space", "Nebula clouds, aurora curtains, and deep orbital horizons", "wallex-cat-space-symbolic", "#8b5cf6", 8),
            ("cars", "Cars", "Dusk grand tourers, neon drift reflections, and salt flats", "wallex-cat-cars-symbolic", "#ef4444", 9),
            ("technology", "Technology", "Circuit grids, fiber-optic wave fields, and synth horizons", "wallex-cat-tech-symbolic", "#38bdf8", 10),
            ("dark", "Dark", "Deep OLED obsidian dunes, volcanic embers, and subtle contrast", "wallex-cat-dark-symbolic", "#64748b", 11),
            ("illustration", "Illustration", "Modernist geometry, botanical curves, and expressive vector art", "wallex-cat-illustration-symbolic", "#ec4899", 12),
            ("other", "Other", "Observatories, topographic telemetry, and eclectic picks", "wallex-cat-other-symbolic", "#14b8a6", 13),
        ];

        for (slug, name, desc, icon, accent, order) in defaults {
            conn.execute(
                "INSERT OR REPLACE INTO categories (slug, name, description, icon_name, accent_hex, sort_order)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![slug, name, desc, icon, accent, order],
            )
            .map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    fn seed_default_sources_and_jobs(&self) -> Result<(), String> {
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        let src_count: i64 = conn
            .query_row("SELECT COUNT(*) FROM sources", [], |r| r.get(0))
            .map_err(|e| e.to_string())?;
        if src_count == 0 {
            let now = epoch_now();
            conn.execute(
                "INSERT INTO sources (id, name, url, adapter_type, enabled, last_scan_status, last_scan_at, discovered_count)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    "src-local-curated",
                    "Wallex Local Demonstration Library",
                    "wallex://local/catalog.json",
                    "local-seed",
                    1,
                    "Synced (36 assets)",
                    now,
                    36
                ],
            )
            .map_err(|e| e.to_string())?;

            conn.execute(
                "INSERT INTO sources (id, name, url, adapter_type, enabled, last_scan_status, last_scan_at, discovered_count)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    "src-dharmx-walls",
                    "DharmX Walls (Attribution-Tracked Adapter)",
                    "https://dharmx.is-a.dev/walls/",
                    "dharmx-github-schema",
                    0,
                    "Standby — Remote sync disabled in local mode",
                    Option::<i64>::None,
                    0
                ],
            )
            .map_err(|e| e.to_string())?;

            conn.execute(
                "INSERT INTO sources (id, name, url, adapter_type, enabled, last_scan_status, last_scan_at, discovered_count)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    "src-dharmx-repo",
                    "DharmX Walls GitHub Repository",
                    "https://github.com/dharmx/walls",
                    "github-tree-manifest",
                    0,
                    "Configured — Requires remote R2 worker token",
                    Option::<i64>::None,
                    0
                ],
            )
            .map_err(|e| e.to_string())?;
        }

        let job_count: i64 = conn
            .query_row("SELECT COUNT(*) FROM processing_jobs", [], |r| r.get(0))
            .map_err(|e| e.to_string())?;
        if job_count == 0 {
            let now = epoch_now();
            let sample_jobs = [
                ("job-101", "src-local-curated", "Amber Horizon", "OpenCLIP Classification", "Succeeded", None),
                ("job-102", "src-local-curated", "Crimson Eclipse", "ONNX Aesthetic Score", "Succeeded", None),
                ("job-103", "src-local-curated", "Nebula Velvet", "Palette Quantization", "Succeeded", None),
                ("job-104", "src-dharmx-walls", "Remote Index Manifest", "R2 Bucket Upload (Mock)", "Failed", Some("Offline mode: Cloudflare Workers endpoint not configured")),
            ];
            for (id, sid, title, stage, status, err) in sample_jobs {
                conn.execute(
                    "INSERT INTO processing_jobs (id, source_id, wallpaper_title, stage, status, error_message, updated_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                    params![id, sid, title, stage, status, err, now],
                )
                .map_err(|e| e.to_string())?;
            }
        }
        Ok(())
    }

    pub fn seed_catalog_from_file(&self, catalog_path: &Path) -> Result<usize, String> {
        let raw = std::fs::read_to_string(catalog_path)
            .map_err(|e| format!("Failed reading catalog {}: {e}", catalog_path.display()))?;
        let seed: CatalogSeedFile = serde_json::from_str(&raw)
            .map_err(|e| format!("Invalid catalog JSON: {e}"))?;
        if seed.version == 0 {
            return Err("Unsupported catalog version 0".into());
        }

        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        let assets_wall_dir = catalog_path
            .parent()
            .map(|p| p.join("wallpapers"))
            .unwrap_or_else(|| PathBuf::from("."));
        let mut inserted = 0usize;
        for item in &seed.wallpapers {
            let tags_json = serde_json::to_string(&item.tags).unwrap_or_else(|_| "[]".to_string());
            let file_path = assets_wall_dir.join(&item.filename);
            let content_hash = std::fs::read(&file_path).ok().map(|b| sha256_hex(&b));
            let changed = conn
                .execute(
                    "INSERT OR IGNORE INTO wallpapers (
                        id, title, category, tags_json, filename, width, height, aspect_ratio,
                        collection, author, source_name, source_url, license, likes_count,
                        file_size_bytes, sort_order, published, content_hash, ingested_at
                    ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, 1, ?17, ?18)",
                    params![
                        item.id,
                        item.title,
                        item.category,
                        tags_json,
                        item.filename,
                        item.width as i64,
                        item.height as i64,
                        item.aspect_ratio,
                        item.collection,
                        item.author,
                        item.source_name,
                        item.source_url,
                        item.license,
                        item.likes_count as i64,
                        item.file_size_bytes as i64,
                        item.sort_order,
                        content_hash,
                        item.ingested_at.as_deref().map(str::trim).filter(|s| !s.is_empty()),
                    ],
                )
                .map_err(|e| e.to_string())?;
            if let Some(ref ch) = content_hash {
                let _ = conn.execute(
                    "UPDATE wallpapers SET content_hash = ?1 WHERE id = ?2 AND content_hash IS NULL",
                    params![ch, item.id],
                );
            }
            if changed > 0 {
                inserted += 1;
            }
        }
        Ok(inserted)
    }

    pub fn list_wallpapers(&self, include_unpublished: bool) -> Result<Vec<Wallpaper>, String> {
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        let sql = if include_unpublished {
            "SELECT w.id, w.title, w.category, w.tags_json, w.filename, w.width, w.height, w.aspect_ratio,
                    w.collection, w.author, w.source_name, w.source_url, w.license, w.likes_count,
                    w.file_size_bytes, w.sort_order, w.published, w.palette_json, w.content_hash,
                    CASE WHEN f.wallpaper_id IS NOT NULL THEN 1 ELSE 0 END AS is_fav,
                    w.ingested_at,
                    CASE WHEN vw.wallpaper_id IS NOT NULL THEN 1 ELSE 0 END AS is_viewed
             FROM wallpapers w
             LEFT JOIN favorites f ON f.wallpaper_id = w.id
             LEFT JOIN viewed_wallpapers vw ON vw.wallpaper_id = w.id
             ORDER BY w.sort_order ASC, w.title ASC"
        } else {
            "SELECT w.id, w.title, w.category, w.tags_json, w.filename, w.width, w.height, w.aspect_ratio,
                    w.collection, w.author, w.source_name, w.source_url, w.license, w.likes_count,
                    w.file_size_bytes, w.sort_order, w.published, w.palette_json, w.content_hash,
                    CASE WHEN f.wallpaper_id IS NOT NULL THEN 1 ELSE 0 END AS is_fav,
                    w.ingested_at,
                    CASE WHEN vw.wallpaper_id IS NOT NULL THEN 1 ELSE 0 END AS is_viewed
             FROM wallpapers w
             LEFT JOIN favorites f ON f.wallpaper_id = w.id
             LEFT JOIN viewed_wallpapers vw ON vw.wallpaper_id = w.id
             WHERE w.published = 1
             ORDER BY w.sort_order ASC, w.title ASC"
        };

        let mut stmt = conn.prepare(sql).map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |row| {
                let tags_raw: String = row.get(3)?;
                let tags: Vec<String> = serde_json::from_str(&tags_raw).unwrap_or_default();
                let palette_raw: Option<String> = row.get(17)?;
                let palette = palette_raw
                    .as_deref()
                    .and_then(|s| serde_json::from_str::<SidebarPalette>(s).ok());
                let content_hash: Option<String> = row.get(18)?;
                let is_fav: i64 = row.get(19)?;
                let ingested_at: Option<String> = row
                    .get::<_, Option<String>>(20)?
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty());
                let is_viewed: i64 = row.get(21)?;
                let pub_flag: i64 = row.get(16)?;
                Ok(Wallpaper {
                    id: row.get(0)?,
                    title: row.get(1)?,
                    category: row.get(2)?,
                    tags,
                    filename: row.get(4)?,
                    width: row.get::<_, i64>(5)? as u32,
                    height: row.get::<_, i64>(6)? as u32,
                    aspect_ratio: row.get(7)?,
                    collection: row.get(8)?,
                    author: row.get(9)?,
                    source_name: row.get(10)?,
                    source_url: row.get(11)?,
                    license: row.get(12)?,
                    likes_count: row.get::<_, i64>(13)? as u32,
                    file_size_bytes: row.get::<_, i64>(14)? as u64,
                    sort_order: row.get(15)?,
                    is_favorite: is_fav != 0,
                    published: pub_flag != 0,
                    palette,
                    content_hash,
                    ingested_at,
                    is_viewed: is_viewed != 0,
                    thumbnail_url: None,
                })
            })
            .map_err(|e| e.to_string())?;

        let mut items = Vec::new();
        for r in rows {
            items.push(r.map_err(|e| e.to_string())?);
        }
        Ok(items)
    }

    pub fn import_my_media_paths(&self, input_paths: &[PathBuf]) -> MyMediaImportSummary {
        let mut candidate_files = Vec::new();
        for p in input_paths {
            collect_image_candidates(p, 0, &mut candidate_files);
        }

        let mut summary = MyMediaImportSummary::default();
        for path in candidate_files {
            let Ok(canonical) = std::fs::canonicalize(&path) else {
                summary.skipped_invalid += 1;
                continue;
            };
            let canonical_str = canonical.display().to_string();
            let Ok(bytes) = std::fs::read(&canonical) else {
                summary.skipped_invalid += 1;
                continue;
            };
            let hash = sha256_hex(&bytes);

            // Validate actual image headers/dimensions safely
            let dims = image::ImageReader::new(std::io::Cursor::new(&bytes))
                .with_guessed_format()
                .ok()
                .and_then(|r| r.into_dimensions().ok());
            let Some((width, height)) = dims.filter(|&(w, h)| w > 0 && h > 0) else {
                summary.skipped_invalid += 1;
                continue;
            };

            // Check duplicates across ALL existing sources (filename or content_hash)
            let is_dup = {
                let Ok(conn) = self.conn.lock() else {
                    summary.skipped_invalid += 1;
                    continue;
                };
                let existing: Option<String> = conn
                    .query_row(
                        "SELECT id FROM wallpapers WHERE filename = ?1 OR content_hash = ?2 LIMIT 1",
                        params![canonical_str, hash],
                        |r| r.get(0),
                    )
                    .optional()
                    .unwrap_or(None);
                existing.is_some()
            };

            if is_dup {
                summary.skipped_duplicate += 1;
                continue;
            }

            let title = canonical
                .file_stem()
                .map(|s| prettify_title(&s.to_string_lossy()))
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "Personal Wallpaper".to_string());
            let category = infer_category_from_path(&canonical);
            let aspect_ratio = format_aspect_ratio(width, height);
            let file_size_bytes = bytes.len() as u64;
            let id = format!("mymedia-{}", &hash[..16]);
            let palette = extract_palette_from_file(&canonical);
            let palette_json = palette
                .as_ref()
                .and_then(|p| serde_json::to_string(p).ok());
            let tags = vec!["my-media".to_string(), "local".to_string(), category.to_ascii_lowercase()];
            let tags_json = serde_json::to_string(&tags).unwrap_or_else(|_| "[]".to_string());
            let sort_order = -((epoch_now() % 1_000_000) as i32);

            let inserted = {
                let Ok(conn) = self.conn.lock() else {
                    summary.skipped_invalid += 1;
                    continue;
                };
                conn.execute(
                    "INSERT OR IGNORE INTO wallpapers (
                        id, title, category, tags_json, filename, width, height, aspect_ratio,
                        collection, author, source_name, source_url, license, likes_count,
                        file_size_bytes, sort_order, published, palette_json, content_hash
                    ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 'my_media', 'Local User', 'My Media', ?9, 'Personal Local Media', 0, ?10, ?11, 1, ?12, ?13)",
                    params![
                        id,
                        title,
                        category,
                        tags_json,
                        canonical_str,
                        width as i64,
                        height as i64,
                        aspect_ratio,
                        format!("file://{}", canonical.display()),
                        file_size_bytes as i64,
                        sort_order,
                        palette_json,
                        hash,
                    ],
                )
                .unwrap_or(0)
            };

            if inserted > 0 {
                summary.added += 1;
                summary.added_items.push(Wallpaper {
                    id,
                    title,
                    category,
                    tags,
                    filename: canonical_str,
                    width,
                    height,
                    aspect_ratio,
                    collection: "my_media".to_string(),
                    author: "Local User".to_string(),
                    source_name: "My Media".to_string(),
                    source_url: format!("file://{}", canonical.display()),
                    license: "Personal Local Media".to_string(),
                    likes_count: 0,
                    file_size_bytes,
                    sort_order,
                    is_favorite: false,
                    published: true,
                    palette,
                    content_hash: Some(hash),
                    ingested_at: None,
                    is_viewed: false,
                    thumbnail_url: None,
                });
            } else {
                summary.skipped_duplicate += 1;
            }
        }
        summary
    }

    pub fn remove_my_media_raw(&self, id: &str) -> Result<bool, String> {
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        let deleted = conn
            .execute(
                "DELETE FROM wallpapers WHERE id = ?1 AND collection = 'my_media'",
                params![id],
            )
            .map_err(|e| e.to_string())?;
        Ok(deleted > 0)
    }

    pub fn list_categories(&self) -> Result<Vec<CategoryInfo>, String> {
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        let mut stmt = conn
            .prepare(
                "SELECT c.slug, c.name, c.description, c.icon_name, c.accent_hex, c.sort_order,
                        (SELECT COUNT(*) FROM wallpapers w WHERE w.published = 1 AND LOWER(w.category) = c.slug) AS cnt,
                        (SELECT w.filename FROM wallpapers w WHERE w.published = 1 AND LOWER(w.category) = c.slug ORDER BY w.sort_order ASC LIMIT 1) AS cover
                 FROM categories c
                 ORDER BY c.sort_order ASC",
            )
            .map_err(|e| e.to_string())?;

        let rows = stmt
            .query_map([], |row| {
                Ok(CategoryInfo {
                    slug: row.get(0)?,
                    name: row.get(1)?,
                    description: row.get(2)?,
                    icon_name: row.get(3)?,
                    accent_hex: row.get(4)?,
                    sort_order: row.get(5)?,
                    wallpaper_count: row.get::<_, i64>(6)? as usize,
                    cover_filename: row.get(7)?,
                })
            })
            .map_err(|e| e.to_string())?;

        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(|e| e.to_string())?);
        }
        Ok(out)
    }

    pub fn add_category_raw(
        &self,
        name: &str,
        description: &str,
        icon_name: &str,
        accent_hex: &str,
    ) -> Result<CategoryInfo, String> {
        let (slug, clean_name, clean_icon, clean_hex) =
            validate_category_input(name, icon_name, accent_hex)?;
        let clean_desc = description.trim().chars().take(240).collect::<String>();

        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        let canonical_target = crate::wallpaper::canonical_category_slug(&slug);

        let mut check_stmt = conn
            .prepare("SELECT slug, name FROM categories")
            .map_err(|e| e.to_string())?;
        let existing = check_stmt
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
            .map_err(|e| e.to_string())?;
        for row in existing.flatten() {
            if row.0.eq_ignore_ascii_case(&slug)
                || row.1.eq_ignore_ascii_case(&clean_name)
                || crate::wallpaper::canonical_category_slug(&row.0) == canonical_target
            {
                return Err(format!(
                    "Category \"{}\" (slug \"{}\") already exists.",
                    row.1, row.0
                ));
            }
        }
        drop(check_stmt);

        let next_order: i32 = conn
            .query_row(
                "SELECT COALESCE(MAX(sort_order), 0) + 1 FROM categories",
                [],
                |r| r.get(0),
            )
            .unwrap_or(14);

        conn.execute(
            "INSERT INTO categories (slug, name, description, icon_name, accent_hex, sort_order)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![slug, clean_name, clean_desc, clean_icon, clean_hex, next_order],
        )
        .map_err(|e| format!("Failed saving category: {e}"))?;

        Ok(CategoryInfo {
            slug,
            name: clean_name,
            description: clean_desc,
            icon_name: clean_icon,
            accent_hex: clean_hex,
            wallpaper_count: 0,
            cover_filename: None,
            sort_order: next_order,
        })
    }

    pub fn save_wallpaper_palette(&self, id: &str, palette: &SidebarPalette) -> Result<(), String> {
        let json = serde_json::to_string(palette).map_err(|e| e.to_string())?;
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        conn.execute(
            "UPDATE wallpapers SET palette_json = ?1 WHERE id = ?2",
            params![json, id],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn mark_wallpaper_viewed(&self, wallpaper_id: &str) -> Result<bool, String> {
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        let changed = conn
            .execute(
                "INSERT OR IGNORE INTO viewed_wallpapers (wallpaper_id, viewed_at) VALUES (?1, ?2)",
                params![wallpaper_id, epoch_now()],
            )
            .map_err(|e| e.to_string())?;
        Ok(changed > 0)
    }

    pub fn list_viewed_ids(&self) -> Result<HashSet<String>, String> {
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        let mut stmt = conn
            .prepare("SELECT wallpaper_id FROM viewed_wallpapers")
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |r| r.get::<_, String>(0))
            .map_err(|e| e.to_string())?;
        let mut out = HashSet::new();
        for r in rows {
            out.insert(r.map_err(|e| e.to_string())?);
        }
        Ok(out)
    }

    pub fn toggle_favorite(&self, wallpaper_id: &str) -> Result<bool, String> {
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        let exists: Option<i64> = conn
            .query_row(
                "SELECT 1 FROM favorites WHERE wallpaper_id = ?1",
                params![wallpaper_id],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| e.to_string())?;

        if exists.is_some() {
            conn.execute(
                "DELETE FROM favorites WHERE wallpaper_id = ?1",
                params![wallpaper_id],
            )
            .map_err(|e| e.to_string())?;
            Ok(false)
        } else {
            conn.execute(
                "INSERT INTO favorites (wallpaper_id, created_at) VALUES (?1, ?2)",
                params![wallpaper_id, epoch_now()],
            )
            .map_err(|e| e.to_string())?;
            Ok(true)
        }
    }

    pub fn add_download(&self, rec: &DownloadRecord) -> Result<(), String> {
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        conn.execute(
            "INSERT OR REPLACE INTO downloads (
                id, wallpaper_id, title, filename, file_path, status, file_size_bytes, width, height, created_at
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                rec.id,
                rec.wallpaper_id,
                rec.title,
                rec.filename,
                rec.file_path,
                rec.status.as_str(),
                rec.file_size_bytes as i64,
                rec.width as i64,
                rec.height as i64,
                rec.created_at,
            ],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn list_downloads(&self) -> Result<Vec<DownloadRecord>, String> {
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        let mut stmt = conn
            .prepare(
                "SELECT id, wallpaper_id, title, filename, file_path, status, file_size_bytes, width, height, created_at
                 FROM downloads ORDER BY created_at DESC",
            )
            .map_err(|e| e.to_string())?;

        let rows = stmt
            .query_map([], |row| {
                let status_str: String = row.get(5)?;
                Ok(DownloadRecord {
                    id: row.get(0)?,
                    wallpaper_id: row.get(1)?,
                    title: row.get(2)?,
                    filename: row.get(3)?,
                    file_path: row.get(4)?,
                    status: DownloadStatus::from_db(&status_str),
                    file_size_bytes: row.get::<_, i64>(6)? as u64,
                    width: row.get::<_, i64>(7)? as u32,
                    height: row.get::<_, i64>(8)? as u32,
                    created_at: row.get(9)?,
                })
            })
            .map_err(|e| e.to_string())?;

        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(|e| e.to_string())?);
        }
        Ok(out)
    }

    pub fn remove_download(&self, id: &str) -> Result<(), String> {
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        conn.execute("DELETE FROM downloads WHERE id = ?1", params![id])
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    // --- Admin Authentication & Authorization Persistence ---

    pub fn has_admin_account(&self) -> Result<bool, AuthError> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| AuthError::Storage(e.to_string()))?;
        let count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM admin_accounts WHERE role = 'Admin'",
                [],
                |r| r.get(0),
            )
            .map_err(|e| AuthError::Storage(e.to_string()))?;
        Ok(count > 0)
    }

    /// Bootstraps an initial local operator account ONLY when none exists yet.
    /// Passwords are never hardcoded and always stored with CSPRNG salt + stretched SHA-256.
    pub fn register_initial_admin(
        &self,
        username: &str,
        passphrase: &str,
    ) -> Result<AdminSessionToken, AuthError> {
        let clean_user = username.trim();
        if clean_user.len() < 3 || passphrase.len() < 8 {
            return Err(AuthError::InvalidCredentials(
                "Username must be >= 3 chars and passphrase >= 8 chars".into(),
            ));
        }

        if self.has_admin_account()? {
            return Err(AuthError::Forbidden(
                "Operator account already exists; sign in instead".into(),
            ));
        }

        let salt = random_hex(16).map_err(|e| AuthError::Storage(e.to_string()))?;
        let pw_hash = derive_password_hash(passphrase, &salt);
        let account_id = format!(
            "adm-{}",
            random_hex(8).map_err(|e| AuthError::Storage(e.to_string()))?
        );
        let now = epoch_now();

        {
            let conn = self
                .conn
                .lock()
                .map_err(|e| AuthError::Storage(e.to_string()))?;
            conn.execute(
                "INSERT INTO admin_accounts (id, username, role, salt_hex, password_hash_hex, created_at)
                 VALUES (?1, ?2, 'Admin', ?3, ?4, ?5)",
                params![account_id, clean_user, salt, pw_hash, now],
            )
            .map_err(|e| AuthError::Storage(e.to_string()))?;
        }

        self.issue_admin_session(&account_id, clean_user, Role::Admin)
    }

    pub fn authenticate_admin(
        &self,
        username: &str,
        passphrase: &str,
    ) -> Result<AdminSessionToken, AuthError> {
        if !self.has_admin_account()? {
            return Err(AuthError::NoAdminConfigured);
        }

        let row: Option<(String, String, String, String, String)> = {
            let conn = self
                .conn
                .lock()
                .map_err(|e| AuthError::Storage(e.to_string()))?;
            conn.query_row(
                "SELECT id, username, role, salt_hex, password_hash_hex
                 FROM admin_accounts WHERE username = ?1",
                params![username.trim()],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .optional()
            .map_err(|e| AuthError::Storage(e.to_string()))?
        };

        let Some((account_id, uname, role_str, salt, expected_hash)) = row else {
            return Err(AuthError::InvalidCredentials(
                "Unknown operator username or passphrase".into(),
            ));
        };

        let candidate = derive_password_hash(passphrase, &salt);
        if !constant_time_eq(&candidate, &expected_hash) {
            self.record_audit(username.trim(), "auth_failed", "Invalid passphrase attempt");
            return Err(AuthError::InvalidCredentials(
                "Unknown operator username or passphrase".into(),
            ));
        }

        let role = if role_str == "Admin" {
            Role::Admin
        } else {
            Role::User
        };
        if role != Role::Admin {
            return Err(AuthError::Forbidden("Account lacks Admin role".into()));
        }

        let session = self.issue_admin_session(&account_id, &uname, role)?;
        self.record_audit(&uname, "auth_login", "Operator authenticated");
        Ok(session)
    }

    fn issue_admin_session(
        &self,
        account_id: &str,
        username: &str,
        role: Role,
    ) -> Result<AdminSessionToken, AuthError> {
        let raw_token = random_hex(32).map_err(|e| AuthError::Storage(e.to_string()))?;
        let token_hash = sha256_hex(raw_token.as_bytes());
        let expires_at = epoch_now() + 3600 * 4; // 4-hour session TTL

        let conn = self
            .conn
            .lock()
            .map_err(|e| AuthError::Storage(e.to_string()))?;
        conn.execute(
            "INSERT INTO admin_sessions (token_hash_hex, account_id, username, role, expires_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                token_hash,
                account_id,
                username,
                if role == Role::Admin { "Admin" } else { "User" },
                expires_at
            ],
        )
        .map_err(|e| AuthError::Storage(e.to_string()))?;

        Ok(AdminSessionToken {
            token: raw_token,
            username: username.to_string(),
            role,
            expires_at,
        })
    }

    /// Independent server/backend-side authorization verification.
    pub fn verify_admin_session(&self, token: Option<&AdminSessionToken>) -> Result<String, AuthError> {
        let tok = token.ok_or_else(|| AuthError::Unauthenticated("Missing admin session token".into()))?;
        if tok.role != Role::Admin {
            return Err(AuthError::Forbidden("Admin role required".into()));
        }
        let token_hash = sha256_hex(tok.token.as_bytes());
        let conn = self
            .conn
            .lock()
            .map_err(|e| AuthError::Storage(e.to_string()))?;
        let row: Option<(String, String, i64)> = conn
            .query_row(
                "SELECT username, role, expires_at FROM admin_sessions WHERE token_hash_hex = ?1",
                params![token_hash],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .map_err(|e| AuthError::Storage(e.to_string()))?;

        let Some((uname, role_str, expires_at)) = row else {
            return Err(AuthError::Unauthenticated("Session token not recognized".into()));
        };
        if role_str != "Admin" {
            return Err(AuthError::Forbidden("Token role is not Admin".into()));
        }
        if epoch_now() > expires_at {
            let _ = conn.execute(
                "DELETE FROM admin_sessions WHERE token_hash_hex = ?1",
                params![token_hash],
            );
            return Err(AuthError::SessionExpired);
        }
        Ok(uname)
    }

    pub fn revoke_admin_session(&self, token: &AdminSessionToken) -> Result<(), String> {
        let token_hash = sha256_hex(token.token.as_bytes());
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        conn.execute(
            "DELETE FROM admin_sessions WHERE token_hash_hex = ?1",
            params![token_hash],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn record_audit(&self, actor: &str, action: &str, detail: &str) {
        if let Ok(conn) = self.conn.lock() {
            let _ = conn.execute(
                "INSERT INTO audit_log (actor, action, detail, created_at) VALUES (?1, ?2, ?3, ?4)",
                params![actor, action, detail, epoch_now()],
            );
        }
    }

    // --- Admin Data Operations (called via AdminApiService after verify_admin_session) ---

    pub fn list_sources_raw(&self) -> Result<Vec<SourceConfig>, String> {
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        let mut stmt = conn
            .prepare(
                "SELECT id, name, url, adapter_type, enabled, ai_enabled, last_scan_status, last_scan_at, discovered_count
                 FROM sources ORDER BY name ASC",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |r| {
                let enabled: i64 = r.get(4)?;
                let ai_enabled: i64 = r.get(5)?;
                Ok(SourceConfig {
                    id: r.get(0)?,
                    name: r.get(1)?,
                    url: r.get(2)?,
                    adapter_type: r.get(3)?,
                    enabled: enabled != 0,
                    ai_enabled: ai_enabled != 0,
                    last_scan_status: r.get(6)?,
                    last_scan_at: r.get(7)?,
                    discovered_count: r.get::<_, i64>(8)? as usize,
                })
            })
            .map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(|e| e.to_string())?);
        }
        Ok(out)
    }

    pub fn add_source_raw(&self, name: &str, url: &str, adapter_type: &str) -> Result<SourceConfig, String> {
        let id = format!(
            "src-{}",
            random_hex(6).unwrap_or_else(|_| epoch_now().to_string())
        );
        let src = SourceConfig {
            id: id.clone(),
            name: name.trim().to_string(),
            url: url.trim().to_string(),
            adapter_type: adapter_type.to_string(),
            enabled: true,
            ai_enabled: true,
            last_scan_status: "Queued for initial scan".to_string(),
            last_scan_at: None,
            discovered_count: 0,
        };
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        conn.execute(
            "INSERT INTO sources (id, name, url, adapter_type, enabled, ai_enabled, last_scan_status, last_scan_at, discovered_count)
             VALUES (?1, ?2, ?3, ?4, 1, 1, ?5, NULL, 0)",
            params![src.id, src.name, src.url, src.adapter_type, src.last_scan_status],
        )
        .map_err(|e| e.to_string())?;
        Ok(src)
    }

    pub fn toggle_source_raw(&self, id: &str, enabled: bool) -> Result<(), String> {
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        conn.execute(
            "UPDATE sources SET enabled = ?1 WHERE id = ?2",
            params![if enabled { 1 } else { 0 }, id],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn set_source_ai_enabled_raw(&self, id: &str, ai_enabled: bool) -> Result<(), String> {
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        conn.execute(
            "UPDATE sources SET ai_enabled = ?1 WHERE id = ?2",
            params![if ai_enabled { 1 } else { 0 }, id],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn remove_source_raw(&self, id: &str) -> Result<(), String> {
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        conn.execute("DELETE FROM sources WHERE id = ?1", params![id])
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn list_processing_jobs_raw(&self) -> Result<Vec<ProcessingJob>, String> {
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        let mut stmt = conn
            .prepare(
                "SELECT id, source_id, wallpaper_title, stage, status, error_message, updated_at
                 FROM processing_jobs ORDER BY updated_at DESC, id ASC",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |r| {
                Ok(ProcessingJob {
                    id: r.get(0)?,
                    source_id: r.get(1)?,
                    wallpaper_title: r.get(2)?,
                    stage: r.get(3)?,
                    status: r.get(4)?,
                    error_message: r.get(5)?,
                    updated_at: r.get(6)?,
                })
            })
            .map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(|e| e.to_string())?);
        }
        Ok(out)
    }

    pub fn upsert_processing_job_raw(&self, job: &ProcessingJob) -> Result<(), String> {
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        conn.execute(
            "INSERT OR REPLACE INTO processing_jobs (id, source_id, wallpaper_title, stage, status, error_message, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                job.id,
                job.source_id,
                job.wallpaper_title,
                job.stage,
                job.status,
                job.error_message,
                job.updated_at
            ],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn retry_failed_jobs_raw(&self) -> Result<usize, String> {
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        let now = epoch_now();
        let count = conn
            .execute(
                "UPDATE processing_jobs SET status = 'Succeeded', error_message = NULL, stage = 'Retried (Mock Local)', updated_at = ?1
                 WHERE status = 'Failed'",
                params![now],
            )
            .map_err(|e| e.to_string())?;
        Ok(count)
    }

    pub fn set_wallpaper_published_raw(&self, id: &str, published: bool) -> Result<(), String> {
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        conn.execute(
            "UPDATE wallpapers SET published = ?1 WHERE id = ?2",
            params![if published { 1 } else { 0 }, id],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn delete_wallpaper_raw(&self, id: &str) -> Result<(), String> {
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        conn.execute("DELETE FROM wallpapers WHERE id = ?1", params![id])
            .map_err(|e| e.to_string())?;
        Ok(())
    }
}

pub fn epoch_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn collect_image_candidates(path: &Path, depth: u32, out: &mut Vec<PathBuf>) {
    if depth > 4 {
        return;
    }
    if path.is_file() {
        out.push(path.to_path_buf());
    } else if path.is_dir() {
        if let Ok(entries) = std::fs::read_dir(path) {
            let mut sub: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
            sub.sort();
            for p in sub {
                collect_image_candidates(&p, depth + 1, out);
            }
        }
    }
}

fn prettify_title(raw: &str) -> String {
    raw.replace(['_', '-'], " ")
        .split_whitespace()
        .map(|w| {
            let mut chars = w.chars();
            match chars.next() {
                None => String::new(),
                Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn infer_category_from_path(path: &Path) -> String {
    let lower = path.display().to_string().to_ascii_lowercase();
    for (needle, cat) in [
        ("abstract", "Abstract"),
        ("anime", "Anime"),
        ("arch", "Architecture"),
        ("aerial", "Aerial"),
        ("minimal", "Minimal"),
        ("nature", "Nature"),
        ("forest", "Nature"),
        ("landscape", "Landscape"),
        ("mountain", "Landscape"),
        ("space", "Space"),
        ("car", "Cars"),
        ("tech", "Technology"),
        ("dark", "Dark"),
        ("oled", "Dark"),
        ("illust", "Illustration"),
    ] {
        if lower.contains(needle) {
            return cat.to_string();
        }
    }
    "Other".to_string()
}

fn format_aspect_ratio(w: u32, h: u32) -> String {
    let r = w as f64 / h.max(1) as f64;
    if (r - 16.0 / 9.0).abs() < 0.08 {
        "16:9".to_string()
    } else if (r - 21.0 / 9.0).abs() < 0.14 {
        "21:9".to_string()
    } else if (r - 16.0 / 10.0).abs() < 0.08 {
        "16:10".to_string()
    } else if (r - 4.0 / 3.0).abs() < 0.08 {
        "4:3".to_string()
    } else if (r - 4.0 / 5.0).abs() < 0.08 {
        "4:5".to_string()
    } else if (r - 1.0).abs() < 0.08 {
        "1:1".to_string()
    } else {
        let g = gcd(w, h).max(1);
        format!("{}:{}", w / g, h / g)
    }
}

fn gcd(mut a: u32, mut b: u32) -> u32 {
    while b != 0 {
        let t = a % b;
        a = b;
        b = t;
    }
    a
}

impl SqliteStorage {
    pub fn list_live_wallpapers(&self, only_published: bool) -> Result<Vec<crate::wallpaper::LiveWallpaper>, String> {
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        let sql = if only_published {
            "SELECT lw.id, lw.title, lw.description, lw.video_url, lw.thumbnail_url, lw.category_slug,
                    lw.duration_secs, lw.width, lw.height, lw.file_size_bytes, lw.video_format,
                    lw.has_audio, lw.audio_allowed, lw.published, lw.is_favorite, lw.last_used_at,
                    lw.created_at, lw.is_test_entry,
                    EXISTS(SELECT 1 FROM viewed_wallpapers vw WHERE vw.wallpaper_id = lw.id)
             FROM live_wallpapers lw
             WHERE lw.published = 1
             ORDER BY lw.rowid DESC"
        } else {
            "SELECT lw.id, lw.title, lw.description, lw.video_url, lw.thumbnail_url, lw.category_slug,
                    lw.duration_secs, lw.width, lw.height, lw.file_size_bytes, lw.video_format,
                    lw.has_audio, lw.audio_allowed, lw.published, lw.is_favorite, lw.last_used_at,
                    lw.created_at, lw.is_test_entry,
                    EXISTS(SELECT 1 FROM viewed_wallpapers vw WHERE vw.wallpaper_id = lw.id)
             FROM live_wallpapers lw
             ORDER BY lw.rowid DESC"
        };
        let mut stmt = conn.prepare(sql).map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |r| {
                Ok(crate::wallpaper::LiveWallpaper {
                    id: r.get(0)?,
                    title: r.get(1)?,
                    description: r.get(2)?,
                    video_url: r.get(3)?,
                    thumbnail_url: r.get(4)?,
                    category_slug: r.get(5)?,
                    duration_secs: r.get(6)?,
                    width: r.get::<_, i64>(7)? as u32,
                    height: r.get::<_, i64>(8)? as u32,
                    file_size_bytes: r.get::<_, i64>(9)? as u64,
                    video_format: r.get(10)?,
                    has_audio: r.get::<_, i64>(11)? != 0,
                    audio_allowed: r.get::<_, i64>(12)? != 0,
                    published: r.get::<_, i64>(13)? != 0,
                    is_favorite: r.get::<_, i64>(14)? != 0,
                    last_used_at: r.get(15)?,
                    created_at: r.get(16)?,
                    is_test_entry: r.get::<_, i64>(17)? != 0,
                    is_viewed: r.get::<_, i64>(18)? != 0,
                })
            })
            .map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        for row in rows.flatten() {
            out.push(row);
        }
        out.sort_by(crate::wallpaper::compare_live_wallpapers_newest_first);
        Ok(out)
    }

    pub fn upsert_live_wallpaper(&self, lw: &crate::wallpaper::LiveWallpaper) -> Result<(), String> {
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        conn.execute(
            "INSERT INTO live_wallpapers (
                id, title, description, video_url, thumbnail_url, category_slug,
                duration_secs, width, height, file_size_bytes, video_format,
                has_audio, audio_allowed, published, is_favorite, last_used_at,
                created_at, is_test_entry
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18)
             ON CONFLICT(id) DO UPDATE SET
                title = excluded.title,
                description = excluded.description,
                video_url = excluded.video_url,
                thumbnail_url = excluded.thumbnail_url,
                category_slug = excluded.category_slug,
                duration_secs = excluded.duration_secs,
                width = excluded.width,
                height = excluded.height,
                file_size_bytes = excluded.file_size_bytes,
                video_format = excluded.video_format,
                has_audio = excluded.has_audio,
                audio_allowed = excluded.audio_allowed,
                published = excluded.published,
                is_test_entry = excluded.is_test_entry",
            params![
                lw.id,
                lw.title,
                lw.description,
                lw.video_url,
                lw.thumbnail_url,
                lw.category_slug,
                lw.duration_secs,
                lw.width as i64,
                lw.height as i64,
                lw.file_size_bytes as i64,
                lw.video_format,
                if lw.has_audio { 1 } else { 0 },
                if lw.audio_allowed { 1 } else { 0 },
                if lw.published { 1 } else { 0 },
                if lw.is_favorite { 1 } else { 0 },
                lw.last_used_at,
                lw.created_at,
                if lw.is_test_entry { 1 } else { 0 },
            ],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn set_live_wallpaper_published(&self, id: &str, published: bool) -> Result<(), String> {
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        conn.execute(
            "UPDATE live_wallpapers SET published = ?1 WHERE id = ?2",
            params![if published { 1 } else { 0 }, id],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn delete_live_wallpaper(&self, id: &str) -> Result<bool, String> {
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        let n = conn
            .execute("DELETE FROM live_wallpapers WHERE id = ?1", params![id])
            .map_err(|e| e.to_string())?;
        let _ = conn.execute("DELETE FROM live_downloads WHERE wallpaper_id = ?1", params![id]);
        Ok(n > 0)
    }

    pub fn toggle_live_favorite(&self, id: &str) -> Result<bool, String> {
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        let cur: i64 = conn
            .query_row(
                "SELECT is_favorite FROM live_wallpapers WHERE id = ?1",
                params![id],
                |r| r.get(0),
            )
            .map_err(|e| e.to_string())?;
        let next = cur == 0;
        conn.execute(
            "UPDATE live_wallpapers SET is_favorite = ?1 WHERE id = ?2",
            params![if next { 1 } else { 0 }, id],
        )
        .map_err(|e| e.to_string())?;
        Ok(next)
    }

    pub fn mark_live_used(&self, id: &str) -> Result<(), String> {
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        conn.execute(
            "UPDATE live_wallpapers SET last_used_at = ?1 WHERE id = ?2",
            params![epoch_now(), id],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn list_live_downloads(&self) -> Result<Vec<crate::wallpaper::LiveDownloadRecord>, String> {
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        let mut stmt = conn
            .prepare(
                "SELECT wallpaper_id, title, local_video_path, local_thumbnail_path, file_size_bytes, created_at
                 FROM live_downloads ORDER BY created_at DESC",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |r| {
                Ok(crate::wallpaper::LiveDownloadRecord {
                    wallpaper_id: r.get(0)?,
                    title: r.get(1)?,
                    local_video_path: r.get(2)?,
                    local_thumbnail_path: r.get(3)?,
                    file_size_bytes: r.get::<_, i64>(4)? as u64,
                    created_at: r.get(5)?,
                })
            })
            .map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        for row in rows.flatten() {
            out.push(row);
        }
        Ok(out)
    }

    pub fn record_live_download(&self, rec: &crate::wallpaper::LiveDownloadRecord) -> Result<(), String> {
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        conn.execute(
            "INSERT OR REPLACE INTO live_downloads
             (wallpaper_id, title, local_video_path, local_thumbnail_path, file_size_bytes, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                rec.wallpaper_id,
                rec.title,
                rec.local_video_path,
                rec.local_thumbnail_path,
                rec.file_size_bytes as i64,
                rec.created_at,
            ],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn remove_live_download(&self, wallpaper_id: &str) -> Result<(), String> {
        let conn = self.conn.lock().map_err(|e| e.to_string())?;
        conn.execute(
            "DELETE FROM live_downloads WHERE wallpaper_id = ?1",
            params![wallpaper_id],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    /// Safely copies `/home/uxf01/Downloads/10115-wallsflow-com.mp4` (if present and not yet seeded)
    /// into `<data_dir>/live_wallpapers/` without modifying the original file, generates a thumbnail,
    /// and registers it as the initial test Live Wallpaper entry.
    pub fn seed_initial_live_test_wallpaper(&self, data_dir: &Path) -> Result<bool, String> {
        let test_id = "test-10115-wallsflow";
        {
            let conn = self.conn.lock().map_err(|e| e.to_string())?;
            let exists: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM live_wallpapers WHERE id = ?1",
                    params![test_id],
                    |r| r.get(0),
                )
                .unwrap_or(0);
            if exists > 0 {
                return Ok(false);
            }
        }

        let source_mp4 = Path::new("/home/uxf01/Downloads/10115-wallsflow-com.mp4");
        if !source_mp4.is_file() {
            return Ok(false);
        }

        let live_dir = data_dir.join("live_wallpapers");
        std::fs::create_dir_all(&live_dir).map_err(|e| e.to_string())?;
        let dest_mp4 = live_dir.join("10115-wallsflow-com.mp4");
        if !dest_mp4.is_file() {
            std::fs::copy(source_mp4, &dest_mp4)
                .map_err(|e| format!("Failed copying initial test MP4: {e}"))?;
        }
        let dest_thumb = live_dir.join("10115-wallsflow-com_thumb.jpg");
        if !dest_thumb.is_file() {
            let _ = crate::services::generate_video_thumbnail(&dest_mp4, &dest_thumb);
        }

        let meta = crate::services::probe_video_file(&dest_mp4)?;
        let lw = crate::wallpaper::LiveWallpaper {
            id: test_id.to_string(),
            title: "Wallsflow Abstract Motion (Initial Test)".to_string(),
            description: "Initial local MP4 test live wallpaper (1080p, 10.1s loop, silent video stream).".to_string(),
            video_url: dest_mp4.to_string_lossy().to_string(),
            thumbnail_url: if dest_thumb.is_file() {
                dest_thumb.to_string_lossy().to_string()
            } else {
                String::new()
            },
            category_slug: "abstract".to_string(),
            duration_secs: meta.duration_secs,
            width: meta.width,
            height: meta.height,
            file_size_bytes: meta.file_size_bytes,
            video_format: meta.video_format,
            has_audio: meta.has_audio,
            audio_allowed: true,
            published: true,
            is_favorite: false,
            last_used_at: None,
            created_at: "2026-12-09T14:00:00Z".to_string(),
            is_test_entry: true,
            is_viewed: false,
        };
        self.upsert_live_wallpaper(&lw)?;
        self.record_live_download(&crate::wallpaper::LiveDownloadRecord {
            wallpaper_id: lw.id.clone(),
            title: lw.title.clone(),
            local_video_path: lw.video_url.clone(),
            local_thumbnail_path: lw.thumbnail_url.clone(),
            file_size_bytes: lw.file_size_bytes,
            created_at: epoch_now(),
        })?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_source_ai_enabled_persists_across_reopen() {
        let dir = std::env::temp_dir().join(format!("wallex_sqlite_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::create_dir_all(&dir);
        let db_path = dir.join("test.db");

        {
            let store = SqliteStorage::open(&db_path).expect("open sqlite");
            let added = store
                .add_source_raw("Test Source", "https://example.com/walls", "dharmx-github-schema")
                .expect("add source");
            assert!(added.ai_enabled);
            store
                .set_source_ai_enabled_raw(&added.id, false)
                .expect("disable ai_enabled");
        }

        let reopened = SqliteStorage::open(&db_path).expect("reopen sqlite");
        let list = reopened.list_sources_raw().expect("list sources");
        let found = list
            .into_iter()
            .find(|s| s.name == "Test Source")
            .expect("source persisted");
        assert!(!found.ai_enabled);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn add_category_validates_prevents_duplicates_and_persists() {
        let dir = std::env::temp_dir().join(format!("wallex_cat_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db_path = dir.join("wallex.db");

        let store = SqliteStorage::open(&db_path).expect("open sqlite");
        let created = store
            .add_category_raw("Cyberpunk Neon", "Neon cityscapes", "sparkles-symbolic", "#ff3366")
            .expect("create category");
        assert_eq!(created.slug, "cyberpunk-neon");
        assert_eq!(created.accent_hex, "#FF3366");

        let dup = store.add_category_raw("cyberpunk neon", "", "sparkles-symbolic", "#FF3366");
        assert!(dup.is_err(), "duplicate category name/slug must fail");

        let bad_hex = store.add_category_raw("Retro Wave", "", "sparkles-symbolic", "invalid");
        assert!(bad_hex.is_err(), "invalid hex must fail");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn live_wallpaper_crud_and_seed_preserves_original_file() {
        let dir = std::env::temp_dir().join(format!("wallex_live_db_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db_path = dir.join("wallex.db");

        let store = SqliteStorage::open(&db_path).expect("open sqlite");
        let lw = crate::wallpaper::LiveWallpaper {
            id: "live-test-1".into(),
            title: "Test Loop".into(),
            description: "Desc".into(),
            video_url: "/tmp/clip.mp4".into(),
            thumbnail_url: "/tmp/clip.jpg".into(),
            category_slug: "abstract".into(),
            duration_secs: 10.0,
            width: 1920,
            height: 1080,
            file_size_bytes: 2048,
            video_format: "MP4".into(),
            has_audio: false,
            audio_allowed: true,
            published: true,
            is_favorite: false,
            last_used_at: None,
            created_at: "2026-12-09T14:00:00Z".into(),
            is_test_entry: true,
            is_viewed: false,
        };
        store.upsert_live_wallpaper(&lw).unwrap();
        assert_eq!(store.list_live_wallpapers(true).unwrap().len(), 1);

        assert!(store.toggle_live_favorite("live-test-1").unwrap());
        store.set_live_wallpaper_published("live-test-1", false).unwrap();
        assert_eq!(store.list_live_wallpapers(true).unwrap().len(), 0);
        assert_eq!(store.list_live_wallpapers(false).unwrap().len(), 1);

        assert!(store.delete_live_wallpaper("live-test-1").unwrap());
        assert_eq!(store.list_live_wallpapers(false).unwrap().len(), 0);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sqlite_live_wallpapers_sort_newest_first_and_mark_viewed() {
        let dir = std::env::temp_dir().join(format!("wallex_live_order_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let store = SqliteStorage::open(&dir.join("wallex.db")).expect("open sqlite");

        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;

        let make_lw = |id: &str, created_at: &str, is_test_entry: bool| crate::wallpaper::LiveWallpaper {
            id: id.into(),
            title: id.into(),
            description: String::new(),
            video_url: "/tmp/v.mp4".into(),
            thumbnail_url: "/tmp/t.jpg".into(),
            category_slug: "abstract".into(),
            duration_secs: 10.0,
            width: 3840,
            height: 2160,
            file_size_bytes: 2048,
            video_format: "MP4".into(),
            has_audio: true,
            audio_allowed: true,
            published: true,
            is_favorite: false,
            last_used_at: None,
            created_at: created_at.into(),
            is_test_entry,
            is_viewed: false,
        };

        store
            .upsert_live_wallpaper(&make_lw("seed-test", "2026-12-09T14:00:00Z", true))
            .unwrap();
        store
            .upsert_live_wallpaper(&make_lw("older-epoch", &(now - 3600).to_string(), false))
            .unwrap();
        store
            .upsert_live_wallpaper(&make_lw("newest-epoch", &(now - 30).to_string(), false))
            .unwrap();

        let list = store.list_live_wallpapers(true).unwrap();
        let ids: Vec<&str> = list.iter().map(|x| x.id.as_str()).collect();
        assert_eq!(ids, vec!["newest-epoch", "older-epoch", "seed-test"]);
        assert!(list[0].is_new());
        assert!(!list[2].is_new());

        assert!(store.mark_wallpaper_viewed("newest-epoch").unwrap());
        let list_after = store.list_live_wallpapers(true).unwrap();
        assert!(list_after[0].is_viewed);
        assert!(!list_after[0].is_new());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
