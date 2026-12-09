use std::collections::VecDeque;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

pub fn trace_enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| {
        std::env::var_os("WALLEX_TRACE")
            .map(|v| v == "1")
            .unwrap_or(false)
    })
}

pub fn trace_log(area: &str, message: impl AsRef<str>) {
    if trace_enabled() {
        eprintln!("[WALLEX_TRACE][{area}] {}", message.as_ref());
    }
}

#[derive(Debug, Clone)]
pub struct RuntimeMetrics {
    pub rss_mb: f64,
    pub texture_cache_entries: usize,
    pub disk_thumb_count: usize,
    pub disk_thumb_bytes: u64,
    pub palette_cache_entries: usize,
    pub db_size_bytes: u64,
    pub active_loader_jobs: usize,
    pub desktop_session: String,
    pub display_backend: String,
    pub recent_logs: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct DiagnosticsLog {
    entries: Arc<Mutex<VecDeque<String>>>,
}

impl DiagnosticsLog {
    pub fn new() -> Self {
        Self {
            entries: Arc::new(Mutex::new(VecDeque::with_capacity(128))),
        }
    }

    pub fn record(&self, component: &str, message: impl AsRef<str>) {
        let secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let line = format!("[{secs}] [{component}] {}", message.as_ref());
        if let Ok(mut guard) = self.entries.lock() {
            if guard.len() >= 120 {
                guard.pop_front();
            }
            guard.push_back(line);
        }
    }

    pub fn snapshot(&self) -> Vec<String> {
        self.entries
            .lock()
            .map(|g| g.iter().cloned().collect())
            .unwrap_or_default()
    }
}

impl Default for DiagnosticsLog {
    fn default() -> Self {
        Self::new()
    }
}

pub fn read_process_rss_mb() -> f64 {
    if let Ok(statm) = std::fs::read_to_string("/proc/self/statm") {
        if let Some(rss_pages) = statm.split_whitespace().nth(1) {
            if let Ok(pages) = rss_pages.parse::<u64>() {
                // Standard Linux 4 KiB page size fallback
                return (pages as f64 * 4096.0) / (1024.0 * 1024.0);
            }
        }
    }
    0.0
}

pub fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.0} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}
