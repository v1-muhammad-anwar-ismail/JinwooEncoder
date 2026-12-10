use std::io::{self, Write};
use std::path::PathBuf;

use crate::probe::{
    AudioStream, LanguageClass, MediaInfo, SubtitleStream, VideoStream, parse_fps_ratio,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputFormat {
    Mp4,
    Mkv,
}

impl OutputFormat {
    pub fn ext(self) -> &'static str {
        match self {
            OutputFormat::Mp4 => "mp4",
            OutputFormat::Mkv => "mkv",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            OutputFormat::Mp4 => "MP4 (Hardsub ID + Audio JP)",
            OutputFormat::Mkv => "MKV (MultiDub + MultiSub)",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContentKind {
    Anime,
    /// Anime Movie (~1.5 hours) - uses x264 tune animation
    Movie,
    /// Optional live-action film tune if explicitly requested via CLI
    LiveMovie,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VideoCodec {
    H264,
    H265_10Bit,
}

impl VideoCodec {
    pub fn short_label(self) -> &'static str {
        match self {
            VideoCodec::H264 => "H.264",
            VideoCodec::H265_10Bit => "H.265 10-bit",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PresetTemplate {
    AnimeMp4,
    AnimeMkv,
    AnimeMp4H265,
    AnimeMkvH265,
    AnimeMovieMp4,
    AnimeMovieMkv,
    AnimeMkvRemux,
}

impl PresetTemplate {
    pub const ALL: [PresetTemplate; 7] = [
        PresetTemplate::AnimeMp4,
        PresetTemplate::AnimeMkv,
        PresetTemplate::AnimeMp4H265,
        PresetTemplate::AnimeMkvH265,
        PresetTemplate::AnimeMovieMp4,
        PresetTemplate::AnimeMovieMkv,
        PresetTemplate::AnimeMkvRemux,
    ];

    pub fn name(self) -> &'static str {
        match self {
            PresetTemplate::AnimeMp4 => "Anime Episode MP4 (H.264)",
            PresetTemplate::AnimeMkv => "Anime Episode MKV (H.264)",
            PresetTemplate::AnimeMp4H265 => "Anime MP4 HEVC / H.265 10-bit",
            PresetTemplate::AnimeMkvH265 => "Anime MKV HEVC / H.265 10-bit",
            PresetTemplate::AnimeMovieMp4 => "Anime Movie MP4 (H.264 ~1.5 Jam)",
            PresetTemplate::AnimeMovieMkv => "Anime Movie MKV (H.264 ~1.5 Jam)",
            PresetTemplate::AnimeMkvRemux => "Anime MKV Smart Remux (Instan)",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            PresetTemplate::AnimeMp4 => {
                "x264 High 8-bit, tune animation | Audio JP | Burn-In Sub ID"
            }
            PresetTemplate::AnimeMkv => {
                "x264 High 8-bit, tune animation | Video \"JinwooStream\" | Audio ID->JP->EN | MultiSub"
            }
            PresetTemplate::AnimeMp4H265 => {
                "x265 Main10 (10-bit), superfast, no-sao, hvc1 (10-13m) | Audio JP | Burn-In Sub ID"
            }
            PresetTemplate::AnimeMkvH265 => {
                "x265 Main10 (10-bit), superfast, no-sao (10-13m) | Video \"JinwooStream\" | MultiSub"
            }
            PresetTemplate::AnimeMovieMp4 => {
                "x264 High 8-bit, tune animation (ukuran hemat) | Audio JP | Burn-In Sub ID"
            }
            PresetTemplate::AnimeMovieMkv => {
                "x264 High 8-bit, tune animation | Video \"JinwooStream\" | Audio ID->JP->EN | MultiSub"
            }
            PresetTemplate::AnimeMkvRemux => {
                "Copy Video tanpa re-encode (detik) | Video \"JinwooStream\" | Audio ID->JP->EN & MultiSub"
            }
        }
    }

    pub fn format(self) -> OutputFormat {
        match self {
            PresetTemplate::AnimeMp4
            | PresetTemplate::AnimeMp4H265
            | PresetTemplate::AnimeMovieMp4 => OutputFormat::Mp4,
            PresetTemplate::AnimeMkv
            | PresetTemplate::AnimeMkvH265
            | PresetTemplate::AnimeMovieMkv
            | PresetTemplate::AnimeMkvRemux => OutputFormat::Mkv,
        }
    }

    pub fn video_codec(self) -> VideoCodec {
        match self {
            PresetTemplate::AnimeMp4H265 | PresetTemplate::AnimeMkvH265 => VideoCodec::H265_10Bit,
            _ => VideoCodec::H264,
        }
    }

    pub fn default_crf(self) -> u8 {
        match self {
            PresetTemplate::AnimeMp4 | PresetTemplate::AnimeMp4H265 => 22,
            PresetTemplate::AnimeMkv
            | PresetTemplate::AnimeMkvH265
            | PresetTemplate::AnimeMovieMp4
            | PresetTemplate::AnimeMovieMkv
            | PresetTemplate::AnimeMkvRemux => 23,
        }
    }

    pub fn default_preset(self) -> &'static str {
        match self.video_codec() {
            VideoCodec::H265_10Bit => "superfast",
            VideoCodec::H264 => "faster",
        }
    }

    pub fn to_config(
        self,
        crf_override: Option<u8>,
        preset_override: Option<&str>,
        memory_profile: MemoryProfile,
        keep_surround_movie: bool,
    ) -> EncodeConfig {
        let (format, content, remux) = match self {
            PresetTemplate::AnimeMp4 | PresetTemplate::AnimeMp4H265 => {
                (OutputFormat::Mp4, ContentKind::Anime, false)
            }
            PresetTemplate::AnimeMkv | PresetTemplate::AnimeMkvH265 => {
                (OutputFormat::Mkv, ContentKind::Anime, false)
            }
            PresetTemplate::AnimeMovieMp4 => (OutputFormat::Mp4, ContentKind::Movie, false),
            PresetTemplate::AnimeMovieMkv => (OutputFormat::Mkv, ContentKind::Movie, false),
            PresetTemplate::AnimeMkvRemux => (OutputFormat::Mkv, ContentKind::Anime, true),
        };
        EncodeConfig {
            format,
            content,
            video_codec: self.video_codec(),
            crf: Some(crf_override.unwrap_or_else(|| self.default_crf())),
            preset: preset_override
                .unwrap_or_else(|| self.default_preset())
                .to_string(),
            memory_profile,
            remux,
            keep_res: false,
            force_reencode_audio: false,
            keep_surround_movie,
            extra_audio_policy: ExtraAudioPolicy::Ask,
            non_interactive: false,
            dry_run: false,
            ffmpeg_dir: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemoryProfile {
    Balanced,
    LowRam,
    MaxSpeed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExtraAudioPolicy {
    Ask,
    Include,
    Exclude,
}

#[derive(Debug, Clone)]
pub struct EncodeConfig {
    pub format: OutputFormat,
    pub content: ContentKind,
    pub video_codec: VideoCodec,
    pub crf: Option<u8>,
    pub preset: String,
    pub memory_profile: MemoryProfile,
    pub remux: bool,
    pub keep_res: bool,
    pub force_reencode_audio: bool,
    pub keep_surround_movie: bool,
    pub extra_audio_policy: ExtraAudioPolicy,
    pub non_interactive: bool,
    pub dry_run: bool,
    pub ffmpeg_dir: Option<PathBuf>,
}

impl EncodeConfig {
    pub fn effective_crf(&self) -> u8 {
        self.crf.unwrap_or(match self.format {
            OutputFormat::Mp4 => 22,
            OutputFormat::Mkv => 23,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AudioAction {
    Copy,
    TranscodeAac {
        bitrate_kbps: u32,
        channels: u32,
        sample_rate: u32,
    },
}

#[derive(Debug, Clone)]
pub struct PlannedAudioTrack {
    pub source_stream_index: usize,
    pub lang_code: String,
    pub title: String,
    pub action: AudioAction,
    pub is_default: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BurnInKind {
    LibAss { needs_srt_styling: bool },
    ImageOverlay,
}

#[derive(Debug, Clone)]
pub enum SubtitlePlan {
    BurnIn {
        source_stream_index: usize,
        codec_name: String,
        title: String,
        kind: BurnInKind,
    },
    CopyAll {
        tracks: Vec<PlannedMkvSubtitle>,
        default_output_pos: Option<usize>,
    },
    None,
}

#[derive(Debug, Clone)]
pub struct PlannedMkvSubtitle {
    pub source_stream_index: usize,
    pub title: Option<String>,
    pub is_default: bool,
    pub is_forced: bool,
    pub set_lang_ind: bool,
}

#[derive(Debug, Clone)]
pub struct VideoPlan {
    pub source_stream_index: usize,
    pub remux_copy: bool,
    pub video_codec: VideoCodec,
    pub width: u32,
    pub height: u32,
    pub needs_downscale_1080p: bool,
    pub needs_deinterlace: bool,
    pub target_fps: Option<String>,
    pub crf: u8,
    pub preset: String,
    pub tune: &'static str,
    pub codec_params: String,
    pub tag_bt709_limited: bool,
    pub video_title: Option<String>,
}

#[derive(Debug, Clone)]
pub struct EncodePlan {
    pub format: OutputFormat,
    pub video: VideoPlan,
    pub audio_tracks: Vec<PlannedAudioTrack>,
    pub subtitle: SubtitlePlan,
    pub copy_attachments: bool,
    pub copy_chapters: bool,
    pub warnings: Vec<String>,
}

pub trait Prompter {
    fn prompt(&mut self, message: &str) -> Result<String, String>;
}

pub struct StdioPrompter;

impl Prompter for StdioPrompter {
    fn prompt(&mut self, message: &str) -> Result<String, String> {
        print!("{}", message);
        io::stdout().flush().map_err(|e| e.to_string())?;
        let mut line = String::new();
        io::stdin()
            .read_line(&mut line)
            .map_err(|e| format!("Gagal membaca input pengguna: {}", e))?;
        Ok(line.trim().to_string())
    }
}

pub fn build_plan<P: Prompter>(
    media: &MediaInfo,
    cfg: &EncodeConfig,
    is_interlaced: bool,
    logical_cores: usize,
    prompter: &mut P,
) -> Result<EncodePlan, String> {
    let video_stream = media
        .video_streams
        .first()
        .ok_or_else(|| "File input tidak memiliki stream video.".to_string())?;

    if cfg.remux && cfg.format == OutputFormat::Mp4 {
        return Err("Mode --remux tidak kompatibel dengan MP4 Burn-In subtitle (Burn-In wajib re-encode video).".to_string());
    }

    let mut warnings = Vec::new();
    let video = plan_video(
        video_stream,
        cfg,
        is_interlaced,
        logical_cores,
        &mut warnings,
    );
    let audio_tracks = match cfg.format {
        OutputFormat::Mp4 => plan_mp4_audio(&media.audio_streams, cfg, prompter, &mut warnings)?,
        OutputFormat::Mkv => plan_mkv_audio(&media.audio_streams, cfg, prompter, &mut warnings)?,
    };
    let subtitle = match cfg.format {
        OutputFormat::Mp4 => {
            plan_mp4_subtitle(&media.subtitle_streams, cfg, prompter, &mut warnings)?
        }
        OutputFormat::Mkv => plan_mkv_subtitles(&media.subtitle_streams, &mut warnings),
    };

    Ok(EncodePlan {
        format: cfg.format,
        video,
        audio_tracks,
        subtitle,
        copy_attachments: cfg.format == OutputFormat::Mkv && media.attachment_count > 0,
        copy_chapters: media.chapter_count > 0,
        warnings,
    })
}

fn plan_video(
    v: &VideoStream,
    cfg: &EncodeConfig,
    is_interlaced: bool,
    logical_cores: usize,
    warnings: &mut Vec<String>,
) -> VideoPlan {
    let remux_copy = cfg.remux && cfg.format == OutputFormat::Mkv;
    let needs_downscale_1080p = !cfg.keep_res && (v.width > 1920 || v.height > 1080);

    let target_fps = if remux_copy {
        None
    } else if let Some(fps) = parse_fps_ratio(&v.r_frame_rate) {
        if (23.90..=24.05).contains(&fps) {
            Some("24000/1001".to_string())
        } else {
            None
        }
    } else {
        None
    };

    let tune = match cfg.content {
        ContentKind::Anime | ContentKind::Movie => "animation",
        ContentKind::LiveMovie => "film",
    };

    let mut params = match cfg.video_codec {
        VideoCodec::H264 => {
            let (threads, lookahead) = match cfg.memory_profile {
                MemoryProfile::Balanced => (logical_cores.clamp(2, 8), 20u32),
                MemoryProfile::LowRam => (logical_cores.saturating_sub(2).clamp(2, 6), 16u32),
                MemoryProfile::MaxSpeed => (0usize, 20u32),
            };
            let aq_strength = match cfg.content {
                ContentKind::Anime | ContentKind::Movie => "0.7",
                ContentKind::LiveMovie => "0.9",
            };
            let mut p = vec![
                "aq-mode=2".to_string(),
                format!("aq-strength={}", aq_strength),
                format!("rc-lookahead={}", lookahead),
            ];
            if threads > 0 {
                p.push(format!("threads={}", threads));
            }
            p
        }
        VideoCodec::H265_10Bit => {
            let (pools, lookahead, frame_threads) = match cfg.memory_profile {
                MemoryProfile::Balanced => (logical_cores.clamp(2, 8), 15u32, 0u32),
                MemoryProfile::LowRam => (logical_cores.saturating_sub(2).clamp(2, 6), 12u32, 2u32),
                MemoryProfile::MaxSpeed => (0usize, 15u32, 0u32),
            };
            let aq_strength = match cfg.content {
                ContentKind::Anime | ContentKind::Movie => "0.6",
                ContentKind::LiveMovie => "0.8",
            };
            let mut p = vec![
                "aq-mode=2".to_string(),
                format!("aq-strength={}", aq_strength),
                "no-sao=1".to_string(),
                format!("rc-lookahead={}", lookahead),
                "bframes=4".to_string(),
                "ref=2".to_string(),
                "max-merge=1".to_string(),
            ];
            if frame_threads > 0 {
                p.push(format!("frame-threads={}", frame_threads));
            }
            if pools > 0 {
                p.push(format!("pools={}", pools));
            }
            p
        }
    };
    let _ = &mut params;

    let is_hdr = v.color_primaries.eq_ignore_ascii_case("bt2020")
        || v.color_trc.eq_ignore_ascii_case("smpte2084")
        || v.color_trc.eq_ignore_ascii_case("arib-std-b67");
    if is_hdr && !remux_copy && cfg.video_codec == VideoCodec::H264 {
        warnings.push(
            "Video sumber terdeteksi HDR (BT.2020); output H.264 8-bit akan men-tag SDR kecuali diremux."
                .to_string(),
        );
    }

    let is_bt601 = v.color_space.contains("170m")
        || v.color_space.contains("470")
        || v.color_primaries.contains("170m");
    let tag_bt709_limited = !remux_copy && !is_hdr && !is_bt601 && v.height >= 720;

    let video_title = match cfg.format {
        OutputFormat::Mkv => Some("JinwooStream".to_string()),
        OutputFormat::Mp4 => None,
    };

    VideoPlan {
        source_stream_index: v.index,
        remux_copy,
        video_codec: cfg.video_codec,
        width: v.width,
        height: v.height,
        needs_downscale_1080p,
        needs_deinterlace: !remux_copy && is_interlaced,
        target_fps,
        crf: cfg.effective_crf(),
        preset: cfg.preset.clone(),
        tune,
        codec_params: params.join(":"),
        tag_bt709_limited,
        video_title,
    }
}

fn decide_audio_action(a: &AudioStream, cfg: &EncodeConfig) -> AudioAction {
    if !cfg.force_reencode_audio
        && a.codec_name.eq_ignore_ascii_case("aac")
        && a.channels <= 2
        && a.sample_rate > 0
        && a.sample_rate <= 48000
    {
        return AudioAction::Copy;
    }

    if matches!(cfg.content, ContentKind::Movie | ContentKind::LiveMovie)
        && cfg.keep_surround_movie
        && a.channels > 2
        && cfg.format == OutputFormat::Mkv
    {
        return AudioAction::TranscodeAac {
            bitrate_kbps: 384,
            channels: a.channels,
            sample_rate: 48000,
        };
    }

    let target_ch = if a.channels == 1 { 1 } else { 2 };
    AudioAction::TranscodeAac {
        bitrate_kbps: 192,
        channels: target_ch,
        sample_rate: 48000,
    }
}

#[derive(Debug, Clone)]
pub struct GuiSelections {
    pub mp4_audio_pos: Option<usize>,
    pub mp4_sub_pos: Option<usize>,
    /// One bool per audio stream in media.audio_streams whose lang_class is Other(_)
    pub mkv_extra_audio_flags: Vec<(usize, bool)>,
}

impl GuiSelections {
    pub fn from_media(media: &MediaInfo) -> Self {
        let mp4_audio_pos = auto_pick_mp4_audio_pos(&media.audio_streams);
        let mp4_sub_pos = auto_pick_mp4_sub_pos(&media.subtitle_streams);
        let mkv_extra_audio_flags = media
            .audio_streams
            .iter()
            .enumerate()
            .filter(|(_, a)| matches!(a.lang_class, LanguageClass::Other(_)))
            .map(|(pos, _)| (pos, false))
            .collect();
        Self {
            mp4_audio_pos,
            mp4_sub_pos,
            mkv_extra_audio_flags,
        }
    }
}

pub fn auto_pick_mp4_audio_pos(streams: &[AudioStream]) -> Option<usize> {
    let jp_indices: Vec<usize> = streams
        .iter()
        .enumerate()
        .filter(|(_, a)| a.lang_class == LanguageClass::Japanese)
        .map(|(i, _)| i)
        .collect();
    if jp_indices.is_empty() {
        return None;
    }
    jp_indices
        .iter()
        .copied()
        .find(|&i| streams[i].is_default)
        .or(Some(jp_indices[0]))
}

pub fn auto_pick_mp4_sub_pos(streams: &[SubtitleStream]) -> Option<usize> {
    let mut ind_indices: Vec<usize> = streams
        .iter()
        .enumerate()
        .filter(|(_, s)| s.lang_class == LanguageClass::Indonesian)
        .map(|(i, _)| i)
        .collect();
    ind_indices.sort_by_key(|&i| mp4_indonesian_sub_rank(&streams[i]));
    ind_indices.first().copied()
}

pub fn build_plan_direct(
    media: &MediaInfo,
    cfg: &EncodeConfig,
    is_interlaced: bool,
    logical_cores: usize,
    selections: &GuiSelections,
) -> Result<EncodePlan, String> {
    let video_stream = media
        .video_streams
        .first()
        .ok_or_else(|| "File input tidak memiliki stream video.".to_string())?;

    if cfg.remux && cfg.format == OutputFormat::Mp4 {
        return Err("Mode Remux tidak kompatibel dengan MP4 Burn-In subtitle.".to_string());
    }

    let mut warnings = Vec::new();
    let video = plan_video(
        video_stream,
        cfg,
        is_interlaced,
        logical_cores,
        &mut warnings,
    );

    let audio_tracks = match cfg.format {
        OutputFormat::Mp4 => {
            if media.audio_streams.is_empty() {
                return Err("File input tidak memiliki track audio.".to_string());
            }
            let pos = selections
                .mp4_audio_pos
                .ok_or_else(|| "Pilih track audio terlebih dahulu untuk MP4.".to_string())?;
            let chosen = media
                .audio_streams
                .get(pos)
                .ok_or_else(|| "Indeks track audio MP4 tidak valid.".to_string())?;
            if chosen.lang_class != LanguageClass::Japanese {
                warnings.push(format!(
                    "Audio bukan Japanese; memakai track pilihan: {}",
                    format_audio_summary(chosen)
                ));
            }
            vec![make_mp4_audio_track(chosen, cfg)]
        }
        OutputFormat::Mkv => {
            if media.audio_streams.is_empty() {
                return Err("File input tidak memiliki track audio.".to_string());
            }
            let mut ind = Vec::new();
            let mut jpn = Vec::new();
            let mut eng = Vec::new();
            let mut confirmed_others = Vec::new();
            let mut skipped_others = 0usize;

            for (pos, a) in media.audio_streams.iter().enumerate() {
                match a.lang_class {
                    LanguageClass::Indonesian => ind.push(a),
                    LanguageClass::Japanese => jpn.push(a),
                    LanguageClass::English => eng.push(a),
                    LanguageClass::Other(_) => {
                        let include = selections
                            .mkv_extra_audio_flags
                            .iter()
                            .find(|&&(p, _)| p == pos)
                            .map(|&(_, flag)| flag)
                            .unwrap_or(false);
                        if include {
                            confirmed_others.push(a);
                        } else {
                            skipped_others += 1;
                        }
                    }
                }
            }
            if skipped_others > 0 {
                warnings.push(format!(
                    "{} track audio non-(ID/JP/EN) tidak diikutsertakan sesuai pilihan.",
                    skipped_others
                ));
            }
            finalize_mkv_audio_tracks(ind, jpn, eng, confirmed_others, cfg)?
        }
    };

    let subtitle = match cfg.format {
        OutputFormat::Mp4 => {
            if media.subtitle_streams.is_empty() {
                return Err("MP4 wajib Burn-In subtitle, tetapi file tidak memiliki subtitle.".to_string());
            }
            let pos = selections
                .mp4_sub_pos
                .ok_or_else(|| "Pilih track subtitle untuk Burn-In MP4.".to_string())?;
            let chosen = media
                .subtitle_streams
                .get(pos)
                .ok_or_else(|| "Indeks track subtitle MP4 tidak valid.".to_string())?;
            if chosen.lang_class != LanguageClass::Indonesian {
                warnings.push(format!(
                    "Subtitle bukan Bahasa Indonesia; mem-burn track pilihan: {}",
                    format_sub_summary(chosen)
                ));
            }
            make_burnin_sub(chosen)?
        }
        OutputFormat::Mkv => plan_mkv_subtitles(&media.subtitle_streams, &mut warnings),
    };

    Ok(EncodePlan {
        format: cfg.format,
        video,
        audio_tracks,
        subtitle,
        copy_attachments: cfg.format == OutputFormat::Mkv && media.attachment_count > 0,
        copy_chapters: media.chapter_count > 0,
        warnings,
    })
}

pub fn format_audio_summary(a: &AudioStream) -> String {
    let lang = a.language.as_deref().unwrap_or("und");
    let title = a.title.as_deref().unwrap_or("-");
    format!(
        "#{} [{}] \"{}\" ({}, {} ch, {} Hz)",
        a.index, lang, title, a.codec_name, a.channels, a.sample_rate
    )
}

fn plan_mp4_audio<P: Prompter>(
    streams: &[AudioStream],
    cfg: &EncodeConfig,
    prompter: &mut P,
    warnings: &mut Vec<String>,
) -> Result<Vec<PlannedAudioTrack>, String> {
    if streams.is_empty() {
        return Err("File input tidak memiliki track audio.".to_string());
    }

    let jp_tracks: Vec<&AudioStream> = streams
        .iter()
        .filter(|a| a.lang_class == LanguageClass::Japanese)
        .collect();

    let chosen: &AudioStream = if !jp_tracks.is_empty() {
        jp_tracks
            .iter()
            .copied()
            .find(|a| a.is_default)
            .unwrap_or(jp_tracks[0])
    } else {
        if cfg.non_interactive {
            return Err(
                "MP4 wajib audio Japanese, tetapi track Japanese tidak ditemukan.".to_string(),
            );
        }
        println!("\n[!] Audio Japanese tidak ditemukan pada file ini (MP4 wajib Japanese).");
        println!("    Track audio yang tersedia:");
        for (i, a) in streams.iter().enumerate() {
            println!("    [{}] {}", i + 1, format_audio_summary(a));
        }
        let ans = prompter
            .prompt("Pilih nomor track audio untuk dipakai, atau 's' untuk skip file [1]: ")?;
        if ans.eq_ignore_ascii_case("s") {
            return Err("Dilewati oleh pengguna (audio Japanese tidak ada).".to_string());
        }
        let pick = if ans.is_empty() {
            1usize
        } else {
            ans.parse::<usize>()
                .map_err(|_| "Pilihan track audio tidak valid.".to_string())?
        };
        if pick == 0 || pick > streams.len() {
            return Err("Nomor track audio di luar jangkauan.".to_string());
        }
        warnings.push(format!(
            "Audio Japanese tidak ditemukan; memakai track fallback: {}",
            format_audio_summary(&streams[pick - 1])
        ));
        &streams[pick - 1]
    };

    Ok(vec![make_mp4_audio_track(chosen, cfg)])
}

fn make_mp4_audio_track(chosen: &AudioStream, cfg: &EncodeConfig) -> PlannedAudioTrack {
    let title = if chosen.lang_class == LanguageClass::Japanese {
        "Japanese".to_string()
    } else {
        chosen
            .title
            .clone()
            .unwrap_or_else(|| chosen.lang_class.display_code().to_string())
    };
    let lang_code = if chosen.lang_class == LanguageClass::Japanese {
        "jpn".to_string()
    } else {
        chosen.language.clone().unwrap_or_else(|| "und".to_string())
    };

    PlannedAudioTrack {
        source_stream_index: chosen.index,
        lang_code,
        title,
        action: decide_audio_action(chosen, cfg),
        is_default: true,
    }
}

fn plan_mkv_audio<P: Prompter>(
    streams: &[AudioStream],
    cfg: &EncodeConfig,
    prompter: &mut P,
    warnings: &mut Vec<String>,
) -> Result<Vec<PlannedAudioTrack>, String> {
    if streams.is_empty() {
        return Err("File input tidak memiliki track audio.".to_string());
    }

    let mut ind = Vec::new();
    let mut jpn = Vec::new();
    let mut eng = Vec::new();
    let mut others = Vec::new();

    for a in streams {
        match a.lang_class {
            LanguageClass::Indonesian => ind.push(a),
            LanguageClass::Japanese => jpn.push(a),
            LanguageClass::English => eng.push(a),
            LanguageClass::Other(_) => others.push(a),
        }
    }

    let mut confirmed_others: Vec<&AudioStream> = Vec::new();
    if !others.is_empty() {
        match cfg.extra_audio_policy {
            ExtraAudioPolicy::Include => {
                confirmed_others.extend(others.iter().copied());
            }
            ExtraAudioPolicy::Exclude => {
                warnings.push(format!(
                    "{} track audio non-(ID/JP/EN) dibuang sesuai policy --extra-audio exclude.",
                    others.len()
                ));
            }
            ExtraAudioPolicy::Ask => {
                if cfg.non_interactive {
                    return Err(format!(
                        "Ditemukan {} track audio selain Indonesian/Japanese/English pada mode non-interactive. Gunakan --extra-audio include|exclude.",
                        others.len()
                    ));
                }
                println!("\n[?] Ditemukan audio selain Indonesian / Japanese / English:");
                for (i, a) in others.iter().enumerate() {
                    println!("    [{}] {}", i + 1, format_audio_summary(a));
                }
                let ans = prompter.prompt(
                    "Ikutsertakan ke proses encode? [y = ikutkan semua / n = buang semua / p = pilih satu-satu] (default: n): ",
                )?;
                let ans_l = ans.to_ascii_lowercase();
                if ans_l == "y" || ans_l == "yes" {
                    confirmed_others.extend(others.iter().copied());
                } else if ans_l == "p" || ans_l == "pilih" {
                    for a in &others {
                        let msg = format!("    Ikutsertakan {} ? [y/N]: ", format_audio_summary(a));
                        let sub_ans = prompter.prompt(&msg)?;
                        if sub_ans.eq_ignore_ascii_case("y") || sub_ans.eq_ignore_ascii_case("yes")
                        {
                            confirmed_others.push(*a);
                        }
                    }
                } else {
                    warnings.push(format!(
                        "{} track audio non-(ID/JP/EN) tidak diikutsertakan sesuai konfirmasi.",
                        others.len()
                    ));
                }
            }
        }
    }

    finalize_mkv_audio_tracks(ind, jpn, eng, confirmed_others, cfg)
}

fn finalize_mkv_audio_tracks(
    ind: Vec<&AudioStream>,
    jpn: Vec<&AudioStream>,
    eng: Vec<&AudioStream>,
    confirmed_others: Vec<&AudioStream>,
    cfg: &EncodeConfig,
) -> Result<Vec<PlannedAudioTrack>, String> {
    let mut ordered: Vec<&AudioStream> = Vec::new();
    ordered.extend(ind);
    ordered.extend(jpn);
    ordered.extend(eng);
    ordered.extend(confirmed_others);

    if ordered.is_empty() {
        return Err("Tidak ada track audio yang tersisa untuk diproses ke MKV.".to_string());
    }

    let mut planned = Vec::with_capacity(ordered.len());
    for (pos, a) in ordered.into_iter().enumerate() {
        let lang_code = match &a.lang_class {
            LanguageClass::Indonesian => "ind".to_string(),
            LanguageClass::Japanese => "jpn".to_string(),
            LanguageClass::English => "eng".to_string(),
            LanguageClass::Other(code) => code.clone(),
        };
        let title = match &a.lang_class {
            LanguageClass::Indonesian | LanguageClass::Japanese | LanguageClass::English => {
                let std_name = a.lang_class.standard_title().unwrap_or("Audio");
                normalize_standard_audio_title(a.title.as_deref(), std_name)
            }
            LanguageClass::Other(_) => a
                .title
                .clone()
                .unwrap_or_else(|| lang_code.to_ascii_uppercase()),
        };

        planned.push(PlannedAudioTrack {
            source_stream_index: a.index,
            lang_code,
            title,
            action: decide_audio_action(a, cfg),
            is_default: pos == 0,
        });
    }

    Ok(planned)
}

fn normalize_standard_audio_title(orig: Option<&str>, standard: &str) -> String {
    match orig {
        Some(t) => {
            let lower = t.to_ascii_lowercase();
            if lower.contains("commentary") || lower.contains("komentar") {
                t.to_string()
            } else {
                standard.to_string()
            }
        }
        None => standard.to_string(),
    }
}

fn title_contains_any(title: Option<&str>, needles: &[&str]) -> bool {
    let Some(t) = title else {
        return false;
    };
    let lower = t.to_ascii_lowercase();
    needles.iter().any(|n| lower.contains(n))
}

pub fn format_sub_summary(s: &SubtitleStream) -> String {
    let lang = s.language.as_deref().unwrap_or("und");
    let title = s.title.as_deref().unwrap_or("-");
    let mut flags = Vec::new();
    if s.is_default {
        flags.push("default");
    }
    if s.is_forced {
        flags.push("forced");
    }
    let flag_str = if flags.is_empty() {
        String::new()
    } else {
        format!(" [{}]", flags.join(","))
    };
    format!(
        "#{} [{}] \"{}\" ({}){}",
        s.index, lang, title, s.codec_name, flag_str
    )
}

fn mp4_indonesian_sub_rank(s: &SubtitleStream) -> u8 {
    let forced_like =
        s.is_forced || title_contains_any(s.title.as_deref(), &["forced", "sign", "song", "ts"]);
    let dubtitle_like = title_contains_any(s.title.as_deref(), &["dubtitle", "dub"]);
    if !forced_like && !dubtitle_like {
        0 // Full dialogue Bahasa Indonesia (best for MP4 with Japanese audio)
    } else if !forced_like && dubtitle_like {
        1
    } else {
        2
    }
}

fn plan_mp4_subtitle<P: Prompter>(
    streams: &[SubtitleStream],
    cfg: &EncodeConfig,
    prompter: &mut P,
    warnings: &mut Vec<String>,
) -> Result<SubtitlePlan, String> {
    if streams.is_empty() {
        return Err(
            "MP4 wajib burn-in Bahasa Indonesia, tetapi file tidak memiliki track subtitle."
                .to_string(),
        );
    }

    let mut ind_subs: Vec<&SubtitleStream> = streams
        .iter()
        .filter(|s| s.lang_class == LanguageClass::Indonesian)
        .collect();
    ind_subs.sort_by_key(|s| mp4_indonesian_sub_rank(s));

    let chosen: &SubtitleStream = if !ind_subs.is_empty() {
        let best_rank = mp4_indonesian_sub_rank(ind_subs[0]);
        let best_candidates: Vec<&SubtitleStream> = ind_subs
            .iter()
            .copied()
            .filter(|s| mp4_indonesian_sub_rank(s) == best_rank)
            .collect();

        if best_rank > 0 {
            warnings.push(format!(
                "Subtitle full Bahasa Indonesia (non-Forced/non-Dubtitle) tidak ditemukan; kandidat terbaik: {}",
                format_sub_summary(best_candidates[0])
            ));
        }

        if best_candidates.len() > 1 && !cfg.non_interactive {
            println!(
                "\n[?] Ditemukan beberapa kandidat subtitle Bahasa Indonesia untuk Burn-In MP4:"
            );
            for (i, s) in best_candidates.iter().enumerate() {
                println!("    [{}] {}", i + 1, format_sub_summary(s));
            }
            let ans = prompter.prompt("Pilih nomor subtitle untuk Burn-In [1]: ")?;
            let pick = if ans.is_empty() {
                1usize
            } else {
                ans.parse::<usize>()
                    .map_err(|_| "Pilihan subtitle tidak valid.".to_string())?
            };
            if pick == 0 || pick > best_candidates.len() {
                return Err("Nomor track subtitle di luar jangkauan.".to_string());
            }
            best_candidates[pick - 1]
        } else {
            best_candidates[0]
        }
    } else {
        if cfg.non_interactive {
            return Err("MP4 wajib Burn-In Bahasa Indonesia, tetapi subtitle Bahasa Indonesia tidak ditemukan.".to_string());
        }
        println!("\n[!] Subtitle Bahasa Indonesia tidak ditemukan pada file ini.");
        println!("    Track subtitle yang tersedia:");
        for (i, s) in streams.iter().enumerate() {
            println!("    [{}] {}", i + 1, format_sub_summary(s));
        }
        let ans = prompter
            .prompt("Pilih nomor subtitle untuk di-Burn-In, atau 's' untuk skip file [s]: ")?;
        if ans.is_empty() || ans.eq_ignore_ascii_case("s") {
            return Err(
                "Dilewati oleh pengguna (subtitle Bahasa Indonesia tidak ditemukan).".to_string(),
            );
        }
        let pick = ans
            .parse::<usize>()
            .map_err(|_| "Pilihan subtitle tidak valid.".to_string())?;
        if pick == 0 || pick > streams.len() {
            return Err("Nomor track subtitle di luar jangkauan.".to_string());
        }
        warnings.push(format!(
            "Subtitle Bahasa Indonesia tidak ditemukan; mem-burn track: {}",
            format_sub_summary(&streams[pick - 1])
        ));
        &streams[pick - 1]
    };

    make_burnin_sub(chosen)
}

fn make_burnin_sub(chosen: &SubtitleStream) -> Result<SubtitlePlan, String> {
    let kind = if chosen.is_text_based {
        let needs_srt_styling = !matches!(
            chosen.codec_name.to_ascii_lowercase().as_str(),
            "ass" | "ssa"
        );
        BurnInKind::LibAss { needs_srt_styling }
    } else if chosen.is_image_based {
        BurnInKind::ImageOverlay
    } else {
        return Err(format!(
            "Codec subtitle '{}' belum didukung untuk Burn-In MP4.",
            chosen.codec_name
        ));
    };

    Ok(SubtitlePlan::BurnIn {
        source_stream_index: chosen.index,
        codec_name: chosen.codec_name.clone(),
        title: chosen
            .title
            .clone()
            .unwrap_or_else(|| "Bahasa Indonesia".to_string()),
        kind,
    })
}

fn plan_mkv_subtitles(streams: &[SubtitleStream], warnings: &mut Vec<String>) -> SubtitlePlan {
    if streams.is_empty() {
        warnings.push("File input tidak memiliki track subtitle.".to_string());
        return SubtitlePlan::None;
    }

    // Rule:
    // 1. Default to Indonesian subtitle whose track name contains "Dubtitle" (if present).
    // 2. Otherwise default to Indonesian / Bahasa Indonesia subtitle (prefer non-forced full sub).
    // 3. All subtitles (Indonesian + non-Indonesian) are preserved.
    let default_pos = pick_mkv_default_subtitle(streams);
    if default_pos.is_none() {
        warnings.push(
            "Subtitle Bahasa Indonesia / Dubtitle tidak ditemukan; semua subtitle tetap disalin tanpa default baru."
                .to_string(),
        );
    }

    let tracks = streams
        .iter()
        .enumerate()
        .map(|(pos, s)| {
            let set_lang_ind = s.lang_class == LanguageClass::Indonesian
                && matches!(
                    s.language.as_deref(),
                    None | Some("") | Some("und") | Some("unk")
                );
            PlannedMkvSubtitle {
                source_stream_index: s.index,
                title: s.title.clone(),
                is_default: default_pos == Some(pos),
                is_forced: s.is_forced,
                set_lang_ind,
            }
        })
        .collect();

    SubtitlePlan::CopyAll {
        tracks,
        default_output_pos: default_pos,
    }
}

pub fn pick_mkv_default_subtitle(streams: &[SubtitleStream]) -> Option<usize> {
    // Priority 1: Indonesian subtitle with "Dubtitle" in track name
    if let Some(pos) = streams.iter().position(|s| {
        s.lang_class == LanguageClass::Indonesian
            && title_contains_any(s.title.as_deref(), &["dubtitle"])
    }) {
        return Some(pos);
    }

    // Priority 1b: Track whose title explicitly says "Dubtitle" and has Indonesian/undetermined language
    if let Some(pos) = streams.iter().position(|s| {
        matches!(
            s.lang_class,
            LanguageClass::Indonesian | LanguageClass::Other(_)
        ) && matches!(
            s.language.as_deref(),
            None | Some("") | Some("und") | Some("ind") | Some("id")
        ) && title_contains_any(s.title.as_deref(), &["dubtitle"])
    }) {
        return Some(pos);
    }

    // Priority 2: Full Indonesian / Bahasa Indonesia subtitle (not forced)
    if let Some(pos) = streams.iter().position(|s| {
        s.lang_class == LanguageClass::Indonesian
            && !s.is_forced
            && !title_contains_any(s.title.as_deref(), &["forced", "sign", "song"])
    }) {
        return Some(pos);
    }

    // Priority 3: Any Indonesian subtitle
    streams
        .iter()
        .position(|s| s.lang_class == LanguageClass::Indonesian)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct MockPrompter {
        answers: Vec<String>,
        prompts_seen: Vec<String>,
    }

    impl MockPrompter {
        fn new(answers: Vec<&str>) -> Self {
            Self {
                answers: answers.into_iter().rev().map(|s| s.to_string()).collect(),
                prompts_seen: Vec::new(),
            }
        }
    }

    impl Prompter for MockPrompter {
        fn prompt(&mut self, message: &str) -> Result<String, String> {
            self.prompts_seen.push(message.to_string());
            Ok(self.answers.pop().unwrap_or_default())
        }
    }

    fn dummy_video() -> VideoStream {
        VideoStream {
            index: 0,
            codec_name: "h264".into(),
            width: 1920,
            height: 1080,
            r_frame_rate: "24000/1001".into(),
            pix_fmt: "yuv420p".into(),
            field_order: "progressive".into(),
            color_space: "bt709".into(),
            color_primaries: "bt709".into(),
            color_trc: "bt709".into(),
            color_range: "tv".into(),
        }
    }

    fn make_audio(index: usize, order: usize, lang: &str, title: &str) -> AudioStream {
        AudioStream {
            index,
            codec_name: "aac".into(),
            channels: 2,
            sample_rate: 48000,
            bit_rate: Some(192000),
            language: Some(lang.into()),
            title: Some(title.into()),
            lang_class: crate::probe::classify_language(Some(lang), Some(title)),
            is_default: order == 0,
        }
    }

    fn make_sub(
        index: usize,
        _order: usize,
        lang: &str,
        title: &str,
        forced: bool,
    ) -> SubtitleStream {
        SubtitleStream {
            index,
            codec_name: "ass".into(),
            language: Some(lang.into()),
            title: Some(title.into()),
            lang_class: crate::probe::classify_language(Some(lang), Some(title)),
            is_default: false,
            is_forced: forced,
            is_text_based: true,
            is_image_based: false,
        }
    }

    fn base_config(format: OutputFormat) -> EncodeConfig {
        EncodeConfig {
            format,
            content: ContentKind::Anime,
            video_codec: VideoCodec::H264,
            crf: None,
            preset: "faster".into(),
            memory_profile: MemoryProfile::Balanced,
            remux: false,
            keep_res: false,
            force_reencode_audio: false,
            keep_surround_movie: false,
            extra_audio_policy: ExtraAudioPolicy::Ask,
            non_interactive: false,
            dry_run: false,
            ffmpeg_dir: None,
        }
    }

    #[test]
    fn mp4_picks_japanese_audio_and_full_indonesian_burnin() {
        let media = MediaInfo {
            duration_secs: 1540.0,
            size_bytes: 500_000_000,
            format_name: "matroska,webm".into(),
            video_streams: vec![dummy_video()],
            audio_streams: vec![
                make_audio(1, 0, "ind", "Bahasa Indonesia"),
                make_audio(2, 1, "jpn", "Japanese"),
                make_audio(3, 2, "eng", "English"),
            ],
            subtitle_streams: vec![
                make_sub(4, 0, "ind", "Forced", true),
                make_sub(5, 1, "ind", "Dubtitle", false),
                make_sub(6, 2, "ind", "Bahasa Indonesia", false),
                make_sub(7, 3, "eng", "English", false),
            ],
            attachment_count: 3,
            chapter_count: 4,
        };
        let mut p = MockPrompter::new(vec![]);
        let plan = build_plan(&media, &base_config(OutputFormat::Mp4), false, 8, &mut p).unwrap();
        assert_eq!(plan.audio_tracks.len(), 1);
        assert_eq!(plan.audio_tracks[0].source_stream_index, 2);
        assert_eq!(plan.audio_tracks[0].action, AudioAction::Copy);
        match plan.subtitle {
            SubtitlePlan::BurnIn {
                source_stream_index,
                ..
            } => assert_eq!(source_stream_index, 6),
            _ => panic!("expected BurnIn"),
        }
    }

    #[test]
    fn mkv_orders_audio_id_jp_en_and_asks_for_extra_audio() {
        let media = MediaInfo {
            duration_secs: 1540.0,
            size_bytes: 500_000_000,
            format_name: "matroska,webm".into(),
            video_streams: vec![dummy_video()],
            audio_streams: vec![
                make_audio(1, 0, "eng", "English"),
                make_audio(2, 1, "kor", "Korean"),
                make_audio(3, 2, "jpn", "Japanese"),
                make_audio(4, 3, "ind", "Indonesian"),
            ],
            subtitle_streams: vec![
                make_sub(5, 0, "ind", "Bahasa Indonesia", false),
                make_sub(6, 1, "ind", "Forced", true),
                make_sub(7, 2, "ind", "Dubtitle", false),
                make_sub(8, 3, "ara", "Arabic", false),
                make_sub(9, 4, "eng", "English", false),
            ],
            attachment_count: 2,
            chapter_count: 4,
        };

        // Exclude Korean
        let mut p_no = MockPrompter::new(vec!["n"]);
        let plan_no =
            build_plan(&media, &base_config(OutputFormat::Mkv), false, 8, &mut p_no).unwrap();
        assert_eq!(p_no.prompts_seen.len(), 1);
        let ids: Vec<usize> = plan_no
            .audio_tracks
            .iter()
            .map(|a| a.source_stream_index)
            .collect();
        assert_eq!(ids, vec![4, 3, 1]); // ID -> JP -> EN
        assert!(plan_no.audio_tracks[0].is_default);
        assert!(!plan_no.audio_tracks[1].is_default);

        // Include Korean
        let mut p_yes = MockPrompter::new(vec!["y"]);
        let plan_yes = build_plan(
            &media,
            &base_config(OutputFormat::Mkv),
            false,
            8,
            &mut p_yes,
        )
        .unwrap();
        let ids_yes: Vec<usize> = plan_yes
            .audio_tracks
            .iter()
            .map(|a| a.source_stream_index)
            .collect();
        assert_eq!(ids_yes, vec![4, 3, 1, 2]); // ID -> JP -> EN -> KOR

        // Subtitle: keeps all 5 subs, default on Dubtitle (pos 2)
        match plan_yes.subtitle {
            SubtitlePlan::CopyAll {
                tracks,
                default_output_pos,
            } => {
                assert_eq!(tracks.len(), 5);
                assert_eq!(default_output_pos, Some(2));
                assert!(tracks[2].is_default);
                assert!(!tracks[0].is_default);
            }
            _ => panic!("expected CopyAll"),
        }
    }

    #[test]
    fn mkv_defaults_to_indonesian_when_no_dubtitle_exists() {
        let subs = vec![
            make_sub(1, 0, "eng", "English", false),
            make_sub(2, 1, "ind", "Forced", true),
            make_sub(3, 2, "ind", "Bahasa Indonesia", false),
        ];
        assert_eq!(pick_mkv_default_subtitle(&subs), Some(2));
    }

    #[test]
    fn anime_movie_templates_use_animation_tune() {
        let m = MediaInfo {
            duration_secs: 5400.0,
            size_bytes: 2_000_000_000,
            format_name: "matroska,webm".into(),
            video_streams: vec![dummy_video()],
            audio_streams: vec![make_audio(1, 0, "jpn", "Japanese")],
            subtitle_streams: vec![make_sub(2, 0, "ind", "Bahasa Indonesia", false)],
            attachment_count: 0,
            chapter_count: 0,
        };
        let sel = GuiSelections::from_media(&m);
        for tpl in [PresetTemplate::AnimeMovieMp4, PresetTemplate::AnimeMovieMkv] {
            let cfg = tpl.to_config(None, None, MemoryProfile::Balanced, false);
            let plan = build_plan_direct(&m, &cfg, false, 8, &sel).unwrap();
            assert_eq!(plan.video.tune, "animation");
            assert!(plan.video.codec_params.contains("aq-strength=0.7"));
            if tpl.format() == OutputFormat::Mkv {
                assert_eq!(plan.video.video_title.as_deref(), Some("JinwooStream"));
            } else {
                assert_eq!(plan.video.video_title, None);
            }
        }

        for tpl in [PresetTemplate::AnimeMp4H265, PresetTemplate::AnimeMkvH265] {
            let cfg = tpl.to_config(None, None, MemoryProfile::Balanced, false);
            let plan = build_plan_direct(&m, &cfg, false, 8, &sel).unwrap();
            assert_eq!(plan.video.video_codec, VideoCodec::H265_10Bit);
            assert_eq!(plan.video.preset, "superfast");
            assert!(plan.video.codec_params.contains("no-sao=1"));
            assert!(plan.video.codec_params.contains("max-merge=1"));
            if tpl.format() == OutputFormat::Mkv {
                assert_eq!(plan.video.video_title.as_deref(), Some("JinwooStream"));
            } else {
                assert_eq!(plan.video.video_title, None);
            }
        }

        let remux_cfg = PresetTemplate::AnimeMkvRemux.to_config(None, None, MemoryProfile::Balanced, false);
        let remux_plan = build_plan_direct(&m, &remux_cfg, false, 8, &sel).unwrap();
        assert_eq!(remux_plan.video.video_title.as_deref(), Some("JinwooStream"));
    }
}
