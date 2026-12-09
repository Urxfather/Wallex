use crate::services::keyring::SecretString;
use crate::services::remote_uploader::UploadCollection;
use serde::Deserialize;
use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// Canonical Wallex category slugs matching SQLite & Cloudflare D1 taxonomy.
pub const WALLEX_SOURCE_CATEGORIES: &[(&str, &str)] = &[
    ("other", "Other"),
    ("abstract", "Abstract"),
    ("anime", "Anime"),
    ("architecture", "Architecture"),
    ("aerial", "Aerial"),
    ("minimal", "Minimal"),
    ("nature", "Nature"),
    ("landscape", "Landscape"),
    ("space", "Space"),
    ("cars", "Cars"),
    ("technology", "Technology"),
    ("dark", "Dark"),
    ("illustration", "Illustration"),
];

#[derive(Debug, Clone, Deserialize)]
pub struct SourceCategoryEntry {
    pub source_category: String,
    pub count: usize,
    pub mapped_cleanly: bool,
    pub wallex_slug: Option<String>,
    pub wallex_name: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct SourceDiscoveryResult {
    pub source_id: String,
    pub source_name: String,
    #[serde(default)]
    pub license_status: String,
    #[serde(default)]
    pub attribution_note: String,
    pub total_count: usize,
    #[serde(default)]
    pub categories: Vec<SourceCategoryEntry>,
    #[serde(default)]
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceImportMode {
    Incremental,
    RetryFailed,
}

impl SourceImportMode {
    pub fn as_cli_str(self) -> &'static str {
        match self {
            Self::Incremental => "incremental",
            Self::RetryFailed => "retry",
        }
    }
}

#[derive(Clone)]
pub struct SourceImportSpec {
    pub source_url: String,
    pub source_category: Option<String>,
    pub limit: Option<usize>,
    pub use_ai: bool,
    pub category_map: HashMap<String, String>,
    pub collection: UploadCollection,
    pub mode: SourceImportMode,
    pub api_url: String,
    pub admin_token: SecretString,
}

#[derive(Debug, Clone)]
pub enum SourceImportEvent {
    Stage {
        stage: String,
        discovered: usize,
        downloaded: usize,
        classified: usize,
        duplicates: usize,
        uploaded: usize,
        failed: usize,
    },
    Item {
        item_id: String,
        title: String,
        status: String,
        stage: String,
        category_slug: String,
        source_category: String,
        error: String,
        duplicate_reason: String,
    },
    Error {
        stage: String,
        item_id: String,
        message: String,
    },
    Completed {
        discovered: usize,
        uploaded: usize,
        duplicates_skipped: usize,
        failed: usize,
        cancelled: bool,
    },
    Fatal(String),
}

#[derive(Clone)]
pub struct ImportCancelHandle {
    cancel_file: PathBuf,
    cancelled: Arc<AtomicBool>,
}

impl ImportCancelHandle {
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
        let _ = std::fs::write(&self.cancel_file, b"cancel");
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }
}

pub fn locate_ingestion_runtime() -> Result<(PathBuf, PathBuf), String> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(env_dir) = std::env::var("WALLEX_INGESTION_DIR") {
        let trimmed = env_dir.trim();
        if !trimmed.is_empty() {
            candidates.push(PathBuf::from(trimmed));
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.join("tools/ingestion"));
    }
    if let Ok(exe) = std::env::current_exe() {
        for anc in exe.ancestors().take(6) {
            candidates.push(anc.join("tools/ingestion"));
        }
    }
    candidates.push(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tools/ingestion"));

    for dir in candidates {
        let script = dir.join("ingest.py");
        if script.is_file() {
            let venv_py = dir.join(".venv/bin/python");
            let py = if venv_py.is_file() {
                venv_py
            } else {
                PathBuf::from("python3")
            };
            return Ok((py, script));
        }
    }
    Err("Could not locate tools/ingestion/ingest.py runtime".to_string())
}

pub fn build_discover_args(script_path: &Path, source_url: &str) -> Vec<String> {
    vec![
        script_path.to_string_lossy().into_owned(),
        "--discover-only".into(),
        "--json-events".into(),
        "--source".into(),
        source_url.trim().to_string(),
    ]
}

pub fn build_import_args(
    script_path: &Path,
    spec: &SourceImportSpec,
    cancel_file: &Path,
) -> Result<Vec<String>, String> {
    let mut args = vec![
        script_path.to_string_lossy().into_owned(),
        "--source".into(),
        spec.source_url.trim().to_string(),
        "--mode".into(),
        spec.mode.as_cli_str().into(),
        "--allow-review-required".into(),
        "--json-events".into(),
        "--cancel-file".into(),
        cancel_file.to_string_lossy().into_owned(),
        "--collection".into(),
        spec.collection.as_slug().into(),
        if spec.use_ai { "--ai" } else { "--no-ai" }.into(),
    ];

    if let Some(lim) = spec.limit {
        if lim > 0 {
            args.push("--limit".into());
            args.push(lim.to_string());
        }
    }
    if let Some(ref src_cat) = spec.source_category {
        let trimmed = src_cat.trim();
        if !trimmed.is_empty() && !trimmed.eq_ignore_ascii_case("all") {
            args.push("--source-category".into());
            args.push(trimmed.to_string());
        }
    }
    if !spec.category_map.is_empty() {
        let serialized = serde_json::to_string(&spec.category_map)
            .map_err(|e| format!("Failed serializing category map: {e}"))?;
        args.push("--category-map".into());
        args.push(serialized);
    }

    Ok(args)
}

pub fn parse_discovery_output(stdout: &str) -> Result<SourceDiscoveryResult, String> {
    for line in stdout.lines().rev() {
        let trimmed = line.trim();
        if !trimmed.starts_with('{') {
            continue;
        }
        let val: serde_json::Value = serde_json::from_str(trimmed)
            .map_err(|e| format!("Invalid discovery JSON: {e}"))?;
        match val.get("event").and_then(|v| v.as_str()) {
            Some("discovery") => {
                return serde_json::from_value::<SourceDiscoveryResult>(val)
                    .map_err(|e| format!("Failed decoding discovery payload: {e}"));
            }
            Some("fatal_error") => {
                let msg = val
                    .get("message")
                    .and_then(|v| v.as_str())
                    .unwrap_or("Discovery failed");
                return Err(msg.to_string());
            }
            _ => {}
        }
    }
    Err("Source discovery returned no structured output".to_string())
}

pub fn parse_import_event_line(line: &str) -> Option<SourceImportEvent> {
    let trimmed = line.trim();
    if !trimmed.starts_with('{') {
        return None;
    }
    let val: serde_json::Value = serde_json::from_str(trimmed).ok()?;
    let ev = val.get("event")?.as_str()?;
    match ev {
        "stage" | "progress" => Some(SourceImportEvent::Stage {
            stage: val
                .get("stage")
                .and_then(|v| v.as_str())
                .unwrap_or("Running")
                .to_string(),
            discovered: val.get("discovered").and_then(|v| v.as_u64()).unwrap_or(0) as usize,
            downloaded: val.get("downloaded").and_then(|v| v.as_u64()).unwrap_or(0) as usize,
            classified: val.get("classified").and_then(|v| v.as_u64()).unwrap_or(0) as usize,
            duplicates: val.get("duplicates").and_then(|v| v.as_u64()).unwrap_or(0) as usize,
            uploaded: val.get("uploaded").and_then(|v| v.as_u64()).unwrap_or(0) as usize,
            failed: val.get("failed").and_then(|v| v.as_u64()).unwrap_or(0) as usize,
        }),
        "item" => Some(SourceImportEvent::Item {
            item_id: val
                .get("item_id")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string(),
            title: val
                .get("title")
                .and_then(|v| v.as_str())
                .unwrap_or("Wallpaper")
                .to_string(),
            status: val
                .get("status")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string(),
            stage: val
                .get("stage")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string(),
            category_slug: val
                .get("category_slug")
                .and_then(|v| v.as_str())
                .unwrap_or("other")
                .to_string(),
            source_category: val
                .get("source_category")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string(),
            error: val
                .get("error")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string(),
            duplicate_reason: val
                .get("duplicate_reason")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string(),
        }),
        "error" => Some(SourceImportEvent::Error {
            stage: val
                .get("stage")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string(),
            item_id: val
                .get("item_id")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string(),
            message: val
                .get("message")
                .and_then(|v| v.as_str())
                .unwrap_or("Unknown error")
                .to_string(),
        }),
        "completed" | "cancelled" => Some(SourceImportEvent::Completed {
            discovered: val.get("discovered").and_then(|v| v.as_u64()).unwrap_or(0) as usize,
            uploaded: val.get("uploaded").and_then(|v| v.as_u64()).unwrap_or(0) as usize,
            duplicates_skipped: val
                .get("duplicates_skipped")
                .and_then(|v| v.as_u64())
                .unwrap_or(0) as usize,
            failed: val.get("failed").and_then(|v| v.as_u64()).unwrap_or(0) as usize,
            cancelled: ev == "cancelled",
        }),
        "fatal_error" | "interrupted" => Some(SourceImportEvent::Fatal(
            val.get("message")
                .and_then(|v| v.as_str())
                .unwrap_or("Ingestion failed")
                .to_string(),
        )),
        _ => None,
    }
}

pub fn discover_source_categories(
    source_url: String,
) -> async_channel::Receiver<Result<SourceDiscoveryResult, String>> {
    let (tx, rx) = async_channel::bounded(1);
    std::thread::Builder::new()
        .name("wallex-source-discover".into())
        .spawn(move || {
            let res = (|| -> Result<SourceDiscoveryResult, String> {
                let (python, script) = locate_ingestion_runtime()?;
                let args = build_discover_args(&script, &source_url);
                let out = Command::new(&python)
                    .args(&args)
                    .stdin(Stdio::null())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .output()
                    .map_err(|e| format!("Failed launching discovery runtime: {e}"))?;
                let stdout = String::from_utf8_lossy(&out.stdout);
                if let Ok(parsed) = parse_discovery_output(&stdout) {
                    return Ok(parsed);
                }
                let err_out = String::from_utf8_lossy(&out.stderr).trim().to_string();
                let msg = parse_discovery_output(&stdout).err().unwrap_or_else(|| {
                    if err_out.is_empty() {
                        format!("Discovery failed with exit status {}", out.status)
                    } else {
                        err_out
                    }
                });
                Err(msg)
            })();
            let _ = tx.send_blocking(res);
        })
        .ok();
    rx
}

pub fn start_source_import(
    spec: SourceImportSpec,
) -> (ImportCancelHandle, async_channel::Receiver<SourceImportEvent>) {
    let (tx, rx) = async_channel::unbounded();
    let seq = {
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        SEQ.fetch_add(1, Ordering::Relaxed)
    };
    let cancel_file = std::env::temp_dir().join(format!(
        "wallex_import_cancel_{}_{}.flag",
        std::process::id(),
        seq
    ));
    let _ = std::fs::remove_file(&cancel_file);
    let cancel_handle = ImportCancelHandle {
        cancel_file: cancel_file.clone(),
        cancelled: Arc::new(AtomicBool::new(false)),
    };
    let handle_clone = cancel_handle.clone();

    std::thread::Builder::new()
        .name("wallex-source-import".into())
        .spawn(move || {
            let run_result = (|| -> Result<(), String> {
                let api_url = spec.api_url.trim().trim_end_matches('/').to_string();
                if !api_url.starts_with("https://") && !api_url.starts_with("http://127.0.0.1") && !api_url.starts_with("http://localhost") {
                    return Err("Cloudflare Worker API URL must use HTTPS".into());
                }
                if spec.admin_token.is_empty() {
                    return Err("Save your WALLEX_ADMIN_TOKEN in the Desktop Keyring before importing to the cloud catalog.".into());
                }

                let (python, script) = locate_ingestion_runtime()?;
                let args = build_import_args(&script, &spec, &cancel_file)?;

                let mut cmd = Command::new(&python);
                cmd.args(&args)
                    // Pass credentials exclusively in subprocess env, never CLI args or stdout logs
                    .env("WALLEX_API_URL", &api_url)
                    .env("WALLEX_ADMIN_TOKEN", spec.admin_token.expose_secret())
                    .stdin(Stdio::null())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped());

                let mut child = cmd
                    .spawn()
                    .map_err(|e| format!("Failed launching ingestion worker: {e}"))?;

                let mut saw_terminal = false;
                if let Some(stdout) = child.stdout.take() {
                    let reader = BufReader::new(stdout);
                    for line in reader.lines().map_while(Result::ok) {
                        if let Some(ev) = parse_import_event_line(&line) {
                            match &ev {
                                SourceImportEvent::Completed { .. }
                                | SourceImportEvent::Fatal(_) => saw_terminal = true,
                                _ => {}
                            }
                            let _ = tx.send_blocking(ev);
                        }
                    }
                }

                let mut stderr_text = String::new();
                if let Some(mut stderr) = child.stderr.take() {
                    let _ = std::io::Read::read_to_string(&mut stderr, &mut stderr_text);
                }

                let status = child
                    .wait()
                    .map_err(|e| format!("Failed waiting for ingestion worker: {e}"))?;

                if !saw_terminal {
                    if handle_clone.is_cancelled() {
                        let _ = tx.send_blocking(SourceImportEvent::Completed {
                            discovered: 0,
                            uploaded: 0,
                            duplicates_skipped: 0,
                            failed: 0,
                            cancelled: true,
                        });
                    } else if !status.success() {
                        let clean_err = stderr_text
                            .lines()
                            .rev()
                            .find(|l| !l.trim().is_empty())
                            .unwrap_or("Source import process exited unexpectedly")
                            .trim()
                            .to_string();
                        return Err(clean_err);
                    }
                }
                Ok(())
            })();

            let _ = std::fs::remove_file(&cancel_file);
            if let Err(err) = run_result {
                let _ = tx.send_blocking(SourceImportEvent::Fatal(err));
            }
        })
        .ok();

    (cancel_handle, rx)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_build_import_args_omits_secrets_and_formats_flags() {
        let secret_val = "super-secret-admin-tok-xyz";
        let mut map = HashMap::new();
        map.insert("nord".into(), "minimal".into());
        let spec = SourceImportSpec {
            source_url: "https://dharmx.is-a.dev/walls/".into(),
            source_category: Some("anime".into()),
            limit: None,
            use_ai: false,
            category_map: map,
            collection: UploadCollection::Community,
            mode: SourceImportMode::Incremental,
            api_url: "https://wallex-api.example.workers.dev".into(),
            admin_token: SecretString::new(secret_val),
        };
        let args = build_import_args(
            Path::new("/tmp/ingest.py"),
            &spec,
            Path::new("/tmp/cancel.flag"),
        )
        .expect("build args");

        let joined = args.join(" ");
        assert!(args.contains(&"--no-ai".to_string()));
        assert!(!args.contains(&"--ai".to_string()));
        assert!(!args.contains(&"--limit".to_string()));
        assert!(args.contains(&"--source-category".to_string()));
        assert!(args.contains(&"anime".to_string()));
        assert!(args.contains(&"--collection".to_string()));
        assert!(args.contains(&"community".to_string()));
        assert!(!joined.contains(secret_val));
        assert!(!joined.contains("wallex-api.example.workers.dev"));
    }

    #[test]
    fn test_parse_discovery_and_item_events() {
        let disc_json = r#"{"event":"discovery","source_id":"dharmx-walls","source_name":"DharmX Walls","total_count":12,"categories":[{"source_category":"anime","count":7,"mapped_cleanly":true,"wallex_slug":"anime","wallex_name":"Anime"},{"source_category":"nord","count":5,"mapped_cleanly":false,"wallex_slug":null,"wallex_name":null}]}"#;
        let parsed = parse_discovery_output(disc_json).expect("parse discovery");
        assert_eq!(parsed.source_id, "dharmx-walls");
        assert_eq!(parsed.categories.len(), 2);
        assert!(parsed.categories[0].mapped_cleanly);
        assert!(!parsed.categories[1].mapped_cleanly);

        let item_line = r#"{"event":"item","item_id":"wp-1","title":"Sakura","status":"uploaded","stage":"uploaded","category_slug":"anime","source_category":"anime","error":"","duplicate_reason":""}"#;
        match parse_import_event_line(item_line).expect("parse item") {
            SourceImportEvent::Item {
                title,
                status,
                category_slug,
                ..
            } => {
                assert_eq!(title, "Sakura");
                assert_eq!(status, "uploaded");
                assert_eq!(category_slug, "anime");
            }
            other => panic!("unexpected event: {other:?}"),
        }
    }
}
