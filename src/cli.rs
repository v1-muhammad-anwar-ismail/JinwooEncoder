use std::fs;
use std::path::{Path, PathBuf};

use crate::planner::{
    AudioAction, ContentKind, EncodeConfig, EncodePlan, ExtraAudioPolicy, MemoryProfile,
    OutputFormat, Prompter, StdioPrompter, SubtitlePlan, VideoCodec, build_plan,
};
use crate::probe::{MediaInfo, detect_interlaced, probe_media};
use crate::runner::{ToolPaths, execute_encode, format_bytes, format_duration, locate_tools};

const VIDEO_EXTENSIONS: &[&str] = &["mkv", "mp4", "m4v", "mov", "ts", "avi", "webm"];

pub fn run() -> i32 {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() {
        return match crate::gui::run_gui() {
            Ok(()) => 0,
            Err(msg) => {
                rfd::MessageDialog::new()
                    .set_level(rfd::MessageLevel::Error)
                    .set_title("JinwooEncoder Error")
                    .set_description(&msg)
                    .show();
                eprintln!("[ERROR] {}", msg);
                1
            }
        };
    }

    let result = if args.len() == 1 && args[0].eq_ignore_ascii_case("wizard") {
        run_interactive_wizard()
    } else {
        run_from_args(&args)
    };

    match result {
        Ok(()) => 0,
        Err(msg) => {
            eprintln!("\n[ERROR] {}", msg);
            1
        }
    }
}

enum CommandMode {
    Help,
    Version,
    InstallDesktop,
    Inspect {
        input: PathBuf,
        ffmpeg_dir: Option<PathBuf>,
    },
    Encode {
        input: PathBuf,
        output: Option<PathBuf>,
        recursive: bool,
        cfg: EncodeConfig,
    },
}

fn parse_args(args: &[String]) -> Result<CommandMode, String> {
    if args.is_empty() {
        return Ok(CommandMode::Help);
    }

    let first = args[0].as_str();
    if matches!(first, "-h" | "--help" | "help") {
        return Ok(CommandMode::Help);
    }
    if matches!(first, "-V" | "--version" | "version") {
        return Ok(CommandMode::Version);
    }
    if matches!(first, "--install-desktop" | "install-desktop" | "--install-shortcut") {
        return Ok(CommandMode::InstallDesktop);
    }

    if first.eq_ignore_ascii_case("inspect") {
        let mut input: Option<PathBuf> = None;
        let mut ffmpeg_dir: Option<PathBuf> = None;
        let mut i = 1;
        while i < args.len() {
            match args[i].as_str() {
                "--ffmpeg-dir" => {
                    i += 1;
                    let val = args.get(i).ok_or("--ffmpeg-dir butuh path folder")?;
                    ffmpeg_dir = Some(PathBuf::from(val));
                }
                "-h" | "--help" => return Ok(CommandMode::Help),
                arg if arg.starts_with('-') => {
                    return Err(format!("Opsi tidak dikenal untuk inspect: {}", arg));
                }
                arg => {
                    if input.is_some() {
                        return Err("Perintah inspect hanya menerima 1 path file input.".into());
                    }
                    input = Some(PathBuf::from(arg));
                }
            }
            i += 1;
        }
        let input = input.ok_or("Perintah inspect butuh path file video.")?;
        return Ok(CommandMode::Inspect { input, ffmpeg_dir });
    }

    let format = match first.to_ascii_lowercase().as_str() {
        "mp4" => OutputFormat::Mp4,
        "mkv" => OutputFormat::Mkv,
        other => {
            return Err(format!(
                "Subcommand '{}' tidak dikenal. Gunakan: mp4, mkv, inspect, atau jalankan tanpa argumen untuk mode interaktif.",
                other
            ));
        }
    };

    let mut cfg = EncodeConfig {
        format,
        content: ContentKind::Anime,
        video_codec: VideoCodec::H264,
        crf: None,
        preset: "faster".to_string(),
        memory_profile: MemoryProfile::Balanced,
        remux: false,
        keep_res: false,
        force_reencode_audio: false,
        keep_surround_movie: false,
        extra_audio_policy: ExtraAudioPolicy::Ask,
        non_interactive: false,
        dry_run: false,
        ffmpeg_dir: None,
    };
    let mut explicit_preset = false;

    let mut input: Option<PathBuf> = None;
    let mut output: Option<PathBuf> = None;
    let mut recursive = false;

    let mut i = 1;
    while i < args.len() {
        let flag = args[i].as_str();
        match flag {
            "-h" | "--help" => return Ok(CommandMode::Help),
            "-o" | "--output" => {
                i += 1;
                let val = args.get(i).ok_or("--output butuh path file/folder")?;
                output = Some(PathBuf::from(val));
            }
            "--crf" => {
                i += 1;
                let val = args.get(i).ok_or("--crf butuh angka (contoh: 22)")?;
                let parsed = val
                    .parse::<u8>()
                    .map_err(|_| format!("Nilai --crf '{}' tidak valid", val))?;
                if parsed > 51 {
                    return Err("--crf harus di antara 0 dan 51.".into());
                }
                cfg.crf = Some(parsed);
            }
            "--codec" => {
                i += 1;
                let val = args.get(i).ok_or("--codec butuh h264 atau h265")?;
                cfg.video_codec = match val.to_ascii_lowercase().as_str() {
                    "h264" | "x264" | "avc" => VideoCodec::H264,
                    "h265" | "x265" | "hevc" => VideoCodec::H265_10Bit,
                    _ => return Err("--codec harus 'h264' atau 'h265'.".into()),
                };
            }
            "--preset" => {
                i += 1;
                let val = args.get(i).ok_or("--preset butuh nilai (ultrafast/superfast/veryfast/faster/fast/medium)")?;
                let lower = val.to_ascii_lowercase();
                if !matches!(
                    lower.as_str(),
                    "ultrafast" | "superfast" | "veryfast" | "faster" | "fast" | "medium" | "slow"
                ) {
                    return Err(format!("Preset '{}' tidak didukung.", val));
                }
                cfg.preset = lower;
                explicit_preset = true;
            }
            "--content" => {
                i += 1;
                let val = args.get(i).ok_or("--content butuh anime, movie, atau live-movie")?;
                cfg.content = match val.to_ascii_lowercase().as_str() {
                    "anime" => ContentKind::Anime,
                    "movie" | "anime-movie" | "film" => ContentKind::Movie,
                    "live-movie" => ContentKind::LiveMovie,
                    _ => return Err("--content harus 'anime', 'movie' (anime movie), atau 'live-movie'.".into()),
                };
            }
            "--low-ram" => cfg.memory_profile = MemoryProfile::LowRam,
            "--max-speed" => cfg.memory_profile = MemoryProfile::MaxSpeed,
            "--remux" => cfg.remux = true,
            "--keep-res" => cfg.keep_res = true,
            "--force-reencode-audio" => cfg.force_reencode_audio = true,
            "--keep-surround" => cfg.keep_surround_movie = true,
            "--extra-audio" => {
                i += 1;
                let val = args.get(i).ok_or("--extra-audio butuh ask, include, atau exclude")?;
                cfg.extra_audio_policy = match val.to_ascii_lowercase().as_str() {
                    "ask" => ExtraAudioPolicy::Ask,
                    "include" => ExtraAudioPolicy::Include,
                    "exclude" => ExtraAudioPolicy::Exclude,
                    _ => return Err("--extra-audio harus 'ask', 'include', atau 'exclude'.".into()),
                };
            }
            "--non-interactive" => cfg.non_interactive = true,
            "--dry-run" => cfg.dry_run = true,
            "-r" | "--recursive" => recursive = true,
            "--ffmpeg-dir" => {
                i += 1;
                let val = args.get(i).ok_or("--ffmpeg-dir butuh path folder")?;
                cfg.ffmpeg_dir = Some(PathBuf::from(val));
            }
            arg if arg.starts_with('-') => {
                return Err(format!("Opsi tidak dikenal: {}", arg));
            }
            arg => {
                if input.is_some() {
                    return Err(format!("Argumen berlebih '{}'; hanya 1 input path yang didukung.", arg));
                }
                input = Some(PathBuf::from(arg));
            }
        }
        i += 1;
    }

    if cfg.video_codec == VideoCodec::H265_10Bit && !explicit_preset {
        cfg.preset = "superfast".to_string();
    }
    let input = input.ok_or("Mohon sertakan path file atau folder input.")?;
    Ok(CommandMode::Encode {
        input,
        output,
        recursive,
        cfg,
    })
}

fn run_from_args(args: &[String]) -> Result<(), String> {
    match parse_args(args)? {
        CommandMode::Help => {
            print_help();
            Ok(())
        }
        CommandMode::Version => {
            println!("jinwoo-encoder v{}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        CommandMode::InstallDesktop => install_desktop_shortcuts(),
        CommandMode::Inspect { input, ffmpeg_dir } => {
            let tools = locate_tools(ffmpeg_dir.as_deref())?;
            let media = probe_media(&tools.ffprobe, &input)?;
            print_media_inspect(&input, &media);
            Ok(())
        }
        CommandMode::Encode {
            input,
            output,
            recursive,
            cfg,
        } => {
            let tools = locate_tools(cfg.ffmpeg_dir.as_deref())?;
            run_batch_or_single(&tools, &input, output.as_deref(), recursive, &cfg)
        }
    }
}

fn run_interactive_wizard() -> Result<(), String> {
    print_banner();
    let mut prompter = StdioPrompter;

    let raw_in = prompter.prompt("Masukkan path file video atau folder anime: ")?;
    let trimmed_in = raw_in.trim_matches('"').trim();
    if trimmed_in.is_empty() {
        return Err("Path input tidak boleh kosong.".into());
    }
    let input = PathBuf::from(trimmed_in);

    let fmt_ans = prompter.prompt("Pilih format output [1 = MP4 (Hardsub ID + Audio JP), 2 = MKV (MultiDub + MultiSub)] (default 1): ")?;
    let format = match fmt_ans.trim() {
        "" | "1" | "mp4" | "MP4" => OutputFormat::Mp4,
        "2" | "mkv" | "MKV" => OutputFormat::Mkv,
        _ => return Err("Pilihan format tidak valid.".into()),
    };

    let content_ans = prompter.prompt("Jenis konten [1 = Anime, 2 = Movie] (default 1): ")?;
    let content = match content_ans.trim() {
        "" | "1" | "anime" => ContentKind::Anime,
        "2" | "movie" | "film" => ContentKind::Movie,
        _ => return Err("Pilihan konten tidak valid.".into()),
    };

    let mut remux = false;
    if format == OutputFormat::Mkv {
        let remux_ans = prompter.prompt("Mode MKV [1 = Re-encode (H.264 High CRF 23, ukuran kecil), 2 = Smart Remux (copy video instan)] (default 1): ")?;
        if remux_ans.trim() == "2" {
            remux = true;
        }
    }

    let raw_out = prompter.prompt("Folder/file output (kosongkan untuk otomatis): ")?;
    let trimmed_out = raw_out.trim_matches('"').trim();
    let output = if trimmed_out.is_empty() {
        None
    } else {
        Some(PathBuf::from(trimmed_out))
    };

    let cfg = EncodeConfig {
        format,
        content,
        video_codec: VideoCodec::H264,
        crf: None,
        preset: "faster".to_string(),
        memory_profile: MemoryProfile::Balanced,
        remux,
        keep_res: false,
        force_reencode_audio: false,
        keep_surround_movie: false,
        extra_audio_policy: ExtraAudioPolicy::Ask,
        non_interactive: false,
        dry_run: false,
        ffmpeg_dir: None,
    };

    let tools = locate_tools(None)?;
    run_batch_or_single(&tools, &input, output.as_deref(), false, &cfg)
}

fn run_batch_or_single(
    tools: &ToolPaths,
    input: &Path,
    output: Option<&Path>,
    recursive: bool,
    cfg: &EncodeConfig,
) -> Result<(), String> {
    if !input.exists() {
        return Err(format!("Input tidak ditemukan: '{}'", input.display()));
    }

    let logical_cores = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(8);

    let mut prompter = StdioPrompter;

    if input.is_file() {
        let out_path = resolve_single_output(input, output, cfg.format)?;
        process_one_file(tools, input, &out_path, cfg, logical_cores, &mut prompter)?;
        return Ok(());
    }

    let files = collect_video_files(input, recursive)?;
    if files.is_empty() {
        return Err(format!(
            "Tidak ada file video ditemukan di folder '{}'.",
            input.display()
        ));
    }

    let out_dir = match output {
        Some(p) => p.to_path_buf(),
        None => {
            let folder_name = match cfg.format {
                OutputFormat::Mp4 => "Encoded_MP4",
                OutputFormat::Mkv => "Encoded_MKV",
            };
            input.join(folder_name)
        }
    };

    println!(
        "\nDitemukan {} file video untuk diproses ({}) -> Output: {}",
        files.len(),
        cfg.format.label(),
        out_dir.display()
    );

    let mut success_count = 0usize;
    let mut failed: Vec<(PathBuf, String)> = Vec::new();

    for (idx, file) in files.iter().enumerate() {
        println!("\n==================== [{}/{}] ====================", idx + 1, files.len());
        let stem = file
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("output");
        let suffix = if cfg.format == OutputFormat::Mp4 {
            "_SubID"
        } else {
            ""
        };
        let mut out_path = out_dir.join(format!("{}{}.{}", stem, suffix, cfg.format.ext()));
        if same_path(file, &out_path) {
            out_path = out_dir.join(format!("{}_Encoded.{}", stem, cfg.format.ext()));
        }

        match process_one_file(tools, file, &out_path, cfg, logical_cores, &mut prompter) {
            Ok(()) => success_count += 1,
            Err(e) => {
                eprintln!("  [GAGAL/DILEWATI] {}: {}", file.display(), e);
                failed.push((file.clone(), e));
            }
        }
    }

    println!("\n==================================================");
    println!(
        "Ringkasan Batch: {} berhasil, {} gagal/dilewati.",
        success_count,
        failed.len()
    );
    if !failed.is_empty() {
        for (p, err) in &failed {
            println!("  - {} => {}", p.display(), err);
        }
    }
    if success_count == 0 {
        return Err("Semua file dalam antrean batch gagal atau dilewati.".into());
    }
    Ok(())
}

fn process_one_file<P: Prompter>(
    tools: &ToolPaths,
    input: &Path,
    output: &Path,
    cfg: &EncodeConfig,
    logical_cores: usize,
    prompter: &mut P,
) -> Result<(), String> {
    println!("Input : {}", input.display());
    println!("Output: {}", output.display());

    let media = probe_media(&tools.ffprobe, input)?;
    let video = media
        .video_streams
        .first()
        .ok_or_else(|| "Tidak ada stream video.".to_string())?;
    let interlaced = if cfg.remux && cfg.format == OutputFormat::Mkv {
        false
    } else {
        detect_interlaced(&tools.ffmpeg, input, video, media.duration_secs)
    };

    let plan = build_plan(&media, cfg, interlaced, logical_cores, prompter)?;
    print_plan_summary(&media, &plan);
    execute_encode(tools, input, output, &media, &plan, cfg.dry_run)
}

pub fn resolve_single_output(
    input: &Path,
    output: Option<&Path>,
    format: OutputFormat,
) -> Result<PathBuf, String> {
    let stem = input
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("output");
    let default_name = match format {
        OutputFormat::Mp4 => format!("{}_SubID.mp4", stem),
        OutputFormat::Mkv => format!("{}_Jinwoo.mkv", stem),
    };

    let candidate = match output {
        None => input
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join(default_name),
        Some(out) => {
            if out.is_dir() || out.to_string_lossy().ends_with(['\\', '/']) {
                out.join(default_name)
            } else {
                out.to_path_buf()
            }
        }
    };

    if same_path(input, &candidate) {
        return Err("Path output tidak boleh sama dengan file input.".into());
    }
    Ok(candidate)
}

fn same_path(a: &Path, b: &Path) -> bool {
    if let (Ok(ca), Ok(cb)) = (fs::canonicalize(a), fs::canonicalize(b)) {
        return ca == cb;
    }
    a.to_string_lossy().eq_ignore_ascii_case(&b.to_string_lossy())
}

pub fn collect_video_files(dir: &Path, recursive: bool) -> Result<Vec<PathBuf>, String> {
    let mut files = Vec::new();
    collect_dir_recursive(dir, recursive, &mut files)?;
    files.sort();
    Ok(files)
}

fn collect_dir_recursive(dir: &Path, recursive: bool, out: &mut Vec<PathBuf>) -> Result<(), String> {
    let entries = fs::read_dir(dir)
        .map_err(|e| format!("Gagal membaca folder '{}': {}", dir.display(), e))?;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            let name = path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("");
            if recursive && !name.starts_with("Encoded_") {
                collect_dir_recursive(&path, true, out)?;
            }
        } else if path.is_file() {
            if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
                let lower = ext.to_ascii_lowercase();
                if VIDEO_EXTENSIONS.contains(&lower.as_str())
                    && !path.to_string_lossy().contains(".part.")
                {
                    out.push(path);
                }
            }
        }
    }
    Ok(())
}

fn print_media_inspect(input: &Path, m: &MediaInfo) {
    println!("=== Media Info: {} ===", input.display());
    println!(
        "Durasi: {} | Ukuran: {} | Format: {} | Attachments: {} | Chapters: {}",
        format_duration(m.duration_secs),
        format_bytes(m.size_bytes),
        m.format_name,
        m.attachment_count,
        m.chapter_count
    );
    println!("Video:");
    for v in &m.video_streams {
        let range = if v.color_range.is_empty() {
            "unknown"
        } else {
            &v.color_range
        };
        println!(
            "  #{}: {} {}x{} | fps={} | pix_fmt={} | range={} | field={}",
            v.index, v.codec_name, v.width, v.height, v.r_frame_rate, v.pix_fmt, range, v.field_order
        );
    }
    println!("Audio ({}):", m.audio_streams.len());
    for a in &m.audio_streams {
        let br = a
            .bit_rate
            .map(|b| format!(" ~{}kbps", b / 1000))
            .unwrap_or_default();
        println!(
            "  #{}: [{} -> {:?}] \"{}\" | {} {}ch {}Hz{}{}",
            a.index,
            a.language.as_deref().unwrap_or("und"),
            a.lang_class,
            a.title.as_deref().unwrap_or("-"),
            a.codec_name,
            a.channels,
            a.sample_rate,
            br,
            if a.is_default { " [DEFAULT]" } else { "" }
        );
    }
    println!("Subtitles ({}):", m.subtitle_streams.len());
    for s in &m.subtitle_streams {
        println!(
            "  #{}: [{} -> {:?}] \"{}\" | {}{}{}",
            s.index,
            s.language.as_deref().unwrap_or("und"),
            s.lang_class,
            s.title.as_deref().unwrap_or("-"),
            s.codec_name,
            if s.is_default { " [DEFAULT]" } else { "" },
            if s.is_forced { " [FORCED]" } else { "" }
        );
    }
}

fn print_plan_summary(m: &MediaInfo, plan: &EncodePlan) {
    println!(
        "  Durasi: {} | Sumber: {} | Chapters: {} | Font attachments: {}",
        format_duration(m.duration_secs),
        format_bytes(m.size_bytes),
        m.chapter_count,
        m.attachment_count
    );
    let v_title = plan
        .video
        .video_title
        .as_deref()
        .map(|t| format!(" | Track: \"{}\"", t))
        .unwrap_or_default();
    if plan.video.remux_copy {
        println!(
            "  Video : COPY (Remux instan {}x{}){}",
            plan.video.width, plan.video.height, v_title
        );
    } else {
        let codec_desc = match plan.video.video_codec {
            VideoCodec::H264 => "libx264 High 8-bit",
            VideoCodec::H265_10Bit => "libx265 Main10 10-bit",
        };
        println!(
            "  Video : {} | CRF {} | preset={} | tune={} | {}x{}{}{} | {}",
            codec_desc,
            plan.video.crf,
            plan.video.preset,
            plan.video.tune,
            plan.video.width,
            plan.video.height,
            if plan.video.needs_deinterlace {
                " (Deinterlace bwdif)"
            } else {
                ""
            },
            v_title,
            plan.video.codec_params
        );
    }
    println!("  Audio :");
    for (i, a) in plan.audio_tracks.iter().enumerate() {
        let mode = match &a.action {
            AudioAction::Copy => "COPY (lossless)".to_string(),
            AudioAction::TranscodeAac {
                bitrate_kbps,
                channels,
                sample_rate,
            } => format!("AAC {}kbps {}ch {}Hz", bitrate_kbps, channels, sample_rate),
        };
        println!(
            "    [{}] #{} [{}] \"{}\" -> {}{}",
            i + 1,
            a.source_stream_index,
            a.lang_code,
            a.title,
            mode,
            if a.is_default { " [DEFAULT]" } else { "" }
        );
    }
    match &plan.subtitle {
        SubtitlePlan::BurnIn {
            source_stream_index,
            codec_name,
            title,
            ..
        } => {
            println!(
                "  Sub   : BURN-IN #{} \"{}\" ({})",
                source_stream_index, title, codec_name
            );
        }
        SubtitlePlan::CopyAll {
            tracks,
            default_output_pos,
        } => {
            let def_desc = match default_output_pos {
                Some(pos) => format!(
                    "#{} \"{}\"",
                    tracks[*pos].source_stream_index,
                    tracks[*pos].title.as_deref().unwrap_or("-")
                ),
                None => "Tidak ada default ID".to_string(),
            };
            println!(
                "  Sub   : COPY ALL ({} tracks) | Default: {}",
                tracks.len(),
                def_desc
            );
        }
        SubtitlePlan::None => {
            println!("  Sub   : Tidak ada subtitle");
        }
    }
    for w in &plan.warnings {
        println!("  [!] {}", w);
    }
}

fn print_banner() {
    println!("=========================================================");
    println!("  JinwooEncoder CLI v{} - Low-RAM Anime/Movie Encoder", env!("CARGO_PKG_VERSION"));
    println!("=========================================================");
}

fn print_help() {
    print_banner();
    println!(
        r#"
PENGGUNAAN:
  jinwoo-encoder                         Buka Mini Desktop GUI (Open/Save OS + Live Queue)
  jinwoo-encoder wizard                  Mode wizard teks interaktif di terminal
  jinwoo-encoder mp4 <input> [opsi]      Encode MP4 (Audio JP + Burn-In Sub ID)
  jinwoo-encoder mkv <input> [opsi]      Encode MKV (Audio ID->JP->EN + MultiSub)
  jinwoo-encoder inspect <file>          Lihat detail stream audio/subtitle/video

OPSI UMUM:
  -o, --output <path>         Path file output (atau folder untuk batch)
      --codec <h264|h265>     Codec video: h264 (default) atau h265 (HEVC 10-bit)
      --crf <0-51>            Nilai CRF (default: 22 MP4, 23 MKV)
      --preset <name>         Preset x264: veryfast|faster|fast|medium (default: faster)
      --content <mode>        anime | movie (anime movie, tune animation) | live-movie (tune film)
      --low-ram               Hemat RAM maksimal (threads<=6, rc-lookahead=16)
      --max-speed             Gunakan threads=auto x264
      --remux                 Khusus MKV: copy video tanpa encode ulang (instan)
      --extra-audio <policy>  Khusus MKV audio selain ID/JP/EN: ask|include|exclude
      --keep-res              Jangan downscale video di atas 1080p
      --keep-surround         Khusus MKV Movie: pertahankan audio >2ch (AAC 384k)
      --force-reencode-audio  Paksa transcode audio ke AAC 192k 48kHz meski sudah AAC 2.0
  -r, --recursive             Scan subfolder saat input berupa folder
      --non-interactive       Jangan minta input keyboard (untuk script otomatis)
      --dry-run               Tampilkan rencana & perintah ffmpeg tanpa menjalankan
      --ffmpeg-dir <dir>      Folder lokasi ffmpeg & ffprobe
      --install-desktop       Pasang shortcut ke Start Menu / App Launcher & Desktop
  -h, --help                  Tampilkan bantuan ini
  -V, --version               Tampilkan versi
"#
    );
}

fn install_desktop_shortcuts() -> Result<(), String> {
    let exe = std::env::current_exe()
        .map_err(|e| format!("Gagal menemukan path binary aplikasi: {}", e))?;

    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::PermissionsExt;

        const ICON_PNG: &[u8] = include_bytes!("../assets/jinwoo.png");
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .ok_or("Variabel HOME tidak ditemukan di environment Linux.")?;
        let apps_dir = home.join(".local/share/applications");
        let icons_dir = home.join(".local/share/icons/hicolor/128x128/apps");
        fs::create_dir_all(&apps_dir)
            .map_err(|e| format!("Gagal membuat folder applications: {}", e))?;
        fs::create_dir_all(&icons_dir)
            .map_err(|e| format!("Gagal membuat folder icons: {}", e))?;

        let icon_path = icons_dir.join("jinwoo-encoder.png");
        fs::write(&icon_path, ICON_PNG)
            .map_err(|e| format!("Gagal menulis file ikon PNG: {}", e))?;

        let work_dir = exe.parent().unwrap_or(&home);
        let exec_val = if exe.display().to_string().contains(' ') {
            format!("\"{}\"", exe.display())
        } else {
            exe.display().to_string()
        };
        let desktop_body = format!(
            "[Desktop Entry]\nVersion=1.0\nType=Application\nName=JinwooEncoder\nComment=Low-RAM Anime Video Encoder (MP4 Hardsub & MKV MultiSub)\nExec={}\nPath={}\nIcon={}\nTerminal=false\nCategories=AudioVideo;Video;AudioVideoEditing;\nStartupWMClass=JinwooEncoder\n",
            exec_val,
            work_dir.display(),
            icon_path.display()
        );

        let app_desktop = apps_dir.join("jinwoo-encoder.desktop");
        fs::write(&app_desktop, &desktop_body)
            .map_err(|e| format!("Gagal menulis file .desktop: {}", e))?;
        let _ = fs::set_permissions(&app_desktop, fs::Permissions::from_mode(0o755));
        println!("[OK] Launcher App Menu Linux: {}", app_desktop.display());

        let user_desktop = home.join("Desktop");
        if user_desktop.is_dir() {
            let desktop_shortcut = user_desktop.join("JinwooEncoder.desktop");
            fs::write(&desktop_shortcut, &desktop_body)
                .map_err(|e| format!("Gagal menulis shortcut Desktop: {}", e))?;
            let _ = fs::set_permissions(&desktop_shortcut, fs::Permissions::from_mode(0o755));
            println!("[OK] Shortcut Desktop Linux: {}", desktop_shortcut.display());
        }
        Ok(())
    }

    #[cfg(windows)]
    {
        let work_dir = exe
            .parent()
            .ok_or("Gagal membaca folder parent dari jinwoo-encoder.exe.")?;
        let exe_s = exe.display().to_string().replace('\'', "''");
        let work_s = work_dir.display().to_string().replace('\'', "''");
        let script = format!(
            "$ws = New-Object -ComObject WScript.Shell; \
             $d = [Environment]::GetFolderPath('DesktopDirectory'); \
             $p = [Environment]::GetFolderPath('Programs'); \
             foreach ($dir in @($d, $p)) {{ \
               if ($dir) {{ \
                 if (-not (Test-Path $dir)) {{ New-Item -ItemType Directory -Force -Path $dir | Out-Null }}; \
                 $sc = $ws.CreateShortcut((Join-Path $dir 'JinwooEncoder.lnk')); \
                 $sc.TargetPath = '{}'; \
                 $sc.WorkingDirectory = '{}'; \
                 $sc.IconLocation = '{},0'; \
                 $sc.Description = 'JinwooEncoder - Anime Video Encoder'; \
                 $sc.Save(); \
               }} \
             }}",
            exe_s, work_s, exe_s
        );
        let status = crate::probe::new_hidden_cmd(Path::new("powershell.exe"))
            .args(["-NoProfile", "-Command", &script])
            .status()
            .map_err(|e| format!("Gagal menjalankan PowerShell pembuat shortcut: {}", e))?;
        if !status.success() {
            return Err(format!("Pembuatan shortcut Windows gagal (exit {}).", status));
        }
        println!("[OK] Shortcut Desktop & Start Menu Windows diperbarui.");
        Ok(())
    }

    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = exe;
        Err("Instalasi shortcut otomatis hanya didukung di Windows dan Linux.".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_install_desktop_and_linux_codec_flags() {
        assert!(matches!(
            parse_args(&["--install-desktop".into()]).unwrap(),
            CommandMode::InstallDesktop
        ));
        assert!(matches!(
            parse_args(&["install-desktop".into()]).unwrap(),
            CommandMode::InstallDesktop
        ));
    }
}
