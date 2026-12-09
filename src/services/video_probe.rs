use serde::Deserialize;
use std::path::Path;
use std::process::Command;

#[derive(Debug, Clone)]
pub struct VideoMetadata {
    pub width: u32,
    pub height: u32,
    pub duration_secs: f64,
    pub file_size_bytes: u64,
    pub video_format: String,
    pub has_audio: bool,
}

#[derive(Deserialize)]
struct FfprobeOutput {
    #[serde(default)]
    streams: Vec<FfprobeStream>,
    #[serde(default)]
    format: Option<FfprobeFormat>,
}

#[derive(Deserialize)]
struct FfprobeStream {
    #[serde(default)]
    codec_type: String,
    #[serde(default)]
    width: Option<u32>,
    #[serde(default)]
    height: Option<u32>,
    #[serde(default)]
    duration: Option<String>,
}

#[derive(Deserialize)]
struct FfprobeFormat {
    #[serde(default)]
    format_name: String,
    #[serde(default)]
    duration: Option<String>,
    #[serde(default)]
    size: Option<String>,
}

pub fn validate_video_extension(path: &Path) -> Result<&'static str, String> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "mp4" | "m4v" => Ok("MP4"),
        "webm" => Ok("WEBM"),
        _ => Err("Unsupported video format. Please choose an MP4 or WebM video.".to_string()),
    }
}

pub fn probe_video_file(path: &Path) -> Result<VideoMetadata, String> {
    if !path.is_file() {
        return Err(format!("Video file not found: {}", path.display()));
    }
    let fmt_from_ext = validate_video_extension(path)?;
    let meta = std::fs::metadata(path).map_err(|e| format!("Cannot read video metadata: {e}"))?;
    let file_size_bytes = meta.len();
    if file_size_bytes == 0 {
        return Err("Video file is empty (0 bytes).".to_string());
    }
    if file_size_bytes > 250 * 1024 * 1024 {
        return Err("Video file exceeds 250 MB maximum limit.".to_string());
    }

    let out = Command::new("ffprobe")
        .args([
            "-v",
            "quiet",
            "-print_format",
            "json",
            "-show_format",
            "-show_streams",
        ])
        .arg(path)
        .output()
        .map_err(|e| format!("ffprobe is required to inspect video files: {e}"))?;

    if !out.status.success() {
        return Err("Invalid or unreadable video stream (ffprobe failed).".to_string());
    }

    let parsed: FfprobeOutput = serde_json::from_slice(&out.stdout)
        .map_err(|e| format!("Failed parsing ffprobe output: {e}"))?;

    let video_stream = parsed
        .streams
        .iter()
        .find(|s| s.codec_type == "video")
        .ok_or_else(|| "File does not contain a valid video stream.".to_string())?;

    let has_audio = parsed.streams.iter().any(|s| s.codec_type == "audio");
    let width = video_stream.width.unwrap_or(0);
    let height = video_stream.height.unwrap_or(0);
    if width == 0 || height == 0 {
        return Err("Could not determine video resolution.".to_string());
    }

    let duration_secs = parsed
        .format
        .as_ref()
        .and_then(|f| f.duration.as_deref())
        .or(video_stream.duration.as_deref())
        .and_then(|s| s.parse::<f64>().ok())
        .unwrap_or(0.0);

    let video_format = parsed
        .format
        .as_ref()
        .map(|f| {
            let fn_low = f.format_name.to_ascii_lowercase();
            if fn_low.contains("webm") {
                "WEBM".to_string()
            } else if fn_low.contains("mp4") || fn_low.contains("mov") {
                "MP4".to_string()
            } else {
                fmt_from_ext.to_string()
            }
        })
        .unwrap_or_else(|| fmt_from_ext.to_string());

    let final_size = parsed
        .format
        .as_ref()
        .and_then(|f| f.size.as_deref())
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(file_size_bytes);

    Ok(VideoMetadata {
        width,
        height,
        duration_secs,
        file_size_bytes: final_size,
        video_format,
        has_audio,
    })
}

pub fn generate_video_thumbnail(video_path: &Path, thumb_out_path: &Path) -> Result<(), String> {
    if let Some(parent) = thumb_out_path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("Failed creating thumbnail directory: {e}"))?;
    }
    let tmp = thumb_out_path.with_extension("tmp.jpg");
    for seek in ["1.0", "0.0"] {
        let out = Command::new("ffmpeg")
            .args(["-y", "-ss", seek, "-i"])
            .arg(video_path)
            .args(["-vframes", "1", "-vf", "scale=640:-2", "-q:v", "3"])
            .arg(&tmp)
            .output()
            .map_err(|e| format!("ffmpeg is required to generate video thumbnails: {e}"))?;
        if out.status.success() && tmp.is_file() && std::fs::metadata(&tmp).map(|m| m.len() > 0).unwrap_or(false) {
            std::fs::rename(&tmp, thumb_out_path)
                .map_err(|e| format!("Failed saving generated thumbnail: {e}"))?;
            return Ok(());
        }
    }
    let _ = std::fs::remove_file(&tmp);
    Err("Failed generating thumbnail from video.".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn test_validate_video_extension() {
        assert_eq!(validate_video_extension(Path::new("clip.mp4")).unwrap(), "MP4");
        assert_eq!(validate_video_extension(Path::new("clip.webm")).unwrap(), "WEBM");
        assert!(validate_video_extension(Path::new("clip.png")).is_err());
    }

    #[test]
    fn test_probe_initial_test_mp4_if_present() {
        let p = PathBuf::from("/home/uxf01/Downloads/10115-wallsflow-com.mp4");
        if !p.is_file() {
            return;
        }
        let meta = probe_video_file(&p).expect("probe 10115-wallsflow-com.mp4");
        assert_eq!((meta.width, meta.height), (1920, 1080));
        assert_eq!(meta.video_format, "MP4");
        assert!(!meta.has_audio);
        assert!(meta.duration_secs > 9.0 && meta.duration_secs < 11.0);

        let tmp_thumb = std::env::temp_dir().join(format!("wallex_vthumb_{}.jpg", std::process::id()));
        generate_video_thumbnail(&p, &tmp_thumb).expect("generate thumb");
        assert!(tmp_thumb.is_file());
        assert!(std::fs::metadata(&tmp_thumb).unwrap().len() > 1000);
        let _ = std::fs::remove_file(&tmp_thumb);
    }
}
