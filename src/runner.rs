use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::planner::{AudioAction, BurnInKind, EncodePlan, OutputFormat, SubtitlePlan, VideoCodec};
use crate::probe::{MediaInfo, new_hidden_cmd, parse_fps_ratio};

#[derive(Debug, Clone)]
pub struct ToolPaths {
    pub ffmpeg: PathBuf,
    pub ffprobe: PathBuf,
}

pub fn locate_tools(explicit_dir: Option<&Path>) -> Result<ToolPaths, String> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(dir) = explicit_dir {
        candidates.push(dir.to_path_buf());
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(parent) = exe.parent() {
            candidates.push(parent.to_path_buf());
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd);
    }

    let ffmpeg_name = if cfg!(windows) {
        "ffmpeg.exe"
    } else {
        "ffmpeg"
    };
    let ffprobe_name = if cfg!(windows) {
        "ffprobe.exe"
    } else {
        "ffprobe"
    };

    let mut ffmpeg_found = None;
    let mut ffprobe_found = None;

    for dir in &candidates {
        let f1 = dir.join(ffmpeg_name);
        if ffmpeg_found.is_none() && f1.is_file() {
            ffmpeg_found = Some(f1);
        }
        let f2 = dir.join(ffprobe_name);
        if ffprobe_found.is_none() && f2.is_file() {
            ffprobe_found = Some(f2);
        }
    }

    if ffmpeg_found.is_none() {
        ffmpeg_found = find_in_path(ffmpeg_name);
    }
    if ffprobe_found.is_none() {
        ffprobe_found = find_in_path(ffprobe_name);
    }

    let ffmpeg = ffmpeg_found.ok_or_else(|| {
        if cfg!(windows) {
            "ffmpeg.exe tidak ditemukan di folder exe, working directory, maupun PATH.".to_string()
        } else {
            "ffmpeg tidak ditemukan di folder binary, working directory, maupun PATH (di Linux install lewat: sudo apt install ffmpeg / sudo dnf install ffmpeg / sudo pacman -S ffmpeg).".to_string()
        }
    })?;
    let ffprobe = ffprobe_found.ok_or_else(|| {
        if cfg!(windows) {
            "ffprobe.exe tidak ditemukan di folder exe, working directory, maupun PATH.".to_string()
        } else {
            "ffprobe tidak ditemukan di folder binary, working directory, maupun PATH (di Linux ikut terpasang dalam paket ffmpeg).".to_string()
        }
    })?;

    Ok(ToolPaths { ffmpeg, ffprobe })
}

fn find_in_path(binary_name: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let cand = dir.join(binary_name);
        if cand.is_file() {
            return Some(cand);
        }
    }
    None
}

struct TempDirGuard {
    path: PathBuf,
}

impl TempDirGuard {
    fn create() -> Result<Self, String> {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!("jinwoo_enc_{}_{}", std::process::id(), nanos));
        fs::create_dir_all(&dir)
            .map_err(|e| format!("Gagal membuat folder sementara '{}': {}", dir.display(), e))?;
        Ok(Self { path: dir })
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

pub fn escape_ffmpeg_filter_path(path: &Path) -> String {
    let normalized = path.to_string_lossy().replace('\\', "/");
    let mut out = String::with_capacity(normalized.len() + 8);
    for ch in normalized.chars() {
        match ch {
            ':' => out.push_str("\\:"),
            '\'' => out.push_str("\\'"),
            '[' => out.push_str("\\["),
            ']' => out.push_str("\\]"),
            ',' => out.push_str("\\,"),
            ';' => out.push_str("\\;"),
            _ => out.push(ch),
        }
    }
    out
}

fn has_font_files(dir: &Path) -> bool {
    let Ok(entries) = fs::read_dir(dir) else {
        return false;
    };
    for entry in entries.flatten() {
        if let Some(ext) = entry.path().extension().and_then(|e| e.to_str()) {
            let ext_l = ext.to_ascii_lowercase();
            if matches!(ext_l.as_str(), "ttf" | "otf" | "ttc" | "woff" | "woff2") {
                return true;
            }
        }
    }
    false
}

fn prepare_libass_burnin(
    tools: &ToolPaths,
    input: &Path,
    media: &MediaInfo,
    sub_stream_index: usize,
    needs_srt_styling: bool,
    temp_root: &Path,
) -> Result<(PathBuf, Option<PathBuf>), String> {
    let fonts_dir = temp_root.join("fonts");
    fs::create_dir_all(&fonts_dir)
        .map_err(|e| format!("Gagal membuat folder font sementara: {}", e))?;

    if media.attachment_count > 0 {
        // -dump_attachment:t "" writes all attachments into current_dir and returns exit 1
        // when no output file is specified; that is expected behavior in FFmpeg.
        let _ = new_hidden_cmd(&tools.ffmpeg)
            .current_dir(&fonts_dir)
            .args(["-y", "-v", "error", "-dump_attachment:t", "", "-i"])
            .arg(input)
            .output();
    }

    let sub_path = temp_root.join("sub.ass");
    let sub_codec = if needs_srt_styling { "ass" } else { "copy" };
    let extract = new_hidden_cmd(&tools.ffmpeg)
        .args(["-y", "-v", "error", "-i"])
        .arg(input)
        .args([
            "-map",
            &format!("0:{}", sub_stream_index),
            "-c:s",
            sub_codec,
        ])
        .arg(&sub_path)
        .output()
        .map_err(|e| format!("Gagal mengekstrak subtitle: {}", e))?;

    if !extract.status.success() || !sub_path.is_file() {
        let err = String::from_utf8_lossy(&extract.stderr);
        return Err(format!(
            "Gagal mengekstrak track subtitle #{} ke ASS: {}",
            sub_stream_index,
            err.trim()
        ));
    }

    if needs_srt_styling {
        enhance_converted_srt_ass(&sub_path);
    }

    let font_dir_opt = if has_font_files(&fonts_dir) {
        Some(fonts_dir)
    } else {
        None
    };

    Ok((sub_path, font_dir_opt))
}

fn enhance_converted_srt_ass(ass_path: &Path) {
    let Ok(raw) = fs::read_to_string(ass_path) else {
        return;
    };
    let mut out = String::with_capacity(raw.len() + 256);
    let mut in_styles = false;
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            in_styles = trimmed.eq_ignore_ascii_case("[V4+ Styles]");
            out.push_str(line);
            out.push('\n');
            continue;
        }
        if in_styles && trimmed.starts_with("Style: Default,") {
            // Clean crisp outline & soft shadow for converted SRT/WebVTT
            out.push_str(
                "Style: Default,Arial,18,&H00FFFFFF,&H000000FF,&H00000000,&H80000000,1,0,0,0,100,100,0,0,1,1.6,0.9,2,18,18,16,1\n",
            );
            continue;
        }
        out.push_str(line);
        out.push('\n');
    }
    let _ = fs::write(ass_path, out);
}

pub fn build_ffmpeg_args(
    input: &Path,
    output: &Path,
    plan: &EncodePlan,
    sub_ass_path: Option<&Path>,
    fonts_dir: Option<&Path>,
) -> Vec<String> {
    let mut args: Vec<String> = vec![
        "-hide_banner".into(),
        "-y".into(),
        "-v".into(),
        "warning".into(),
        "-nostats".into(),
        "-progress".into(),
        "pipe:1".into(),
        "-i".into(),
        input.to_string_lossy().into_owned(),
    ];

    let mut base_vf: Vec<String> = Vec::new();
    if plan.video.needs_deinterlace {
        base_vf.push("bwdif=mode=send_frame:parity=auto:deint=interlaced".into());
    }
    if plan.video.needs_downscale_1080p {
        base_vf.push(
            "scale='min(1920,iw)':'min(1080,ih)':force_original_aspect_ratio=decrease:flags=lanczos,scale=trunc(iw/2)*2:trunc(ih/2)*2".into(),
        );
    }

    let mut used_filter_complex = false;
    match &plan.subtitle {
        SubtitlePlan::BurnIn {
            source_stream_index,
            kind: BurnInKind::ImageOverlay,
            ..
        } => {
            used_filter_complex = true;
            let v_idx = plan.video.source_stream_index;
            let mut chain = String::new();
            if plan.video.needs_deinterlace {
                chain.push_str(&format!(
                    "[0:{}]bwdif=mode=send_frame:parity=auto:deint=interlaced[vpre];[vpre][0:{}]overlay=eof_action=pass",
                    v_idx, source_stream_index
                ));
            } else {
                chain.push_str(&format!(
                    "[0:{}][0:{}]overlay=eof_action=pass",
                    v_idx, source_stream_index
                ));
            }
            if plan.video.needs_downscale_1080p {
                chain.push_str(
                    "[vov];[vov]scale='min(1920,iw)':'min(1080,ih)':force_original_aspect_ratio=decrease:flags=lanczos,scale=trunc(iw/2)*2:trunc(ih/2)*2[vout]",
                );
            } else {
                chain.push_str("[vout]");
            }
            args.push("-filter_complex".into());
            args.push(chain);
            args.push("-map".into());
            args.push("[vout]".into());
        }
        SubtitlePlan::BurnIn {
            kind: BurnInKind::LibAss { .. },
            ..
        } => {
            if let Some(ass) = sub_ass_path {
                let mut ass_filter = format!("ass=filename='{}'", escape_ffmpeg_filter_path(ass));
                if let Some(fdir) = fonts_dir {
                    ass_filter
                        .push_str(&format!(":fontsdir='{}'", escape_ffmpeg_filter_path(fdir)));
                }
                base_vf.push(ass_filter);
            }
            args.push("-map".into());
            args.push(format!("0:{}", plan.video.source_stream_index));
        }
        _ => {
            args.push("-map".into());
            args.push(format!("0:{}", plan.video.source_stream_index));
        }
    }

    if !used_filter_complex && !base_vf.is_empty() {
        args.push("-vf".into());
        args.push(base_vf.join(","));
    }

    if plan.video.remux_copy {
        args.push("-c:v".into());
        args.push("copy".into());
    } else {
        match plan.video.video_codec {
            VideoCodec::H264 => {
                args.extend([
                    "-c:v".into(),
                    "libx264".into(),
                    "-preset".into(),
                    plan.video.preset.clone(),
                    "-tune".into(),
                    plan.video.tune.into(),
                    "-profile:v".into(),
                    "high".into(),
                    "-crf".into(),
                    plan.video.crf.to_string(),
                    "-pix_fmt".into(),
                    "yuv420p".into(),
                    "-x264-params".into(),
                    plan.video.codec_params.clone(),
                ]);
            }
            VideoCodec::H265_10Bit => {
                args.extend([
                    "-c:v".into(),
                    "libx265".into(),
                    "-preset".into(),
                    plan.video.preset.clone(),
                ]);
                if plan.video.tune == "animation" {
                    args.push("-tune".into());
                    args.push("animation".into());
                }
                args.extend([
                    "-profile:v".into(),
                    "main10".into(),
                    "-crf".into(),
                    plan.video.crf.to_string(),
                    "-pix_fmt".into(),
                    "yuv420p10le".into(),
                    "-x265-params".into(),
                    plan.video.codec_params.clone(),
                ]);
                if plan.format == OutputFormat::Mp4 {
                    args.push("-tag:v".into());
                    args.push("hvc1".into());
                }
            }
        }
        if let Some(fps) = &plan.video.target_fps {
            args.push("-r".into());
            args.push(fps.clone());
        }
        args.push("-fps_mode".into());
        args.push("cfr".into());
        if plan.video.tag_bt709_limited {
            args.extend([
                "-colorspace".into(),
                "bt709".into(),
                "-color_primaries".into(),
                "bt709".into(),
                "-color_trc".into(),
                "bt709".into(),
                "-color_range".into(),
                "tv".into(),
            ]);
        }
    }

    if let Some(title) = &plan.video.video_title {
        args.push("-metadata:s:v:0".into());
        args.push(format!("title={}", title));
    }

    for (out_idx, a) in plan.audio_tracks.iter().enumerate() {
        args.push("-map".into());
        args.push(format!("0:{}", a.source_stream_index));

        match &a.action {
            AudioAction::Copy => {
                args.push(format!("-c:a:{}", out_idx));
                args.push("copy".into());
            }
            AudioAction::TranscodeAac {
                bitrate_kbps,
                channels,
                sample_rate,
            } => {
                args.push(format!("-c:a:{}", out_idx));
                args.push("aac".into());
                args.push(format!("-b:a:{}", out_idx));
                args.push(format!("{}k", bitrate_kbps));
                args.push(format!("-ac:a:{}", out_idx));
                args.push(channels.to_string());
                args.push(format!("-ar:a:{}", out_idx));
                args.push(sample_rate.to_string());
            }
        }

        args.push(format!("-metadata:s:a:{}", out_idx));
        args.push(format!("language={}", a.lang_code));
        args.push(format!("-metadata:s:a:{}", out_idx));
        args.push(format!("title={}", a.title));
        if plan.format == OutputFormat::Mp4 {
            args.push(format!("-metadata:s:a:{}", out_idx));
            args.push(format!("handler_name={}", a.title));
        }
        args.push(format!("-disposition:a:{}", out_idx));
        args.push(if a.is_default { "default" } else { "0" }.into());
    }

    if let SubtitlePlan::CopyAll { tracks, .. } = &plan.subtitle {
        args.push("-map".into());
        args.push("0:s".into());
        args.push("-c:s".into());
        args.push("copy".into());
        for (pos, t) in tracks.iter().enumerate() {
            let disp = match (t.is_default, t.is_forced) {
                (true, true) => "default+forced",
                (true, false) => "default",
                (false, true) => "forced",
                (false, false) => "0",
            };
            args.push(format!("-disposition:s:{}", pos));
            args.push(disp.into());
            if t.set_lang_ind {
                args.push(format!("-metadata:s:s:{}", pos));
                args.push("language=ind".into());
            }
        }
    }

    if plan.copy_attachments {
        args.push("-map".into());
        args.push("0:t?".into());
        args.push("-c:t".into());
        args.push("copy".into());
    }

    args.push("-map_metadata".into());
    args.push("0".into());

    if plan.copy_chapters {
        args.push("-map_chapters".into());
        args.push("0".into());
    }

    if plan.format == OutputFormat::Mp4 {
        args.push("-movflags".into());
        args.push("+faststart".into());
    }

    args.push(output.to_string_lossy().into_owned());
    args
}

pub fn make_part_output_path(final_output: &Path) -> PathBuf {
    let parent = final_output.parent().unwrap_or_else(|| Path::new("."));
    let stem = final_output
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("output");
    let ext = final_output
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("mkv");
    parent.join(format!("{}.part.{}", stem, ext))
}

#[derive(Debug, Clone)]
pub struct ProgressSnapshot {
    pub pct: f32,
    pub shown_time_secs: f64,
    pub duration_secs: f64,
    pub elapsed_secs: f64,
    pub eta_secs: f64,
    pub fps: String,
    pub speed: String,
    pub out_bytes: u64,
    pub stage: String,
    pub is_paused: bool,
}

#[derive(Debug, Default)]
pub struct PauseTracker {
    pub is_paused: bool,
    paused_at: Option<Instant>,
    total_paused: Duration,
}

impl PauseTracker {
    pub fn reset(&mut self) {
        self.is_paused = false;
        self.paused_at = None;
        self.total_paused = Duration::ZERO;
    }

    pub fn mark_paused(&mut self) {
        if !self.is_paused {
            self.is_paused = true;
            self.paused_at = Some(Instant::now());
        }
    }

    pub fn mark_resumed(&mut self) {
        if self.is_paused {
            if let Some(t) = self.paused_at.take() {
                self.total_paused += t.elapsed();
            }
            self.is_paused = false;
        }
    }

    pub fn effective_paused(&self) -> Duration {
        let extra = self
            .paused_at
            .map(|t| t.elapsed())
            .unwrap_or(Duration::ZERO);
        self.total_paused + extra
    }
}

#[derive(Debug, Clone)]
pub enum EncodeOutcome {
    Finished {
        elapsed_secs: f64,
        out_bytes: u64,
        notes: String,
    },
    Cancelled,
}

pub fn execute_encode(
    tools: &ToolPaths,
    input: &Path,
    final_output: &Path,
    media: &MediaInfo,
    plan: &EncodePlan,
    dry_run: bool,
) -> Result<(), String> {
    if dry_run {
        let mut sub_ass_path: Option<PathBuf> = None;
        let mut fonts_dir: Option<PathBuf> = None;
        if let SubtitlePlan::BurnIn {
            kind: BurnInKind::LibAss { .. },
            ..
        } = &plan.subtitle
        {
            sub_ass_path = Some(PathBuf::from("<temp>/sub.ass"));
            if media.attachment_count > 0 {
                fonts_dir = Some(PathBuf::from("<temp>/fonts"));
            }
        }
        let args = build_ffmpeg_args(
            input,
            final_output,
            plan,
            sub_ass_path.as_deref(),
            fonts_dir.as_deref(),
        );
        println!("\n[DRY-RUN] Perintah FFmpeg yang akan dijalankan:");
        println!(
            "  {} {}",
            tools.ffmpeg.display(),
            format_args_preview(&args)
        );
        return Ok(());
    }

    let active_child = Arc::new(Mutex::new(None));
    let cancel_flag = Arc::new(AtomicBool::new(false));
    let pause_tracker = Arc::new(Mutex::new(PauseTracker::default()));
    let mut printed_prep = false;

    let outcome = execute_encode_cancellable(
        tools,
        input,
        final_output,
        media,
        plan,
        &active_child,
        &cancel_flag,
        &pause_tracker,
        |snap| {
            if snap.stage.starts_with("Mempersiapkan") && !printed_prep {
                print!("  {} ", snap.stage);
                let _ = std::io::stdout().flush();
                printed_prep = true;
                return;
            }
            if snap.stage == "Encoding" {
                if printed_prep {
                    println!("OK");
                    printed_prep = false;
                }
                let bar = make_bar(snap.pct as f64, 20);
                print!(
                    "\r  [{}] {:5.1}% | {} / {} | {} fps ({}) | ETA {} | {}      ",
                    bar,
                    snap.pct,
                    format_duration(snap.shown_time_secs),
                    format_duration(snap.duration_secs),
                    snap.fps,
                    snap.speed,
                    format_duration(snap.eta_secs),
                    format_bytes(snap.out_bytes),
                );
                let _ = std::io::stdout().flush();
            }
        },
    )?;

    println!();
    match outcome {
        EncodeOutcome::Finished {
            elapsed_secs,
            out_bytes,
            notes,
        } => {
            if !notes.is_empty() {
                println!("  Catatan FFmpeg:\n    {}", notes.replace('\n', "\n    "));
            }
            println!(
                "  Selesai dalam {} | Ukuran: {} -> {}",
                format_duration(elapsed_secs),
                format_bytes(media.size_bytes),
                format_bytes(out_bytes)
            );
            Ok(())
        }
        EncodeOutcome::Cancelled => Err("Encode dibatalkan oleh pengguna.".to_string()),
    }
}

pub fn execute_encode_cancellable<F>(
    tools: &ToolPaths,
    input: &Path,
    final_output: &Path,
    media: &MediaInfo,
    plan: &EncodePlan,
    active_child: &Arc<Mutex<Option<Child>>>,
    cancel_flag: &Arc<AtomicBool>,
    pause_tracker: &Arc<Mutex<PauseTracker>>,
    mut on_progress: F,
) -> Result<EncodeOutcome, String>
where
    F: FnMut(ProgressSnapshot),
{
    if cancel_flag.load(Ordering::SeqCst) {
        return Ok(EncodeOutcome::Cancelled);
    }

    let temp_guard = TempDirGuard::create()?;
    let mut sub_ass_path: Option<PathBuf> = None;
    let mut fonts_dir: Option<PathBuf> = None;

    if let SubtitlePlan::BurnIn {
        source_stream_index,
        kind: BurnInKind::LibAss { needs_srt_styling },
        ..
    } = &plan.subtitle
    {
        on_progress(ProgressSnapshot {
            pct: 0.0,
            shown_time_secs: 0.0,
            duration_secs: media.duration_secs,
            elapsed_secs: 0.0,
            eta_secs: 0.0,
            fps: "0.0".into(),
            speed: "0.0x".into(),
            out_bytes: 0,
            stage: "Mempersiapkan font & subtitle Burn-In...".into(),
            is_paused: false,
        });
        let (ass, fdir) = prepare_libass_burnin(
            tools,
            input,
            media,
            *source_stream_index,
            *needs_srt_styling,
            &temp_guard.path,
        )?;
        sub_ass_path = Some(ass);
        fonts_dir = fdir;
    }

    // If paused during prep before main ffmpeg spawns, wait until resumed or cancelled
    loop {
        if cancel_flag.load(Ordering::SeqCst) {
            return Ok(EncodeOutcome::Cancelled);
        }
        let paused = pause_tracker.lock().map(|p| p.is_paused).unwrap_or(false);
        if !paused {
            break;
        }
        thread::sleep(Duration::from_millis(80));
    }

    if cancel_flag.load(Ordering::SeqCst) {
        return Ok(EncodeOutcome::Cancelled);
    }

    let part_output = make_part_output_path(final_output);
    let args = build_ffmpeg_args(
        input,
        &part_output,
        plan,
        sub_ass_path.as_deref(),
        fonts_dir.as_deref(),
    );

    if let Some(parent) = final_output.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|e| {
                format!("Gagal membuat folder output '{}': {}", parent.display(), e)
            })?;
        }
    }

    let start = Instant::now();
    let mut child = new_hidden_cmd(&tools.ffmpeg)
        .args(&args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("Gagal menjalankan ffmpeg: {}", e))?;

    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();

    {
        let mut guard = active_child.lock().map_err(|_| "Lock error".to_string())?;
        *guard = Some(child);
    }

    let stderr_buf = Arc::new(Mutex::new(String::new()));
    let stderr_handle = stderr_pipe.map(|stderr| {
        let buf = Arc::clone(&stderr_buf);
        thread::spawn(move || {
            let reader = BufReader::new(stderr);
            for line in reader.lines().map_while(Result::ok) {
                if let Ok(mut guard) = buf.lock() {
                    if guard.len() < 16_384 {
                        guard.push_str(&line);
                        guard.push('\n');
                    }
                }
            }
        })
    });

    let video_fps = plan
        .video
        .target_fps
        .as_deref()
        .and_then(parse_fps_ratio)
        .or_else(|| {
            media
                .video_streams
                .first()
                .and_then(|v| parse_fps_ratio(&v.r_frame_rate))
        })
        .unwrap_or(24000.0 / 1001.0);

    if let Some(stdout) = stdout_pipe {
        stream_progress(
            stdout,
            media.duration_secs,
            video_fps,
            start,
            cancel_flag,
            pause_tracker,
            &mut on_progress,
        );
    }

    let status = {
        let mut guard = active_child.lock().map_err(|_| "Lock error".to_string())?;
        let mut taken = guard
            .take()
            .ok_or_else(|| "Process handle hilang saat menunggu ffmpeg.".to_string())?;
        taken
            .wait()
            .map_err(|e| format!("Gagal menunggu proses ffmpeg: {}", e))?
    };

    if let Some(h) = stderr_handle {
        let _ = h.join();
    }

    if cancel_flag.load(Ordering::SeqCst) {
        let _ = fs::remove_file(&part_output);
        return Ok(EncodeOutcome::Cancelled);
    }

    if !status.success() {
        let _ = fs::remove_file(&part_output);
        let err_text = stderr_buf
            .lock()
            .map(|g| g.trim().to_string())
            .unwrap_or_default();
        return Err(format!(
            "FFmpeg berhenti dengan error (code {:?}):\n{}",
            status.code(),
            err_text
        ));
    }

    if final_output.exists() {
        let _ = fs::remove_file(final_output);
    }
    fs::rename(&part_output, final_output).map_err(|e| {
        format!(
            "Encode selesai tetapi gagal memindahkan '{}' ke '{}': {}",
            part_output.display(),
            final_output.display(),
            e
        )
    })?;

    let notes = stderr_buf
        .lock()
        .map(|g| g.trim().to_string())
        .unwrap_or_default();
    let paused_dur = pause_tracker
        .lock()
        .map(|p| p.effective_paused())
        .unwrap_or(Duration::ZERO);
    let elapsed_secs = start
        .elapsed()
        .saturating_sub(paused_dur)
        .as_secs_f64();
    let out_bytes = fs::metadata(final_output).map(|m| m.len()).unwrap_or(0);

    Ok(EncodeOutcome::Finished {
        elapsed_secs,
        out_bytes,
        notes,
    })
}

fn compute_progress_snapshot(
    frame_count: u64,
    raw_out_time_us: Option<i64>,
    fps: &str,
    raw_speed: &str,
    total_size: u64,
    duration_secs: f64,
    video_fps: f64,
    elapsed_secs: f64,
    paused_dur: Duration,
    is_paused: bool,
    is_end: bool,
) -> ProgressSnapshot {
    let out_time_secs = match raw_out_time_us {
        Some(us) if us > 0 => (us as f64) / 1_000_000.0,
        _ if frame_count > 0 && video_fps > 0.1 => (frame_count as f64) / video_fps,
        _ => 0.0,
    };

    let pct = if is_end {
        100.0
    } else if duration_secs > 0.1 {
        ((out_time_secs / duration_secs) * 100.0).clamp(0.0, 100.0)
    } else {
        0.0
    };

    let shown_time_secs = if is_end && duration_secs > 0.0 {
        duration_secs
    } else if duration_secs > 0.0 {
        out_time_secs.min(duration_secs)
    } else {
        out_time_secs
    };

    let parsed_ffmpeg_speed = raw_speed
        .trim_end_matches('x')
        .parse::<f64>()
        .ok()
        .filter(|&v| v > 0.01);

    let effective_speed_num = if !paused_dur.is_zero() || parsed_ffmpeg_speed.is_none() {
        if elapsed_secs > 0.3 && out_time_secs > 0.05 {
            out_time_secs / elapsed_secs
        } else if let Ok(fps_num) = fps.trim().parse::<f64>() {
            if video_fps > 0.1 && fps_num > 0.1 {
                fps_num / video_fps
            } else {
                0.0
            }
        } else {
            0.0
        }
    } else {
        parsed_ffmpeg_speed.unwrap_or(0.0)
    };

    let effective_speed = if effective_speed_num > 0.01 {
        format!("{:.2}x", effective_speed_num)
    } else {
        raw_speed.to_string()
    };

    let eta_secs = if is_end {
        0.0
    } else if pct > 0.1 && duration_secs > out_time_secs {
        if effective_speed_num > 0.02 {
            (duration_secs - out_time_secs) / effective_speed_num
        } else if elapsed_secs > 0.1 {
            elapsed_secs * (100.0 - pct) / pct
        } else {
            0.0
        }
    } else {
        0.0
    };

    ProgressSnapshot {
        pct: pct as f32,
        shown_time_secs,
        duration_secs,
        elapsed_secs,
        eta_secs,
        fps: fps.to_string(),
        speed: effective_speed,
        out_bytes: total_size,
        stage: "Encoding".into(),
        is_paused,
    }
}

fn stream_progress<F>(
    stdout: std::process::ChildStdout,
    duration_secs: f64,
    video_fps: f64,
    started: Instant,
    cancel_flag: &Arc<AtomicBool>,
    pause_tracker: &Arc<Mutex<PauseTracker>>,
    on_progress: &mut F,
) where
    F: FnMut(ProgressSnapshot),
{
    let reader = BufReader::new(stdout);
    let mut frame_count: u64 = 0;
    let mut fps = String::from("0.0");
    let mut speed = String::from("0.0x");
    let mut raw_out_time_us: Option<i64> = None;
    let mut total_size: u64 = 0;

    for line in reader.lines().map_while(Result::ok) {
        if cancel_flag.load(Ordering::SeqCst) {
            break;
        }
        if let Some((k, v)) = line.split_once('=') {
            let val = v.trim();
            match k.trim() {
                "frame" => {
                    if let Ok(f) = val.parse::<u64>() {
                        frame_count = f;
                    }
                }
                "fps" => fps = val.to_string(),
                "speed" => speed = val.to_string(),
                "total_size" => {
                    if let Ok(bytes) = val.parse::<u64>() {
                        total_size = bytes;
                    }
                }
                "out_time_us" => {
                    raw_out_time_us = val.parse::<i64>().ok().filter(|&us| us >= 0);
                }
                "progress" => {
                    let is_end = val == "end";
                    let (paused_dur, is_paused) = pause_tracker
                        .lock()
                        .map(|p| (p.effective_paused(), p.is_paused))
                        .unwrap_or((Duration::ZERO, false));
                    let elapsed_secs = started
                        .elapsed()
                        .saturating_sub(paused_dur)
                        .as_secs_f64();
                    on_progress(compute_progress_snapshot(
                        frame_count,
                        raw_out_time_us,
                        &fps,
                        &speed,
                        total_size,
                        duration_secs,
                        video_fps,
                        elapsed_secs,
                        paused_dur,
                        is_paused,
                        is_end,
                    ));
                }
                _ => {}
            }
        }
    }
}

fn make_bar(pct: f64, width: usize) -> String {
    let filled = (((pct / 100.0) * width as f64).round() as usize).min(width);
    let mut s = String::with_capacity(width);
    for i in 0..width {
        if i < filled {
            s.push('#');
        } else {
            s.push('.');
        }
    }
    s
}

pub fn format_duration(secs: f64) -> String {
    if !secs.is_finite() || secs <= 0.0 {
        return "00:00".to_string();
    }
    let total = secs.round() as u64;
    let h = total / 3600;
    let m = (total % 3600) / 60;
    let s = total % 60;
    if h > 0 {
        format!("{:02}:{:02}:{:02}", h, m, s)
    } else {
        format!("{:02}:{:02}", m, s)
    }
}

pub fn format_bytes(bytes: u64) -> String {
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = 1024.0 * MB;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else {
        format!("{:.0} KB", b / 1024.0)
    }
}

fn format_args_preview(args: &[String]) -> String {
    args.iter()
        .map(|a| {
            if a.contains(' ') || a.contains('\'') || a.contains(':') {
                format!("\"{}\"", a)
            } else {
                a.clone()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escapes_windows_paths_for_ffmpeg_filters() {
        let p = Path::new(r"C:\Users\Test [Sub]\sub.ass");
        assert_eq!(
            escape_ffmpeg_filter_path(p),
            r"C\:/Users/Test \[Sub\]/sub.ass"
        );
    }

    #[test]
    fn part_path_keeps_target_extension() {
        let p = Path::new(r"D:\Anime\Ep01.mp4");
        assert_eq!(
            make_part_output_path(p),
            PathBuf::from(r"D:\Anime\Ep01.part.mp4")
        );
    }

    #[test]
    fn progress_falls_back_to_frames_when_ffmpeg_reports_na() {
        let snap = compute_progress_snapshot(
            4320,
            None,
            "54.00",
            "N/A",
            89_200_000,
            1430.0,
            24000.0 / 1001.0,
            80.0,
            Duration::ZERO,
            false,
            false,
        );
        assert!(snap.pct > 12.0 && snap.pct < 13.0, "pct={}", snap.pct);
        assert!(snap.shown_time_secs > 179.0 && snap.shown_time_secs < 182.0);
        assert!(snap.speed.starts_with("2.2"), "speed={}", snap.speed);
        assert!(snap.eta_secs > 540.0 && snap.eta_secs < 570.0, "eta={}", snap.eta_secs);
    }

    #[test]
    fn progress_falls_back_when_out_time_us_stuck_at_zero() {
        let snap = compute_progress_snapshot(
            240,
            Some(0),
            "48.0",
            "N/A",
            5_000_000,
            100.0,
            24.0,
            5.0,
            Duration::ZERO,
            false,
            false,
        );
        assert!((snap.pct - 10.0).abs() < 0.2, "pct={}", snap.pct);
        assert_eq!(snap.speed, "2.00x");
        assert!((snap.eta_secs - 45.0).abs() < 1.0, "eta={}", snap.eta_secs);
    }

    #[test]
    fn ffmpeg_mkv_with_attachment_emits_nonzero_progress_before_end() {
        let Ok(tools) = locate_tools(None) else {
            return;
        };

        let uniq = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("jinwoo_runner_prog_{}", uniq));
        fs::create_dir_all(&dir).unwrap();

        let font_path = dir.join("dummy.ttf");
        fs::write(&font_path, b"dummy-ttf-data").unwrap();

        let sub_path = dir.join("sub.srt");
        fs::write(&sub_path, "1\n00:00:00,000 --> 00:00:04,000\nTes Baris 1\n\n2\n00:00:05,000 --> 00:00:10,000\nTes Baris 2\n").unwrap();

        let src_mkv = dir.join("input_attach.mkv");
        let gen_status = new_hidden_cmd(&tools.ffmpeg)
            .args([
                "-y",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=s=960x540:r=24000/1001:d=15",
                "-f",
                "lavfi",
                "-i",
                "anullsrc=r=48000:cl=stereo:d=15",
                "-i",
            ])
            .arg(&sub_path)
            .args([
                "-map",
                "0:v:0",
                "-map",
                "1:a:0",
                "-map",
                "2:s:0",
                "-attach",
            ])
            .arg(&font_path)
            .args([
                "-metadata:s:t:0",
                "mimetype=application/x-truetype-font",
                "-metadata:s:a:0",
                "language=jpn",
                "-metadata:s:s:0",
                "language=ind",
                "-c:v",
                "libx264",
                "-preset",
                "ultrafast",
                "-c:a",
                "aac",
                "-c:s",
                "srt",
            ])
            .arg(&src_mkv)
            .output()
            .expect("spawn sample mkv generator");
        assert!(
            gen_status.status.success(),
            "sample mkv gen failed: {}",
            String::from_utf8_lossy(&gen_status.stderr)
        );

        let media = crate::probe::probe_media(&tools.ffprobe, &src_mkv).unwrap();
        let cfg = crate::planner::PresetTemplate::AnimeMkv.to_config(
            Some(25),
            Some("medium"),
            crate::planner::MemoryProfile::Balanced,
            false,
        );
        let selections = crate::planner::GuiSelections::from_media(&media);
        let plan = crate::planner::build_plan_direct(&media, &cfg, false, 4, &selections).unwrap();
        let out_mkv = dir.join("out.mkv");

        let active_child = Arc::new(Mutex::new(None));
        let cancel_flag = Arc::new(AtomicBool::new(false));
        let pause_tracker = Arc::new(Mutex::new(PauseTracker::default()));
        let mut snaps: Vec<ProgressSnapshot> = Vec::new();

        let res = execute_encode_cancellable(
            &tools,
            &src_mkv,
            &out_mkv,
            &media,
            &plan,
            &active_child,
            &cancel_flag,
            &pause_tracker,
            |s| snaps.push(s),
        );
        let _ = fs::remove_dir_all(&dir);

        assert!(
            matches!(res, Ok(EncodeOutcome::Finished { .. })),
            "res={:?}",
            res
        );
        let mid_nonzero = snaps.iter().any(|s| s.pct > 1.0 && s.pct < 99.9);
        let end_100 = snaps.last().map(|s| s.pct >= 99.9).unwrap_or(false);
        assert!(
            mid_nonzero,
            "expected mid-encode pct > 1% before end, snaps={:?}",
            snaps.iter().map(|s| (s.pct, &s.speed)).collect::<Vec<_>>()
        );
        assert!(end_100, "expected final snapshot at 100%");
    }
}
