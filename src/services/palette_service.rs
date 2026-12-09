use crate::backend::WallpaperRepository;
use crate::utils::color::{
    boost_palette_vivid, extract_backdrop_gradient_and_rgba, extract_palette_from_file,
    extract_vivid_backdrop_from_pixels_with_stats,
    extract_vivid_backdrop_from_thumb_file_with_stats, SidebarPalette,
};
use crate::utils::diagnostics::{trace_log, DiagnosticsLog};
use crate::utils::paths::AppPaths;
use crate::wallpaper::Wallpaper;
use gtk4::gdk;
use gtk4::glib;
use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, RwLock};

#[derive(Clone)]
pub struct PaletteService {
    cache: Arc<RwLock<HashMap<String, SidebarPalette>>>,
    vivid_cache: Arc<RwLock<HashMap<String, SidebarPalette>>>,
    backdrop_lru: Arc<Mutex<BackdropCache>>,
    backdrop_raw_lru: Arc<Mutex<RawBackdropCache>>,
    diag: DiagnosticsLog,
}

struct BackdropCache {
    cap: usize,
    map: HashMap<String, gdk::Texture>,
    order: VecDeque<String>,
}

struct RawBackdropCache {
    cap: usize,
    map: HashMap<String, Vec<u8>>,
    order: VecDeque<String>,
}

impl RawBackdropCache {
    fn new(cap: usize) -> Self {
        Self {
            cap,
            map: HashMap::with_capacity(cap),
            order: VecDeque::with_capacity(cap),
        }
    }

    fn get(&mut self, key: &str) -> Option<Vec<u8>> {
        let buf = self.map.get(key)?.clone();
        self.order.retain(|k| k != key);
        self.order.push_back(key.to_string());
        Some(buf)
    }

    fn insert(&mut self, key: String, buf: Vec<u8>) {
        if self.map.contains_key(&key) {
            self.order.retain(|k| k != &key);
        } else if self.map.len() >= self.cap {
            if let Some(evicted) = self.order.pop_front() {
                self.map.remove(&evicted);
            }
        }
        self.order.push_back(key.clone());
        self.map.insert(key, buf);
    }
}

impl BackdropCache {
    fn new(cap: usize) -> Self {
        Self {
            cap,
            map: HashMap::with_capacity(cap),
            order: VecDeque::with_capacity(cap),
        }
    }

    fn get(&mut self, key: &str) -> Option<gdk::Texture> {
        let tex = self.map.get(key)?.clone();
        self.order.retain(|k| k != key);
        self.order.push_back(key.to_string());
        Some(tex)
    }

    fn insert(&mut self, key: String, tex: gdk::Texture) {
        if self.map.contains_key(&key) {
            self.order.retain(|k| k != &key);
        } else if self.map.len() >= self.cap {
            if let Some(evicted) = self.order.pop_front() {
                self.map.remove(&evicted);
            }
        }
        self.order.push_back(key.clone());
        self.map.insert(key, tex);
    }
}

impl PaletteService {
    pub fn new(diag: DiagnosticsLog) -> Self {
        Self {
            cache: Arc::new(RwLock::new(HashMap::new())),
            vivid_cache: Arc::new(RwLock::new(HashMap::new())),
            backdrop_lru: Arc::new(Mutex::new(BackdropCache::new(28))),
            backdrop_raw_lru: Arc::new(Mutex::new(RawBackdropCache::new(64))),
            diag,
        }
    }

    pub fn warm_from_wallpapers<R: WallpaperRepository + ?Sized + 'static>(
        &self,
        wallpapers: &[Wallpaper],
        paths: &AppPaths,
        repo: Arc<R>,
    ) {
        let mut missing = Vec::new();
        if let Ok(mut guard) = self.cache.write() {
            for w in wallpapers {
                if let Some(p) = w.palette {
                    guard.insert(w.id.clone(), p);
                } else {
                    missing.push((w.id.clone(), paths.wallpaper_file(&w.filename)));
                }
            }
        }

        if missing.is_empty() {
            return;
        }

        let cache = self.cache.clone();
        let diag = self.diag.clone();
        std::thread::Builder::new()
            .name("wallex-palette-precompute".into())
            .spawn(move || {
                let total = missing.len();
                for (id, file_path) in missing {
                    if let Some(pal) = extract_palette_from_file(&file_path) {
                        if let Ok(mut g) = cache.write() {
                            g.insert(id.clone(), pal);
                        }
                        let _ = repo.save_palette(&id, &pal);
                    }
                }
                diag.record(
                    "PaletteService",
                    format!("Precomputed & cached {total} wallpaper color palettes"),
                );
            })
            .ok();
    }

    pub fn insert_cached(&self, wallpaper_id: &str, palette: SidebarPalette) {
        if let Ok(mut guard) = self.cache.write() {
            guard.insert(wallpaper_id.to_string(), palette);
        }
    }

    pub fn get(&self, wallpaper_id: &str) -> Option<SidebarPalette> {
        self.cache
            .read()
            .ok()
            .and_then(|g| g.get(wallpaper_id).copied())
    }

    pub fn get_vivid_entry(&self, key: &str) -> Option<(SidebarPalette, Option<Vec<u8>>)> {
        let pal = self
            .vivid_cache
            .read()
            .ok()
            .and_then(|g| g.get(key).copied())?;
        let raw = self.backdrop_raw_lru.lock().ok().and_then(|mut g| g.get(key));
        Some((pal, raw))
    }

    pub fn get_boosted_fallback(&self, key: &str) -> Option<SidebarPalette> {
        self.get(key).map(boost_palette_vivid)
    }

    pub fn store_vivid_entry(&self, key: String, pal: SidebarPalette, raw: Option<Vec<u8>>) {
        if let Ok(mut g) = self.vivid_cache.write() {
            g.insert(key.clone(), pal);
        }
        if let Some(buf) = raw {
            if let Ok(mut g) = self.backdrop_raw_lru.lock() {
                g.insert(key, buf);
            }
        }
    }

    /// Computes and caches a vivid per-wallpaper `(SidebarPalette, 28x44 RGBA8 buffer)`
    /// strictly from pre-decoded RGBA8 sample pixels or a pre-generated small disk thumbnail file.
    /// Intended for background worker threads; never decodes the original image.
    pub fn extract_vivid_from_thumbnail_source(
        &self,
        key: &str,
        pixels_rgba: Option<(u32, u32, Vec<u8>)>,
        thumb_file: Option<PathBuf>,
    ) -> Option<(SidebarPalette, Option<Vec<u8>>)> {
        if let Some(cached) = self.get_vivid_entry(key) {
            if cached.1.is_some() {
                trace_log("Palette", format!("key={key} src=memory_cache"));
                return Some(cached);
            }
        }

        let mut source_name = "none";
        let extracted = pixels_rgba
            .and_then(|(w, h, px)| {
                source_name = "sample_rgba";
                extract_vivid_backdrop_from_pixels_with_stats(w, h, &px, false)
            })
            .or_else(|| {
                thumb_file
                    .as_deref()
                    .filter(|p| p.exists())
                    .and_then(|p| {
                        source_name = "thumb_file";
                        extract_vivid_backdrop_from_thumb_file_with_stats(p)
                    })
            });

        if let Some((pal, _w, _h, raw, stats)) = extracted {
            trace_log(
                "Palette",
                format!(
                    "key={key} src={source_name} clusters={} mean_chroma={:.4} neutral={} top={} mid={} bottom={}",
                    stats.cluster_count,
                    stats.mean_chroma,
                    stats.is_neutral,
                    pal.top.to_hex(),
                    pal.mid.to_hex(),
                    pal.bottom.to_hex()
                ),
            );
            self.store_vivid_entry(key.to_string(), pal, Some(raw.clone()));
            return Some((pal, Some(raw)));
        }

        None
    }

    pub fn texture_from_rgba(w: u32, h: u32, raw: Vec<u8>) -> Option<gdk::Texture> {
        if w == 0 || h == 0 || raw.len() < (w * h * 4) as usize {
            return None;
        }
        let bytes = glib::Bytes::from_owned(raw);
        Some(
            gdk::MemoryTexture::new(
                w as i32,
                h as i32,
                gdk::MemoryFormat::R8g8b8a8,
                &bytes,
                (w * 4) as usize,
            )
            .into(),
        )
    }

    /// Ensures palette extraction happens asynchronously if missing for a wallpaper opened
    /// from any dashboard (including Downloads or local paths).
    pub fn request_palette_and_backdrop(
        &self,
        key: String,
        path: PathBuf,
        light_mode: bool,
    ) -> async_channel::Receiver<(SidebarPalette, Option<gdk::Texture>)> {
        let (tx, rx) = async_channel::bounded(1);

        let pal_cached = self.get(&key);
        let tex_cached = self.backdrop_lru.lock().ok().and_then(|mut g| g.get(&key));

        if let (Some(pal), Some(tex)) = (pal_cached, tex_cached) {
            let effective = if light_mode {
                pal.adapt_for_light_mode()
            } else {
                pal
            };
            let _ = tx.try_send((effective, Some(tex)));
            return rx;
        }

        let cache = self.cache.clone();
        let lru = self.backdrop_lru.clone();
        std::thread::Builder::new()
            .name("wallex-glass-backdrop".into())
            .spawn(move || {
                let (base_pal, blur_buf) = match extract_backdrop_gradient_and_rgba(&path) {
                    Some((pal, w, h, raw)) => (pal, Some((w, h, raw))),
                    None => (
                        pal_cached
                            .or_else(|| extract_palette_from_file(&path))
                            .unwrap_or_else(SidebarPalette::neutral_dark),
                        None,
                    ),
                };
                if let Ok(mut g) = cache.write() {
                    g.insert(key.clone(), base_pal);
                }
                let effective = if light_mode {
                    base_pal.adapt_for_light_mode()
                } else {
                    base_pal
                };
                glib::MainContext::default().invoke(move || {
                    let tex = blur_buf.map(|(w, h, raw)| {
                        let bytes = glib::Bytes::from_owned(raw);
                        let t: gdk::Texture = gdk::MemoryTexture::new(
                            w as i32,
                            h as i32,
                            gdk::MemoryFormat::R8g8b8a8,
                            &bytes,
                            (w * 4) as usize,
                        )
                        .into();
                        if let Ok(mut g) = lru.lock() {
                            g.insert(key, t.clone());
                        }
                        t
                    });
                    let _ = tx.send_blocking((effective, tex));
                });
            })
            .ok();

        rx
    }

    pub fn blend_for_visible(&self, visible: &[(String, f32)], light_mode: bool) -> SidebarPalette {
        let pairs: Vec<(SidebarPalette, f32)> = {
            let guard = match self.cache.read() {
                Ok(g) => g,
                Err(_) => {
                    return if light_mode {
                        SidebarPalette::neutral_light()
                    } else {
                        SidebarPalette::neutral_dark()
                    };
                }
            };
            visible
                .iter()
                .filter_map(|(id, w)| guard.get(id).copied().map(|p| (p, *w)))
                .collect()
        };

        let base =
            SidebarPalette::blend_weighted(&pairs).unwrap_or_else(SidebarPalette::neutral_dark);
        if light_mode {
            base.adapt_for_light_mode()
        } else {
            base
        }
    }

    pub fn cache_len(&self) -> usize {
        self.cache.read().map(|g| g.len()).unwrap_or(0)
    }
}
