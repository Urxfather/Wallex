use crate::wallpaper::AppSettings;
use std::path::PathBuf;
use std::sync::{Arc, RwLock};

#[derive(Clone)]
pub struct SettingsStore {
    path: PathBuf,
    inner: Arc<RwLock<AppSettings>>,
}

impl SettingsStore {
    pub fn load_or_create(path: PathBuf, default_downloads_dir: String) -> Self {
        let loaded = if path.exists() {
            std::fs::read_to_string(&path)
                .ok()
                .and_then(|raw| serde_json::from_str::<AppSettings>(&raw).ok())
        } else {
            None
        };

        let settings = loaded.unwrap_or_else(|| AppSettings::default_with_dir(default_downloads_dir));
        let store = Self {
            path,
            inner: Arc::new(RwLock::new(settings)),
        };
        let _ = store.save();
        store
    }

    pub fn get(&self) -> AppSettings {
        self.inner
            .read()
            .map(|g| g.clone())
            .unwrap_or_else(|_| AppSettings::default_with_dir(String::new()))
    }

    pub fn update<F>(&self, f: F) -> Result<AppSettings, String>
    where
        F: FnOnce(&mut AppSettings),
    {
        let updated = {
            let mut guard = self
                .inner
                .write()
                .map_err(|e| format!("Settings lock poisoned: {e}"))?;
            f(&mut guard);
            guard.clone()
        };
        self.save_snapshot(&updated)?;
        Ok(updated)
    }

    pub fn save(&self) -> Result<(), String> {
        let snap = self.get();
        self.save_snapshot(&snap)
    }

    fn save_snapshot(&self, settings: &AppSettings) -> Result<(), String> {
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("Failed creating config dir: {e}"))?;
        }
        let json = serde_json::to_string_pretty(settings)
            .map_err(|e| format!("Failed serializing settings: {e}"))?;
        let tmp = self.path.with_extension("json.tmp");
        std::fs::write(&tmp, json).map_err(|e| format!("Failed writing settings: {e}"))?;
        std::fs::rename(&tmp, &self.path)
            .map_err(|e| format!("Failed committing settings: {e}"))?;
        Ok(())
    }
}
