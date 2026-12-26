use crate::backend::provider::{LocalSqliteRepository, WallpaperRepository};
use crate::utils::diagnostics::trace_log;
use crate::utils::http::shared_http_agent;
use crate::utils::color::SidebarPalette;
use crate::wallpaper::{
    compare_wallpapers_newest_first, deduplicate_published_wallpapers,
    reconcile_categories_with_wallpapers, CategoryInfo, DownloadRecord, LiveWallpaper,
    MyMediaImportSummary, Wallpaper,
};
use serde::Deserialize;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const DEFAULT_WALLEX_API_URL: &str = "https://wallex-api.royalrishiraj123.workers.dev";

#[derive(Clone)]
pub struct CloudflareCatalogRepository {
    local: LocalSqliteRepository,
    base_url: String,
    favorites_path: PathBuf,
    agent: ureq::Agent,
    cache: Arc<Mutex<Option<(Instant, Vec<Wallpaper>)>>>,
    cat_cache: Arc<Mutex<Option<(Instant, Vec<RemoteCategory>)>>>,
    refresh_in_flight: Arc<AtomicBool>,
    refresh_waiters: Arc<Mutex<Vec<async_channel::Sender<bool>>>>,
    remote_favorites: Arc<Mutex<HashSet<String>>>,
    remote_palettes: Arc<Mutex<HashMap<String, SidebarPalette>>>,
    viewed_ids: Arc<Mutex<HashSet<String>>>,
}

#[derive(Deserialize)]
struct WallpaperResponse {
    wallpapers: Vec<RemoteWallpaper>,
}

#[derive(Deserialize)]
struct CategoryResponse {
    categories: Vec<RemoteCategory>,
}

#[derive(Clone, Deserialize)]
struct RemoteCategory {
    slug: String,
    name: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    icon_name: String,
    #[serde(default)]
    accent_hex: String,
}

#[derive(Deserialize)]
struct RemoteWallpaper {
    id: String,
    title: String,
    #[serde(default)]
    category_slug: String,
    #[serde(default)]
    category_name: String,
    image_url: String,
    #[serde(default)]
    thumbnail_url: String,
    #[serde(default)]
    width: u32,
    #[serde(default)]
    height: u32,
    #[serde(default)]
    file_size_bytes: u64,
    #[serde(default)]
    source_name: String,
    #[serde(default)]
    source_url: String,
    #[serde(default)]
    original_url: String,
    #[serde(default)]
    license_status: String,
    #[serde(default)]
    sha256_hash: Option<String>,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    tags_json: Option<String>,
    #[serde(default)]
    ingested_at: Option<String>,
    #[serde(default)]
    collection: String,
}

impl CloudflareCatalogRepository {
    pub fn new(local: LocalSqliteRepository, base_url: impl Into<String>, data_dir: PathBuf) -> Self {
        let agent = shared_http_agent().clone();
        let favorites_path = data_dir.join("cloud-favorites.json");
        let saved_favorites = std::fs::read(&favorites_path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<HashSet<String>>(&bytes).ok())
            .unwrap_or_default();
        let viewed = local.list_viewed_ids().unwrap_or_default();
        Self {
            local,
            base_url: base_url.into().trim_end_matches('/').to_string(),
            favorites_path,
            agent,
            cache: Arc::new(Mutex::new(None)),
            cat_cache: Arc::new(Mutex::new(None)),
            refresh_in_flight: Arc::new(AtomicBool::new(false)),
            refresh_waiters: Arc::new(Mutex::new(Vec::new())),
            remote_favorites: Arc::new(Mutex::new(saved_favorites)),
            remote_palettes: Arc::new(Mutex::new(HashMap::new())),
            viewed_ids: Arc::new(Mutex::new(viewed)),
        }
    }

    fn apply_live_overlays(&self, items: &mut [Wallpaper]) {
        let favs = self.remote_favorites.lock().ok().map(|g| g.clone());
        let palettes = self.remote_palettes.lock().ok().map(|g| g.clone());
        let viewed = self.viewed_ids.lock().ok().map(|g| g.clone());
        for w in items.iter_mut() {
            if let Some(ref f) = favs {
                w.is_favorite = f.contains(&w.id);
            }
            if let Some(ref v) = viewed {
                if v.contains(&w.id) {
                    w.is_viewed = true;
                }
            }
            if let Some(ref p) = palettes {
                if let Some(pal) = p.get(&w.id) {
                    w.palette = Some(*pal);
                }
            }
        }
    }

    fn fetch_remote_blocking(&self) -> bool {
        let mut updated = false;

        let wallpapers_result = self
            .agent
            .get(&format!("{}/api/wallpapers?limit=200", self.base_url))
            .call()
            .and_then(|mut r| r.body_mut().read_json::<WallpaperResponse>());
        if let Err(error) = &wallpapers_result {
            trace_log("Catalog", format!("wallpaper fetch failed: {error}"));
        }
        if let Ok(response) = wallpapers_result {
            trace_log("Catalog", format!("wallpaper fetch returned {} visible record(s)", response.wallpapers.len()));
            let favs = self.remote_favorites.lock().ok().map(|g| g.clone()).unwrap_or_default();
            let palettes = self.remote_palettes.lock().ok().map(|g| g.clone()).unwrap_or_default();
            let viewed = self.viewed_ids.lock().ok().map(|g| g.clone()).unwrap_or_default();

            let items: Vec<_> = response
                .wallpapers
                .into_iter()
                .filter(|w| !w.image_url.is_empty())
                .map(|w| {
                    let tags = if !w.tags.is_empty() {
                        w.tags
                    } else {
                        w.tags_json
                            .as_deref()
                            .and_then(|s| serde_json::from_str::<Vec<String>>(s).ok())
                            .unwrap_or_default()
                    };
                    let category = if w.category_name.is_empty() {
                        if w.category_slug.is_empty() {
                            "Other".to_string()
                        } else {
                            w.category_slug.clone()
                        }
                    } else {
                        w.category_name
                    };
                    let source = if w.source_name.is_empty() {
                        "Wallex Cloud".to_string()
                    } else {
                        w.source_name
                    };
                    let explicit_col = w.collection.trim().to_ascii_lowercase();
                    let collection = match explicit_col.as_str() {
                        "community" => "community",
                        "curated" => "curated",
                        _ => {
                            if source.to_ascii_lowercase().contains("community")
                                || source.to_ascii_lowercase().contains("dharmx")
                            {
                                "community"
                            } else {
                                "curated"
                            }
                        }
                    };
                    let aspect_ratio = if w.height > 0 {
                        let divisor = gcd(w.width, w.height).max(1);
                        format!("{}:{}", w.width / divisor, w.height / divisor)
                    } else {
                        "Unknown".to_string()
                    };
                    let ingested_at = w.ingested_at.and_then(|s| {
                        let t = s.trim();
                        if t.is_empty() { None } else { Some(t.to_string()) }
                    });
                    let is_viewed = viewed.contains(&w.id);
                    let raw_thumb = w.thumbnail_url.trim();
                    let normalized_thumb = if raw_thumb.is_empty() {
                        None
                    } else if raw_thumb.contains("?tr=")
                        && raw_thumb
                            .find('?')
                            .map(|q| raw_thumb[q + 1..].contains("?tr="))
                            .unwrap_or(false)
                    {
                        Some(raw_thumb.replace("?tr=", "&tr="))
                    } else {
                        Some(raw_thumb.to_string())
                    };
                    Wallpaper {
                        id: w.id.clone(),
                        title: w.title,
                        category,
                        tags,
                        filename: w.image_url,
                        width: w.width,
                        height: w.height,
                        aspect_ratio,
                        collection: collection.to_string(),
                        author: source.clone(),
                        source_name: source,
                        source_url: if w.source_url.is_empty() { w.original_url } else { w.source_url },
                        license: if w.license_status.is_empty() {
                            "Review attribution".to_string()
                        } else {
                            w.license_status
                        },
                        likes_count: 0,
                        file_size_bytes: w.file_size_bytes,
                        sort_order: 0,
                        is_favorite: favs.contains(&w.id),
                        published: true,
                        palette: palettes.get(&w.id).cloned(),
                        content_hash: w.sha256_hash,
                        ingested_at,
                        is_viewed,
                        thumbnail_url: normalized_thumb,
                    }
                })
                .collect();
            if let Ok(mut cache) = self.cache.lock() {
                *cache = Some((Instant::now(), items));
                updated = true;
            }
        }

        let categories_result = self
            .agent
            .get(&format!("{}/api/categories", self.base_url))
            .call()
            .and_then(|r| r.into_body().read_json::<CategoryResponse>());
        if let Err(error) = &categories_result {
            trace_log("Catalog", format!("category fetch failed: {error}"));
        }
        if let Ok(response) = categories_result {
            if let Ok(mut cat_cache) = self.cat_cache.lock() {
                *cat_cache = Some((Instant::now(), response.categories));
                updated = true;
            }
        }

        updated
    }

    fn remote_wallpapers(&self) -> Result<Vec<Wallpaper>, String> {
        let mut stale = true;
        let cached_items = if let Ok(cache) = self.cache.lock() {
            if let Some((at, items)) = cache.as_ref() {
                stale = at.elapsed() >= Duration::from_secs(60);
                let mut cloned = items.clone();
                self.apply_live_overlays(&mut cloned);
                Some(cloned)
            } else {
                None
            }
        } else {
            None
        };

        if stale {
            let _ = self.trigger_remote_refresh(false);
        }

        Ok(cached_items.unwrap_or_default())
    }

    fn combined(&self) -> Result<Vec<Wallpaper>, String> {
        let mut items = self.local.list_all_published()?;
        if let Ok(remote) = self.remote_wallpapers() {
            items.extend(remote);
        }
        Ok(deduplicate_published_wallpapers(items))
    }
}

impl WallpaperRepository for CloudflareCatalogRepository {
    fn list_explore_wallpapers(&self) -> Result<Vec<Wallpaper>, String> {
        let mut items = self.combined()?;
        items.sort_by(compare_wallpapers_newest_first);
        Ok(items)
    }

    fn list_community_wallpapers(&self) -> Result<Vec<Wallpaper>, String> {
        let mut items = self.local.list_community_wallpapers()?;
        if let Ok(remote) = self.remote_wallpapers() {
            items.extend(remote.into_iter().filter(|w| w.collection == "community"));
        }
        Ok(items)
    }

    fn list_my_media_wallpapers(&self) -> Result<Vec<Wallpaper>, String> {
        self.local.list_my_media_wallpapers()
    }

    fn list_all_published(&self) -> Result<Vec<Wallpaper>, String> { self.combined() }

    fn list_favorites(&self) -> Result<Vec<Wallpaper>, String> {
        let mut items = self.local.list_favorites()?;
        let favs = self.remote_favorites.lock().map_err(|e| e.to_string())?.clone();
        if !favs.is_empty() {
            if let Ok(remote) = self.remote_wallpapers() {
                items.extend(remote.into_iter().filter(|w| favs.contains(&w.id)));
            }
        }
        Ok(items)
    }

    fn list_categories(&self) -> Result<Vec<CategoryInfo>, String> {
        let mut items = self.local.list_categories()?;
        let mut stale = true;
        let cached_cats = if let Ok(cat_cache) = self.cat_cache.lock() {
            if let Some((at, cats)) = cat_cache.as_ref() {
                stale = at.elapsed() >= Duration::from_secs(60);
                cats.clone()
            } else {
                Vec::new()
            }
        } else {
            Vec::new()
        };
        if stale {
            let _ = self.trigger_remote_refresh(false);
        }

        let mut seen: HashSet<String> = items.iter().map(|c| c.slug.clone()).collect();
        for (order, c) in cached_cats.into_iter().enumerate() {
            if seen.insert(c.slug.clone()) {
                let icon_name = if c.icon_name.trim().is_empty() {
                    format!("wallex-cat-{}-symbolic", c.slug)
                } else {
                    c.icon_name
                };
                let accent_hex = if c.accent_hex.trim().starts_with('#') && c.accent_hex.trim().len() == 7 {
                    c.accent_hex.trim().to_string()
                } else {
                    "#8b5cf6".into()
                };
                items.push(CategoryInfo {
                    slug: c.slug.clone(),
                    name: c.name,
                    description: c.description,
                    icon_name,
                    accent_hex,
                    wallpaper_count: 0,
                    cover_filename: None,
                    sort_order: 100 + order as i32,
                });
            }
        }

        // Always reconcile every category's count & missing cover from the exact
        // published, merged, deduplicated catalog displayed in the category grid.
        if let Ok(all) = self.combined() {
            reconcile_categories_with_wallpapers(&mut items, &all);
        }

        Ok(items)
    }

    fn toggle_favorite(&self, id: &str) -> Result<bool, String> {
        let is_remote = self.remote_wallpapers().map(|ws| ws.iter().any(|w| w.id == id)).unwrap_or(false);
        if !is_remote { return self.local.toggle_favorite(id); }
        let mut favs = self.remote_favorites.lock().map_err(|e| e.to_string())?;
        if !favs.remove(id) { favs.insert(id.to_string()); }
        let favorite = favs.contains(id);
        if let Ok(bytes) = serde_json::to_vec(&*favs) {
            let tmp = self.favorites_path.with_extension("json.tmp");
            if std::fs::write(&tmp, bytes).is_ok() {
                let _ = std::fs::rename(tmp, &self.favorites_path);
            }
        }
        if let Ok(mut cache) = self.cache.lock() {
            if let Some((_, items)) = cache.as_mut() {
                for w in items.iter_mut() {
                    if w.id == id {
                        w.is_favorite = favorite;
                    }
                }
            }
        }
        Ok(favorite)
    }

    fn save_palette(&self, id: &str, palette: &SidebarPalette) -> Result<(), String> {
        if self.remote_wallpapers().map(|ws| ws.iter().any(|w| w.id == id)).unwrap_or(false) {
            self.remote_palettes.lock().map_err(|e| e.to_string())?.insert(id.to_string(), palette.clone());
            if let Ok(mut cache) = self.cache.lock() {
                if let Some((_, items)) = cache.as_mut() {
                    for w in items.iter_mut() {
                        if w.id == id {
                            w.palette = Some(*palette);
                        }
                    }
                }
            }
            Ok(())
        } else { self.local.save_palette(id, palette) }
    }

    fn mark_wallpaper_viewed(&self, id: &str) -> Result<bool, String> {
        let newly_marked = self.local.mark_wallpaper_viewed(id)?;
        if let Ok(mut viewed) = self.viewed_ids.lock() {
            viewed.insert(id.to_string());
        }
        if let Ok(mut cache) = self.cache.lock() {
            if let Some((_, items)) = cache.as_mut() {
                for w in items.iter_mut() {
                    if w.id == id {
                        w.is_viewed = true;
                    }
                }
            }
        }
        Ok(newly_marked)
    }

    fn list_downloads(&self) -> Result<Vec<DownloadRecord>, String> { self.local.list_downloads() }
    fn record_download(&self, rec: &DownloadRecord) -> Result<(), String> { self.local.record_download(rec) }
    fn remove_download(&self, id: &str) -> Result<(), String> { self.local.remove_download(id) }
    fn import_my_media(&self, paths: &[PathBuf]) -> MyMediaImportSummary { self.local.import_my_media(paths) }
    fn remove_my_media(&self, id: &str) -> Result<bool, String> { self.local.remove_my_media(id) }

    fn trigger_remote_refresh(&self, force: bool) -> Option<async_channel::Receiver<bool>> {
        if !force {
            let wall_fresh = self
                .cache
                .lock()
                .ok()
                .and_then(|g| g.as_ref().map(|(at, _)| at.elapsed() < Duration::from_secs(60)))
                .unwrap_or(false);
            let cat_fresh = self
                .cat_cache
                .lock()
                .ok()
                .and_then(|g| g.as_ref().map(|(at, _)| at.elapsed() < Duration::from_secs(60)))
                .unwrap_or(false);
            if wall_fresh && cat_fresh {
                return None;
            }
        }

        let (tx, rx) = async_channel::bounded(1);
        if let Ok(mut waiters) = self.refresh_waiters.lock() {
            waiters.push(tx);
        }

        if self
            .refresh_in_flight
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            let repo = self.clone();
            std::thread::Builder::new()
                .name("wallex-cloud-sync".into())
                .spawn(move || {
                    let changed = repo.fetch_remote_blocking();
                    repo.refresh_in_flight.store(false, Ordering::Release);
                    let waiters = repo
                        .refresh_waiters
                        .lock()
                        .map(|mut g| std::mem::take(&mut *g))
                        .unwrap_or_default();
                    for w in waiters {
                        let _ = w.send_blocking(changed);
                    }
                })
                .ok();
        }

        Some(rx)
    }

    fn check_connectivity(&self) -> Option<async_channel::Receiver<bool>> {
        let (tx, rx) = async_channel::bounded(1);
        let agent = self.agent.clone();
        let url = format!("{}/api/health", self.base_url);
        std::thread::Builder::new()
            .name("wallex-health-check".into())
            .spawn(move || {
                let ok = agent.get(&url).call().is_ok();
                let _ = tx.send_blocking(ok);
            })
            .ok();
        Some(rx)
    }
}

fn de_bool_or_int<'de, D>(deserializer: D) -> Result<bool, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let val = serde_json::Value::deserialize(deserializer)?;
    Ok(match val {
        serde_json::Value::Bool(b) => b,
        serde_json::Value::Number(n) => n.as_i64().unwrap_or(0) != 0,
        serde_json::Value::String(s) => matches!(s.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes"),
        _ => false,
    })
}

#[derive(Deserialize)]
struct LiveWallpaperApiResponse {
    #[serde(default)]
    live_wallpapers: Vec<RemoteLiveWallpaper>,
}

#[derive(Deserialize)]
struct RemoteLiveWallpaper {
    id: String,
    title: String,
    #[serde(default)]
    description: String,
    video_url: String,
    #[serde(default)]
    thumbnail_url: String,
    #[serde(default)]
    category_slug: String,
    #[serde(default)]
    duration_secs: f64,
    #[serde(default)]
    width: u32,
    #[serde(default)]
    height: u32,
    #[serde(default)]
    file_size_bytes: u64,
    #[serde(default)]
    video_format: String,
    #[serde(default, deserialize_with = "de_bool_or_int")]
    has_audio: bool,
    #[serde(default = "default_live_true", deserialize_with = "de_bool_or_int")]
    audio_allowed: bool,
    #[serde(default = "default_live_true", deserialize_with = "de_bool_or_int")]
    published: bool,
    #[serde(default)]
    created_at: String,
}

fn default_live_true() -> bool {
    true
}

/// Fetches published live wallpapers from Cloudflare Worker `GET /api/live-wallpapers`.
pub fn fetch_remote_live_wallpapers(base_url: &str) -> Result<Vec<LiveWallpaper>, String> {
    let base = base_url.trim().trim_end_matches('/');
    if base.is_empty() {
        return Ok(Vec::new());
    }
    let url = format!("{base}/api/live-wallpapers");
    let mut resp = shared_http_agent()
        .get(&url)
        .config()
        .timeout_global(Some(Duration::from_secs(15)))
        .build()
        .call()
        .map_err(|e| format!("Failed fetching remote live wallpapers: {e}"))?;
    let parsed: LiveWallpaperApiResponse = resp
        .body_mut()
        .read_json()
        .map_err(|e| format!("Invalid remote live wallpaper JSON: {e}"))?;
    Ok(parsed
        .live_wallpapers
        .into_iter()
        .filter(|r| !r.id.is_empty() && !r.video_url.is_empty())
        .map(|r| LiveWallpaper {
            id: r.id,
            title: r.title,
            description: r.description,
            video_url: r.video_url,
            thumbnail_url: r.thumbnail_url,
            category_slug: if r.category_slug.is_empty() {
                "abstract".to_string()
            } else {
                r.category_slug
            },
            duration_secs: r.duration_secs,
            width: r.width,
            height: r.height,
            file_size_bytes: r.file_size_bytes,
            video_format: if r.video_format.is_empty() {
                "MP4".to_string()
            } else {
                r.video_format
            },
            has_audio: r.has_audio,
            audio_allowed: r.audio_allowed,
            published: r.published,
            is_favorite: false,
            last_used_at: None,
            created_at: r.created_at,
            is_test_entry: false,
            is_viewed: false,
        })
        .collect())
}

fn gcd(mut a: u32, mut b: u32) -> u32 {
    while b != 0 { let remainder = a % b; a = b; b = remainder; }
    a
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::SqliteStorage;

    #[test]
    fn test_cloudflare_category_counts_match_merged_deduped_explore_catalog() {
        let dir = std::env::temp_dir().join(format!("wallex_cat_cnt_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let store = SqliteStorage::open(&dir.join("test.db")).expect("open sqlite");

        // Seed 3 local published Anime wallpapers into SQLite via catalog JSON
        let walls_dir = dir.join("wallpapers");
        std::fs::create_dir_all(&walls_dir).unwrap();
        let mut local_entries = Vec::new();
        for i in 1..=3 {
            let fname = format!("local_anime_{i}.jpg");
            std::fs::write(walls_dir.join(&fname), format!("local-bytes-{i}")).unwrap();
            local_entries.push(serde_json::json!({
                "id": format!("local-anime-{i}"),
                "title": format!("Local Anime {i}"),
                "category": "Anime",
                "tags": [],
                "filename": fname,
                "width": 1920,
                "height": 1080,
                "aspect_ratio": "16:9",
                "collection": "curated",
                "author": "Wallex",
                "source_name": "Curated",
                "source_url": "",
                "license": "MIT",
                "likes_count": 0,
                "file_size_bytes": 1000,
                "sort_order": i
            }));
        }
        let cat_file = dir.join("catalog.json");
        std::fs::write(
            &cat_file,
            serde_json::to_vec(&serde_json::json!({
                "version": 1,
                "wallpapers": local_entries
            }))
            .unwrap(),
        )
        .unwrap();
        store.seed_catalog_from_file(&cat_file).expect("seed local anime");
        let seeded_local = store.list_wallpapers(true).unwrap();
        let local_hash_1 = seeded_local[0].content_hash.clone().unwrap();
        assert_eq!(
            store.list_categories().unwrap().iter().find(|c| c.slug == "anime").unwrap().wallpaper_count,
            3
        );

        let local_repo = LocalSqliteRepository::new(store);
        let cf_repo = CloudflareCatalogRepository::new(local_repo, "https://wallex-api.example.workers.dev", dir.clone());

        // Pre-populate fresh cache with 5 remote published Anime wallpapers + 1 hash-duplicate + 1 unpublished
        let mut remote_walls = Vec::new();
        for i in 1..=5 {
            remote_walls.push(Wallpaper {
                id: format!("remote-anime-{i}"),
                title: format!("Remote Anime {i}"),
                category: "Anime".into(),
                tags: vec![],
                filename: format!("https://ik.imagekit.io/wallex/anime_{i}.jpg"),
                width: 1920,
                height: 1080,
                aspect_ratio: "16:9".into(),
                collection: "community".into(),
                author: "DharmX".into(),
                source_name: "DharmX".into(),
                source_url: String::new(),
                license: "Review".into(),
                likes_count: 0,
                file_size_bytes: 2000,
                sort_order: 0,
                is_favorite: false,
                published: true,
                palette: None,
                content_hash: Some(format!("remotehash-{i}")),
                ingested_at: Some("2026-12-07T06:00:00Z".into()),
                is_viewed: false,
                thumbnail_url: None,
            });
        }
        let mut dup_remote = remote_walls[0].clone();
        dup_remote.id = "remote-anime-dup".into();
        dup_remote.content_hash = Some(local_hash_1);
        remote_walls.push(dup_remote);

        let mut unpub_remote = remote_walls[0].clone();
        unpub_remote.id = "remote-anime-unpub".into();
        unpub_remote.content_hash = Some("unpubhash".into());
        unpub_remote.published = false;
        remote_walls.push(unpub_remote);

        *cf_repo.cache.lock().unwrap() = Some((Instant::now(), remote_walls));
        *cf_repo.cat_cache.lock().unwrap() = Some((Instant::now(), Vec::new()));

        let cats = cf_repo.list_categories().expect("list categories");
        let anime_cat = cats.iter().find(|c| c.slug == "anime").expect("anime cat");
        let explore_items = cf_repo.list_explore_wallpapers().expect("list explore");
        let opened_anime_count = explore_items
            .iter()
            .filter(|w| crate::wallpaper::wallpaper_matches_category(w, &anime_cat.name))
            .count();

        assert_eq!(anime_cat.wallpaper_count, 8);
        assert_eq!(opened_anime_count, 8);
        assert_eq!(anime_cat.wallpaper_count, opened_anime_count);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
