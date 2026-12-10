use std::path::Path;
use std::process::Command;

use crate::json::{JsonValue, parse_json};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LanguageClass {
    Indonesian,
    Japanese,
    English,
    Other(String),
}

impl LanguageClass {
    pub fn display_code(&self) -> &str {
        match self {
            LanguageClass::Indonesian => "ind",
            LanguageClass::Japanese => "jpn",
            LanguageClass::English => "eng",
            LanguageClass::Other(s) => s.as_str(),
        }
    }

    pub fn standard_title(&self) -> Option<&'static str> {
        match self {
            LanguageClass::Indonesian => Some("Bahasa Indonesia"),
            LanguageClass::Japanese => Some("Japanese"),
            LanguageClass::English => Some("English"),
            LanguageClass::Other(_) => None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct VideoStream {
    pub index: usize,
    pub codec_name: String,
    pub width: u32,
    pub height: u32,
    pub r_frame_rate: String,
    pub pix_fmt: String,
    pub field_order: String,
    pub color_space: String,
    pub color_primaries: String,
    pub color_trc: String,
    pub color_range: String,
}

#[derive(Debug, Clone)]
pub struct AudioStream {
    pub index: usize,
    pub codec_name: String,
    pub channels: u32,
    pub sample_rate: u32,
    pub bit_rate: Option<u64>,
    pub language: Option<String>,
    pub title: Option<String>,
    pub lang_class: LanguageClass,
    pub is_default: bool,
}

#[derive(Debug, Clone)]
pub struct SubtitleStream {
    pub index: usize,
    pub codec_name: String,
    pub language: Option<String>,
    pub title: Option<String>,
    pub lang_class: LanguageClass,
    pub is_default: bool,
    pub is_forced: bool,
    pub is_text_based: bool,
    pub is_image_based: bool,
}

#[derive(Debug, Clone)]
pub struct MediaInfo {
    pub duration_secs: f64,
    pub size_bytes: u64,
    pub format_name: String,
    pub video_streams: Vec<VideoStream>,
    pub audio_streams: Vec<AudioStream>,
    pub subtitle_streams: Vec<SubtitleStream>,
    pub attachment_count: usize,
    pub chapter_count: usize,
}

pub fn classify_language(lang_tag: Option<&str>, title: Option<&str>) -> LanguageClass {
    let tag = lang_tag.unwrap_or("").trim().to_ascii_lowercase();
    match tag.as_str() {
        "ind" | "id" => return LanguageClass::Indonesian,
        "jpn" | "ja" | "jp" => return LanguageClass::Japanese,
        "eng" | "en" => return LanguageClass::English,
        "" | "und" | "unk" => {}
        other => return LanguageClass::Other(other.to_string()),
    }

    if let Some(t) = title {
        let lower = t.to_ascii_lowercase();
        if lower.contains("bahasa indonesia") || lower.contains("sub indo") {
            return LanguageClass::Indonesian;
        }
        if t.contains("日本語") {
            return LanguageClass::Japanese;
        }
        for token in lower.split(|c: char| !c.is_ascii_alphanumeric()) {
            match token {
                "indonesia" | "indonesian" | "indo" | "ind" => return LanguageClass::Indonesian,
                "japanese" | "japan" | "jpn" | "nihongo" => return LanguageClass::Japanese,
                "english" | "eng" | "inggris" => return LanguageClass::English,
                _ => {}
            }
        }
    }

    if tag.is_empty() {
        LanguageClass::Other("und".to_string())
    } else {
        LanguageClass::Other(tag)
    }
}

fn tag_str(tags: Option<&JsonValue>, key_lower: &str) -> Option<String> {
    let map = tags?.as_object()?;
    for (k, v) in map {
        if k.eq_ignore_ascii_case(key_lower) {
            if let Some(s) = v.as_str() {
                let trimmed = s.trim();
                if !trimmed.is_empty() {
                    return Some(trimmed.to_string());
                }
            }
        }
    }
    None
}

fn disposition_flag(stream: &JsonValue, name: &str) -> bool {
    stream
        .get("disposition")
        .and_then(|d| d.get(name))
        .and_then(|v| v.as_i64())
        .unwrap_or(0)
        == 1
}

pub fn is_text_subtitle_codec(codec: &str) -> bool {
    matches!(
        codec.to_ascii_lowercase().as_str(),
        "ass" | "ssa" | "subrip" | "srt" | "webvtt" | "mov_text" | "text"
    )
}

pub fn is_image_subtitle_codec(codec: &str) -> bool {
    matches!(
        codec.to_ascii_lowercase().as_str(),
        "hdmv_pgs_subtitle" | "dvd_subtitle" | "dvb_subtitle" | "xsub"
    )
}

pub fn new_hidden_cmd(bin: &Path) -> Command {
    let mut cmd = Command::new(bin);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

pub fn probe_media(ffprobe: &Path, input: &Path) -> Result<MediaInfo, String> {
    let output = new_hidden_cmd(ffprobe)
        .args([
            "-v",
            "quiet",
            "-print_format",
            "json",
            "-show_format",
            "-show_streams",
            "-show_chapters",
        ])
        .arg(input)
        .output()
        .map_err(|e| format!("Gagal menjalankan ffprobe ({}): {}", ffprobe.display(), e))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "ffprobe gagal untuk '{}' (exit {:?}): {}",
            input.display(),
            output.status.code(),
            stderr.trim()
        ));
    }

    let stdout = String::from_utf8(output.stdout)
        .map_err(|e| format!("Output ffprobe bukan UTF-8 valid: {}", e))?;
    parse_probe_json(&stdout)
}

pub fn parse_probe_json(raw: &str) -> Result<MediaInfo, String> {
    let root = parse_json(raw).map_err(|e| format!("Gagal memparse JSON ffprobe: {}", e))?;

    let format_obj = root.get("format");
    let duration_secs = format_obj
        .and_then(|f| f.get("duration"))
        .and_then(|d| d.as_f64())
        .unwrap_or(0.0);
    let size_bytes = format_obj
        .and_then(|f| f.get("size"))
        .and_then(|s| s.as_f64())
        .map(|n| n.max(0.0) as u64)
        .unwrap_or(0);
    let format_name = format_obj
        .and_then(|f| f.get("format_name"))
        .and_then(|s| s.as_str())
        .unwrap_or("")
        .to_string();

    let streams = root
        .get("streams")
        .and_then(|s| s.as_array())
        .ok_or_else(|| "JSON ffprobe tidak memiliki array 'streams'".to_string())?;

    let mut video_streams = Vec::new();
    let mut audio_streams = Vec::new();
    let mut subtitle_streams = Vec::new();
    let mut attachment_count = 0usize;

    for s in streams {
        let codec_type = s
            .get("codec_type")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let index = s.get("index").and_then(|v| v.as_i64()).unwrap_or(0).max(0) as usize;
        let codec_name = s
            .get("codec_name")
            .and_then(|v| v.as_str())
            .unwrap_or("unknown")
            .to_string();
        let tags = s.get("tags");

        match codec_type {
            "video" => {
                // Skip attached cover art / mjpeg thumbnails when picking primary video
                let attached_pic = disposition_flag(s, "attached_pic");
                if attached_pic {
                    continue;
                }
                video_streams.push(VideoStream {
                    index,
                    codec_name,
                    width: s.get("width").and_then(|v| v.as_i64()).unwrap_or(0).max(0) as u32,
                    height: s.get("height").and_then(|v| v.as_i64()).unwrap_or(0).max(0) as u32,
                    r_frame_rate: s
                        .get("r_frame_rate")
                        .and_then(|v| v.as_str())
                        .unwrap_or("24000/1001")
                        .to_string(),
                    pix_fmt: s
                        .get("pix_fmt")
                        .and_then(|v| v.as_str())
                        .unwrap_or("yuv420p")
                        .to_string(),
                    field_order: s
                        .get("field_order")
                        .and_then(|v| v.as_str())
                        .unwrap_or("unknown")
                        .to_string(),
                    color_space: s
                        .get("color_space")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string(),
                    color_primaries: s
                        .get("color_primaries")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string(),
                    color_trc: s
                        .get("color_transfer")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string(),
                    color_range: s
                        .get("color_range")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string(),
                });
            }
            "audio" => {
                let language = tag_str(tags, "language");
                let title = tag_str(tags, "title");
                let lang_class = classify_language(language.as_deref(), title.as_deref());
                let sample_rate = s
                    .get("sample_rate")
                    .and_then(|v| v.as_i64())
                    .unwrap_or(48000)
                    .max(0) as u32;
                let bit_rate = s
                    .get("bit_rate")
                    .and_then(|v| v.as_f64())
                    .map(|n| n.max(0.0) as u64);
                audio_streams.push(AudioStream {
                    index,
                    codec_name,
                    channels: s.get("channels").and_then(|v| v.as_i64()).unwrap_or(2).max(1) as u32,
                    sample_rate,
                    bit_rate,
                    language,
                    title,
                    lang_class,
                    is_default: disposition_flag(s, "default"),
                });
            }
            "subtitle" => {
                let language = tag_str(tags, "language");
                let title = tag_str(tags, "title");
                let lang_class = classify_language(language.as_deref(), title.as_deref());
                let is_text_based = is_text_subtitle_codec(&codec_name);
                let is_image_based = is_image_subtitle_codec(&codec_name);
                subtitle_streams.push(SubtitleStream {
                    index,
                    codec_name,
                    language,
                    title,
                    lang_class,
                    is_default: disposition_flag(s, "default"),
                    is_forced: disposition_flag(s, "forced"),
                    is_text_based,
                    is_image_based,
                });
            }
            "attachment" => {
                attachment_count += 1;
            }
            _ => {}
        }
    }

    let chapter_count = root
        .get("chapters")
        .and_then(|c| c.as_array())
        .map(|a| a.len())
        .unwrap_or(0);

    Ok(MediaInfo {
        duration_secs,
        size_bytes,
        format_name,
        video_streams,
        audio_streams,
        subtitle_streams,
        attachment_count,
        chapter_count,
    })
}

pub fn parse_fps_ratio(ratio: &str) -> Option<f64> {
    if let Some((num_s, den_s)) = ratio.split_once('/') {
        let num = num_s.trim().parse::<f64>().ok()?;
        let den = den_s.trim().parse::<f64>().ok()?;
        if den > 0.0 && num > 0.0 {
            return Some(num / den);
        }
        None
    } else {
        ratio.trim().parse::<f64>().ok().filter(|&v| v > 0.0)
    }
}

/// Fast interlace detection: only runs a tiny 60-frame idet check when ffprobe reports
/// an interlaced or unknown field_order. Progressive sources return false immediately.
pub fn detect_interlaced(ffmpeg: &Path, input: &Path, video: &VideoStream, duration_secs: f64) -> bool {
    let fo = video.field_order.to_ascii_lowercase();
    if fo == "progressive" {
        return false;
    }
    if matches!(fo.as_str(), "tt" | "bb" | "tb" | "bt") {
        return true;
    }

    // field_order is "unknown": run a tiny 60-frame idet check around 15% into the file
    let seek_secs = if duration_secs > 60.0 {
        (duration_secs * 0.15).min(120.0)
    } else {
        0.0
    };
    let seek_arg = format!("{:.2}", seek_secs);
    let out = new_hidden_cmd(ffmpeg)
        .args([
            "-v",
            "info",
            "-ss",
            &seek_arg,
            "-i",
        ])
        .arg(input)
        .args([
            "-map",
            &format!("0:{}", video.index),
            "-vf",
            "idet",
            "-frames:v",
            "60",
            "-an",
            "-sn",
            "-dn",
            "-f",
            "null",
            "-",
        ])
        .output();

    let Ok(out) = out else {
        return false;
    };
    let stderr = String::from_utf8_lossy(&out.stderr);
    // Look for idet Multi frame detection summary: TFF: x BFF: y Progressive: z Undetermined: w
    for line in stderr.lines().rev() {
        if line.contains("Multi frame detection:") {
            let tff = extract_idet_count(line, "TFF:");
            let bff = extract_idet_count(line, "BFF:");
            let prog = extract_idet_count(line, "Progressive:");
            let interlaced = tff + bff;
            return interlaced > 10 && interlaced > prog;
        }
    }
    false
}

fn extract_idet_count(line: &str, key: &str) -> u32 {
    if let Some(idx) = line.find(key) {
        let rest = line[idx + key.len()..].trim_start();
        let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
        return digits.parse::<u32>().unwrap_or(0);
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn language_classification_avoids_false_positives() {
        assert_eq!(classify_language(Some("ind"), None), LanguageClass::Indonesian);
        assert_eq!(classify_language(Some("id"), None), LanguageClass::Indonesian);
        assert_eq!(classify_language(Some("jpn"), None), LanguageClass::Japanese);
        assert_eq!(classify_language(Some("eng"), None), LanguageClass::English);
        assert_eq!(
            classify_language(Some("hin"), Some("Hindi")),
            LanguageClass::Other("hin".to_string())
        );
        assert_eq!(
            classify_language(Some("und"), Some("Hindi")),
            LanguageClass::Other("und".to_string())
        );
        assert_eq!(
            classify_language(Some("und"), Some("Bahasa Indonesia (Full)")),
            LanguageClass::Indonesian
        );
        assert_eq!(
            classify_language(None, Some("日本語 (AAC 2.0)")),
            LanguageClass::Japanese
        );
        assert_eq!(
            classify_language(Some("kor"), Some("Korean")),
            LanguageClass::Other("kor".to_string())
        );
    }

    #[test]
    fn parses_fps_ratio_values() {
        let fps = parse_fps_ratio("24000/1001").unwrap();
        assert!((fps - 23.976).abs() < 0.01);
        assert_eq!(parse_fps_ratio("0/0"), None);
    }
}
