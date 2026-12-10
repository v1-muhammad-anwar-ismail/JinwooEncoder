use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use eframe::egui;

use crate::cli::{collect_video_files, resolve_single_output};
use crate::logo;
use crate::planner::{
    AudioAction, EncodeConfig, GuiSelections, MemoryProfile, OutputFormat, PresetTemplate,
    SubtitlePlan, build_plan_direct, format_audio_summary, format_sub_summary,
};

const TEMPLATE_COUNT: usize = PresetTemplate::ALL.len();
const WHEN_DONE_DELAY_SECS: u64 = 15;
use crate::probe::{LanguageClass, MediaInfo, detect_interlaced, new_hidden_cmd, probe_media};
use crate::queue::{JobStatus, NewQueueJob, QueueController, QueueJob};
use crate::runner::{ToolPaths, format_bytes, format_duration, locate_tools};
use crate::win_proc::{WhenDoneAction, execute_system_when_done};

const TEXT_WHITE: egui::Color32 = egui::Color32::from_rgb(245, 248, 252);
const TEXT_SOFT: egui::Color32 = egui::Color32::from_rgb(212, 224, 236);
const CYAN_BRIGHT: egui::Color32 = egui::Color32::from_rgb(34, 211, 238);
const CYAN_FILL: egui::Color32 = egui::Color32::from_rgb(14, 116, 144);
const CYAN_BAR: egui::Color32 = egui::Color32::from_rgb(6, 182, 212);
const GREEN_BRIGHT: egui::Color32 = egui::Color32::from_rgb(74, 222, 128);
const GREEN_FILL: egui::Color32 = egui::Color32::from_rgb(22, 163, 74);
const YELLOW_BRIGHT: egui::Color32 = egui::Color32::from_rgb(250, 204, 21);
const YELLOW_FILL: egui::Color32 = egui::Color32::from_rgb(161, 98, 7);
const RED_BRIGHT: egui::Color32 = egui::Color32::from_rgb(248, 113, 113);
const RED_FILL: egui::Color32 = egui::Color32::from_rgb(185, 28, 28);
const SLATE_BTN: egui::Color32 = egui::Color32::from_rgb(44, 52, 66);

#[derive(Clone, Copy)]
enum BannerKind {
    Success,
    Warning,
    Error,
}

#[derive(Clone)]
struct StagedFile {
    input_path: PathBuf,
    output_paths: [PathBuf; TEMPLATE_COUNT],
    media: MediaInfo,
    is_interlaced: bool,
    selections: GuiSelections,
}

enum ProbeTaskState {
    Idle,
    Scanning {
        total: usize,
        done: usize,
    },
    Ready {
        files: Vec<StagedFile>,
        multi_mp4_dir: PathBuf,
        multi_mkv_dir: PathBuf,
        errors: Vec<String>,
        is_editing: bool,
    },
}

pub fn run_gui() -> Result<(), String> {
    let tools = locate_tools(None)?;
    let logical_cores = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(8);

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1180.0, 820.0])
            .with_min_inner_size([900.0, 600.0])
            .with_title("JinwooEncoder")
            .with_icon(Arc::new(logo::window_icon())),
        ..Default::default()
    };

    eframe::run_native(
        "JinwooEncoder",
        options,
        Box::new(move |cc| {
            configure_theme(&cc.egui_ctx);
            let logo_tex = logo::load_toolbar_texture(&cc.egui_ctx);
            let queue = QueueController::spawn(tools.clone());
            queue.set_repaint_ctx(cc.egui_ctx.clone());
            Ok(Box::new(JinwooApp::new(tools, queue, logical_cores, logo_tex)))
        }),
    )
    .map_err(|e| format!("Gagal membuka jendela GUI: {}", e))
}

fn configure_theme(ctx: &egui::Context) {
    let mut visuals = egui::Visuals::dark();
    visuals.window_fill = egui::Color32::from_rgb(16, 20, 28);
    visuals.panel_fill = egui::Color32::from_rgb(16, 20, 28);
    visuals.faint_bg_color = egui::Color32::from_rgb(24, 30, 42);
    visuals.extreme_bg_color = egui::Color32::from_rgb(11, 14, 20);
    visuals.override_text_color = Some(TEXT_WHITE);
    visuals.selection.bg_fill = CYAN_FILL;
    visuals.selection.stroke = egui::Stroke::new(1.5_f32, CYAN_BRIGHT);
    visuals.widgets.inactive.bg_fill = egui::Color32::from_rgb(36, 44, 58);
    visuals.widgets.inactive.fg_stroke = egui::Stroke::new(1.0_f32, TEXT_WHITE);
    visuals.widgets.hovered.bg_fill = egui::Color32::from_rgb(48, 60, 78);
    visuals.widgets.hovered.fg_stroke = egui::Stroke::new(1.2_f32, CYAN_BRIGHT);
    visuals.widgets.active.bg_fill = CYAN_FILL;
    visuals.widgets.active.fg_stroke = egui::Stroke::new(1.5_f32, TEXT_WHITE);
    ctx.set_visuals(visuals);

    ctx.style_mut(|style| {
        style.text_styles.insert(
            egui::TextStyle::Heading,
            egui::FontId::proportional(22.0),
        );
        style
            .text_styles
            .insert(egui::TextStyle::Body, egui::FontId::proportional(15.5));
        style
            .text_styles
            .insert(egui::TextStyle::Button, egui::FontId::proportional(15.0));
        style
            .text_styles
            .insert(egui::TextStyle::Small, egui::FontId::proportional(14.0));
        style.text_styles.insert(
            egui::TextStyle::Monospace,
            egui::FontId::monospace(14.0),
        );
        style.spacing.button_padding = egui::vec2(12.0, 6.0);
        style.spacing.item_spacing = egui::vec2(8.0, 7.0);
        style.spacing.interact_size.y = 30.0;
    });
}

fn colored_button(label: &str, fill: egui::Color32, border: Option<egui::Color32>) -> egui::Button<'_> {
    let mut btn = egui::Button::new(egui::RichText::new(label).color(TEXT_WHITE).strong()).fill(fill);
    if let Some(b) = border {
        btn = btn.stroke(egui::Stroke::new(1.2_f32, b));
    }
    btn
}

fn template_idx(tpl: PresetTemplate) -> usize {
    PresetTemplate::ALL
        .iter()
        .position(|&t| t == tpl)
        .unwrap_or(0)
}

fn default_outputs_for_file(
    input: &Path,
    mp4_dir: &Path,
    mkv_dir: &Path,
    is_single: bool,
) -> [PathBuf; TEMPLATE_COUNT] {
    let base_dir = input.parent().unwrap_or_else(|| Path::new("."));
    let stem = input
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("output");

    let make = |tpl: PresetTemplate| -> PathBuf {
        let dir = if is_single {
            base_dir
        } else {
            match tpl.format() {
                OutputFormat::Mp4 => mp4_dir,
                OutputFormat::Mkv => mkv_dir,
            }
        };
        let suffix = match tpl {
            PresetTemplate::AnimeMp4 => "_SubID",
            PresetTemplate::AnimeMkv => "_Jinwoo",
            PresetTemplate::AnimeMp4H265 => "_x265_SubID",
            PresetTemplate::AnimeMkvH265 => "_x265_Jinwoo",
            PresetTemplate::AnimeMovieMp4 => "_Movie_SubID",
            PresetTemplate::AnimeMovieMkv => "_Movie_Jinwoo",
            PresetTemplate::AnimeMkvRemux => "_Remux",
        };
        let mut p = dir.join(format!("{}{}.{}", stem, suffix, tpl.format().ext()));
        if p == input {
            p = dir.join(format!("{}_Encoded.{}", stem, tpl.format().ext()));
        }
        p
    };

    [
        make(PresetTemplate::ALL[0]),
        make(PresetTemplate::ALL[1]),
        make(PresetTemplate::ALL[2]),
        make(PresetTemplate::ALL[3]),
        make(PresetTemplate::ALL[4]),
        make(PresetTemplate::ALL[5]),
        make(PresetTemplate::ALL[6]),
    ]
}

struct JinwooApp {
    tools: ToolPaths,
    queue: QueueController,
    logical_cores: usize,
    logo_texture: egui::TextureHandle,

    // Multi-template selection (user can check 1 or multiple templates for 1 or batch files!)
    template_checked: [bool; TEMPLATE_COUNT],
    template_crfs: [u8; TEMPLATE_COUNT],
    template_presets: [String; TEMPLATE_COUNT],
    memory_profile: MemoryProfile,
    keep_surround_movie: bool,

    // Background inspection state for newly picked or edited/cloned files
    probe_state: Arc<Mutex<ProbeTaskState>>,
    staging_error: Option<String>,
    show_logs: bool,
    status_banner: Option<(BannerKind, String)>,

    // "When Done" automatic post-queue action (defaults to Do nothing)
    when_done: WhenDoneAction,
    last_seen_done_seq: u64,
    pending_when_done: Option<(WhenDoneAction, Instant)>,
}

impl JinwooApp {
    fn new(
        tools: ToolPaths,
        queue: QueueController,
        logical_cores: usize,
        logo_texture: egui::TextureHandle,
    ) -> Self {
        let mut checked = [false; TEMPLATE_COUNT];
        checked[0] = true;
        let crfs = std::array::from_fn(|i| PresetTemplate::ALL[i].default_crf());
        let presets = std::array::from_fn(|i| PresetTemplate::ALL[i].default_preset().to_string());
        Self {
            tools,
            queue,
            logical_cores,
            logo_texture,
            template_checked: checked,
            template_crfs: crfs,
            template_presets: presets,
            memory_profile: MemoryProfile::Balanced,
            keep_surround_movie: false,
            probe_state: Arc::new(Mutex::new(ProbeTaskState::Idle)),
            staging_error: None,
            show_logs: true,
            status_banner: None,
            when_done: WhenDoneAction::DoNothing,
            last_seen_done_seq: 0,
            pending_when_done: None,
        }
    }

    fn checked_templates(&self) -> Vec<(usize, PresetTemplate)> {
        PresetTemplate::ALL
            .iter()
            .copied()
            .enumerate()
            .filter(|(idx, _)| self.template_checked[*idx])
            .collect()
    }

    fn config_for_template(&self, idx: usize, tpl: PresetTemplate) -> EncodeConfig {
        tpl.to_config(
            Some(self.template_crfs[idx]),
            Some(&self.template_presets[idx]),
            self.memory_profile,
            self.keep_surround_movie,
        )
    }

    fn open_files_dialog(&mut self, ctx: &egui::Context) {
        let picked = rfd::FileDialog::new()
            .set_title("Pilih File Video Anime")
            .add_filter(
                "Video Files",
                &["mkv", "mp4", "m4v", "mov", "ts", "avi", "webm"],
            )
            .pick_files();
        if let Some(paths) = picked {
            if !paths.is_empty() {
                self.start_probe_paths(paths, ctx.clone());
            }
        }
    }

    fn open_folder_dialog(&mut self, ctx: &egui::Context) {
        let picked = rfd::FileDialog::new()
            .set_title("Pilih Folder Berisi Video Anime")
            .pick_folder();
        if let Some(folder) = picked {
            match collect_video_files(&folder, false) {
                Ok(paths) if !paths.is_empty() => {
                    self.start_probe_paths(paths, ctx.clone());
                }
                Ok(_) => {
                    self.status_banner = Some((
                        BannerKind::Warning,
                        format!("Tidak ditemukan file video di folder '{}'.", folder.display()),
                    ));
                }
                Err(e) => {
                    self.status_banner = Some((BannerKind::Error, e));
                }
            }
        }
    }

    fn start_probe_paths(&mut self, paths: Vec<PathBuf>, ctx: egui::Context) {
        self.staging_error = None;
        self.status_banner = None;
        let total = paths.len();
        {
            let mut guard = self.probe_state.lock().expect("probe lock");
            *guard = ProbeTaskState::Scanning { total, done: 0 };
        }

        let tools = self.tools.clone();
        let probe_state = Arc::clone(&self.probe_state);

        thread::spawn(move || {
            let mut staged = Vec::with_capacity(paths.len());
            let mut errors = Vec::new();
            let first_parent = paths
                .first()
                .and_then(|p| p.parent())
                .unwrap_or_else(|| Path::new("."))
                .to_path_buf();
            let multi_mp4_dir = default_batch_folder(&first_parent, OutputFormat::Mp4);
            let multi_mkv_dir = default_batch_folder(&first_parent, OutputFormat::Mkv);
            let is_single = paths.len() == 1;

            for (idx, path) in paths.iter().enumerate() {
                match probe_media(&tools.ffprobe, path) {
                    Ok(media) => {
                        let is_interlaced = media
                            .video_streams
                            .first()
                            .map(|v| detect_interlaced(&tools.ffmpeg, path, v, media.duration_secs))
                            .unwrap_or(false);
                        let selections = GuiSelections::from_media(&media);
                        let mut output_paths =
                            default_outputs_for_file(path, &multi_mp4_dir, &multi_mkv_dir, is_single);
                        if is_single {
                            if let Ok(p0) = resolve_single_output(path, None, OutputFormat::Mp4) {
                                output_paths[0] = p0;
                            }
                            if let Ok(p1) = resolve_single_output(path, None, OutputFormat::Mkv) {
                                output_paths[1] = p1;
                            }
                        }
                        staged.push(StagedFile {
                            input_path: path.clone(),
                            output_paths,
                            media,
                            is_interlaced,
                            selections,
                        });
                    }
                    Err(e) => {
                        errors.push(format!("{}: {}", path.display(), e));
                    }
                }
                if let Ok(mut guard) = probe_state.lock() {
                    if let ProbeTaskState::Scanning { done, .. } = &mut *guard {
                        *done = idx + 1;
                    }
                }
                ctx.request_repaint();
            }

            if let Ok(mut guard) = probe_state.lock() {
                *guard = ProbeTaskState::Ready {
                    files: staged,
                    multi_mp4_dir,
                    multi_mkv_dir,
                    errors,
                    is_editing: false,
                };
            }
            ctx.request_repaint();
        });
    }

    fn open_job_in_staging(&mut self, job_id: u64, is_edit: bool) {
        {
            let guard = self.probe_state.lock().expect("probe lock");
            if !matches!(&*guard, ProbeTaskState::Idle) {
                self.status_banner = Some((
                    BannerKind::Warning,
                    "Tutup atau tambahkan dulu file di panel Setup sebelum mengedit atau menduplikat item lain.".into(),
                ));
                return;
            }
        }

        let res = if is_edit {
            self.queue.take_for_edit(job_id)
        } else {
            self.queue.clone_for_other_output(job_id)
        };

        match res {
            Ok(job) => {
                let target_tpl = if is_edit {
                    job.template
                } else {
                    match job.template {
                        PresetTemplate::AnimeMp4 => PresetTemplate::AnimeMkv,
                        PresetTemplate::AnimeMkv => PresetTemplate::AnimeMp4,
                        PresetTemplate::AnimeMp4H265 => PresetTemplate::AnimeMkvH265,
                        PresetTemplate::AnimeMkvH265 => PresetTemplate::AnimeMp4H265,
                        PresetTemplate::AnimeMovieMp4 => PresetTemplate::AnimeMovieMkv,
                        PresetTemplate::AnimeMovieMkv | PresetTemplate::AnimeMkvRemux => {
                            PresetTemplate::AnimeMovieMp4
                        }
                    }
                };
                let t_idx = template_idx(target_tpl);
                self.template_checked = [false; TEMPLATE_COUNT];
                self.template_checked[t_idx] = true;
                if is_edit {
                    self.template_crfs[t_idx] = job.config.effective_crf();
                    self.template_presets[t_idx] = job.config.preset.clone();
                    self.memory_profile = job.config.memory_profile;
                    self.keep_surround_movie = job.config.keep_surround_movie;
                }

                let base_dir = job
                    .input_path
                    .parent()
                    .unwrap_or_else(|| Path::new("."))
                    .to_path_buf();
                let multi_mp4_dir = default_batch_folder(&base_dir, OutputFormat::Mp4);
                let multi_mkv_dir = default_batch_folder(&base_dir, OutputFormat::Mkv);
                let mut output_paths =
                    default_outputs_for_file(&job.input_path, &multi_mp4_dir, &multi_mkv_dir, true);
                if let Ok(p0) = resolve_single_output(&job.input_path, None, OutputFormat::Mp4) {
                    output_paths[0] = p0;
                }
                if let Ok(p1) = resolve_single_output(&job.input_path, None, OutputFormat::Mkv) {
                    output_paths[1] = p1;
                }
                if is_edit {
                    output_paths[t_idx] = job.output_path.clone();
                }

                self.staging_error = None;
                self.status_banner = Some((
                    BannerKind::Success,
                    if is_edit {
                        format!("Item #{} dikeluarkan dari Queue untuk diedit ulang setup-nya.", job_id)
                    } else {
                        format!("Item #{} siap ditambahkan ke style output lain.", job_id)
                    },
                ));

                let staged = StagedFile {
                    input_path: job.input_path,
                    output_paths,
                    media: job.media,
                    is_interlaced: job.is_interlaced,
                    selections: job.selections,
                };

                let mut guard = self.probe_state.lock().expect("probe lock");
                *guard = ProbeTaskState::Ready {
                    files: vec![staged],
                    multi_mp4_dir,
                    multi_mkv_dir,
                    errors: Vec::new(),
                    is_editing: is_edit,
                };
            }
            Err(e) => {
                self.status_banner = Some((BannerKind::Error, e));
            }
        }
    }

    fn enqueue_staged_files(&mut self, files: &[StagedFile], auto_start: bool) -> Result<(), String> {
        if files.is_empty() {
            return Err("Tidak ada file valid untuk ditambahkan ke antrean.".into());
        }
        let chosen_templates = self.checked_templates();
        if chosen_templates.is_empty() {
            return Err("Pilih minimal 1 template sebelum menambahkan ke antrean.".into());
        }

        let mut seen_outputs: HashSet<String> = HashSet::new();
        let mut built_jobs: Vec<NewQueueJob> = Vec::new();

        for f in files {
            for &(t_idx, tpl) in &chosen_templates {
                let out_path = f.output_paths[t_idx].clone();
                if f.input_path == out_path {
                    return Err(format!(
                        "Path output tidak boleh sama dengan file input: '{}'",
                        out_path.display()
                    ));
                }
                let out_key = out_path.to_string_lossy().to_ascii_lowercase();
                if !seen_outputs.insert(out_key) {
                    return Err(format!(
                        "Terdapat path output yang bentrok/sama: '{}'. Mohon bedakan nama filenya.",
                        out_path.display()
                    ));
                }
                let cfg = self.config_for_template(t_idx, tpl);
                let plan = build_plan_direct(
                    &f.media,
                    &cfg,
                    f.is_interlaced,
                    self.logical_cores,
                    &f.selections,
                )?;
                built_jobs.push(NewQueueJob {
                    input_path: f.input_path.clone(),
                    output_path: out_path,
                    template: tpl,
                    config: cfg,
                    selections: f.selections.clone(),
                    is_interlaced: f.is_interlaced,
                    media: f.media.clone(),
                    plan,
                });
            }
        }

        let count = built_jobs.len();
        for job in built_jobs {
            self.queue.add_job(job);
        }
        self.status_banner = Some((
            BannerKind::Success,
            format!("{} job encode berhasil masuk ke Queue.", count),
        ));
        if auto_start {
            self.queue.start_queue();
        }
        Ok(())
    }
}

fn default_batch_folder(base_dir: &Path, format: OutputFormat) -> PathBuf {
    match format {
        OutputFormat::Mp4 => base_dir.join("Encoded_MP4"),
        OutputFormat::Mkv => base_dir.join("Encoded_MKV"),
    }
}

fn open_save_dialog_for(current_output: &Path, format: OutputFormat) -> Option<PathBuf> {
    let mut dlg = rfd::FileDialog::new()
        .set_title("Simpan Output Video Sebagai")
        .add_filter(
            match format {
                OutputFormat::Mp4 => "MP4 Video",
                OutputFormat::Mkv => "MKV Video",
            },
            &[format.ext()],
        );
    if let Some(parent) = current_output.parent() {
        if parent.exists() {
            dlg = dlg.set_directory(parent);
        }
    }
    if let Some(fname) = current_output.file_name().and_then(|n| n.to_str()) {
        dlg = dlg.set_file_name(fname);
    }
    dlg.save_file().map(|mut p| {
        if p.extension().is_none() {
            p.set_extension(format.ext());
        }
        p
    })
}

fn open_in_explorer(file_path: &Path) {
    #[cfg(windows)]
    {
        let _ = new_hidden_cmd(Path::new("explorer.exe"))
            .arg(format!("/select,{}", file_path.display()))
            .spawn();
    }
    #[cfg(not(windows))]
    {
        let target = file_path.to_path_buf();
        thread::spawn(move || {
            let abs = std::fs::canonicalize(&target).unwrap_or_else(|_| target.clone());
            if abs.is_file() {
                let uri = format!("file://{}", abs.to_string_lossy());
                if let Ok(st) = std::process::Command::new("dbus-send")
                    .args([
                        "--session",
                        "--type=method_call",
                        "--dest=org.freedesktop.FileManager1",
                        "/org/freedesktop/FileManager1",
                        "org.freedesktop.FileManager1.ShowItems",
                        &format!("array:string:{}", uri),
                        "string:",
                    ])
                    .status()
                {
                    if st.success() {
                        return;
                    }
                }
            }
            let dir = abs.parent().unwrap_or(&abs);
            let _ = std::process::Command::new("xdg-open").arg(dir).spawn();
        });
    }
}

fn log_line_color(line: &str) -> egui::Color32 {
    let lower = line.to_ascii_lowercase();
    if lower.contains("gagal") || lower.contains("error") {
        RED_BRIGHT
    } else if lower.contains("dibatalkan")
        || lower.contains("dijeda")
        || lower.contains("pause")
        || lower.contains("warning")
        || lower.contains("[!]")
    {
        YELLOW_BRIGHT
    } else if lower.contains("selesai") || lower.contains("resume") {
        GREEN_BRIGHT
    } else if lower.contains("diedit") || lower.contains("[queue") || lower.contains("[when done]") {
        CYAN_BRIGHT
    } else {
        TEXT_WHITE
    }
}

fn draw_sleek_progress_bar(ui: &mut egui::Ui, frac: f32, is_paused: bool) {
    let desired = egui::vec2(ui.available_width(), 16.0_f32);
    let (rect, _resp) = ui.allocate_exact_size(desired, egui::Sense::hover());
    let painter = ui.painter();

    let rounding = egui::CornerRadius::same(5);
    let track_color = egui::Color32::from_rgb(12, 18, 28);
    let border_color = if is_paused { YELLOW_BRIGHT } else { CYAN_BRIGHT };
    let fill_color = if is_paused { YELLOW_FILL } else { CYAN_BAR };
    let highlight_color = if is_paused {
        YELLOW_BRIGHT
    } else {
        egui::Color32::from_rgb(103, 232, 249)
    };

    painter.rect_filled(rect, rounding, track_color);
    let clamped = frac.clamp(0.0, 1.0);
    if clamped > 0.0 {
        let fill_w = (rect.width() * clamped).max(6.0).min(rect.width());
        let fill_rect = egui::Rect::from_min_size(rect.min, egui::vec2(fill_w, rect.height()));
        painter.rect_filled(fill_rect, rounding, fill_color);

        // Subtle bright top accent strip inside filled portion
        let top_rect = egui::Rect::from_min_size(
            rect.min + egui::vec2(1.0, 1.0),
            egui::vec2((fill_w - 2.0).max(2.0), 3.0),
        );
        painter.rect_filled(top_rect, egui::CornerRadius::same(2), highlight_color);
    }
    painter.rect_stroke(
        rect,
        rounding,
        egui::Stroke::new(1.2_f32, border_color),
        egui::StrokeKind::Inside,
    );
}

impl eframe::App for JinwooApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let snap = self.queue.snapshot();
        let pending_count = snap.items.iter().filter(|j| j.is_pending()).count();
        let running_job = snap.items.iter().find(|j| j.is_running()).cloned();
        let done_count = snap
            .items
            .iter()
            .filter(|j| matches!(j.status, JobStatus::Done { .. }))
            .count();

        let has_work = running_job.is_some() || pending_count > 0 || snap.queue_running;
        if has_work && self.pending_when_done.is_some() {
            self.pending_when_done = None;
            self.queue
                .log_message("[When Done] Hitung mundur dibatalkan karena ada antrean baru.");
        }

        if snap.done_trigger_seq > self.last_seen_done_seq {
            self.last_seen_done_seq = snap.done_trigger_seq;
            if !has_work && self.when_done != WhenDoneAction::DoNothing {
                let deadline = Instant::now() + Duration::from_secs(WHEN_DONE_DELAY_SECS);
                self.pending_when_done = Some((self.when_done, deadline));
                self.queue.log_message(format!(
                    "[When Done] Semua antrean selesai. Menjalankan '{}' dalam {} detik.",
                    self.when_done.label(),
                    WHEN_DONE_DELAY_SECS
                ));
            }
        }

        if let Some((pending_action, deadline)) = self.pending_when_done {
            if self.when_done == WhenDoneAction::DoNothing {
                self.pending_when_done = None;
            } else {
                let active_action = if pending_action != self.when_done {
                    self.pending_when_done = Some((self.when_done, deadline));
                    self.when_done
                } else {
                    pending_action
                };
                if Instant::now() >= deadline {
                    self.run_when_done_action(ctx, active_action);
                } else {
                    ctx.request_repaint_after(Duration::from_millis(200));
                }
            }
        }

        // Top Control Bar
        egui::TopBottomPanel::top("top_toolbar").show(ctx, |ui| {
            ui.add_space(8.0);
            ui.horizontal_wrapped(|ui| {
                ui.add(egui::Image::new((
                    self.logo_texture.id(),
                    egui::vec2(28.0, 28.0),
                )));
                ui.label(
                    egui::RichText::new("JinwooEncoder")
                        .strong()
                        .size(22.0)
                        .color(CYAN_BRIGHT),
                );
                ui.separator();

                if ui
                    .add(colored_button("+ Open File(s)", CYAN_FILL, Some(CYAN_BRIGHT)))
                    .clicked()
                {
                    self.open_files_dialog(ctx);
                }

                if ui
                    .add(colored_button("+ Open Folder", SLATE_BTN, Some(CYAN_BRIGHT)))
                    .clicked()
                {
                    self.open_folder_dialog(ctx);
                }

                ui.separator();

                if running_job.is_some() {
                    if snap.is_paused {
                        if ui
                            .add(colored_button(
                                "> Resume Encode",
                                GREEN_FILL,
                                Some(GREEN_BRIGHT),
                            ))
                            .clicked()
                        {
                            if let Err(e) = self.queue.resume_active() {
                                self.status_banner = Some((BannerKind::Error, e));
                            }
                        }
                    } else if ui
                        .add(colored_button(
                            "|| Pause Encode",
                            YELLOW_FILL,
                            Some(YELLOW_BRIGHT),
                        ))
                        .clicked()
                    {
                        if let Err(e) = self.queue.pause_active() {
                            self.status_banner = Some((BannerKind::Error, e));
                        }
                    }
                } else if snap.is_paused {
                    if ui
                        .add(colored_button("> Resume Queue", GREEN_FILL, Some(GREEN_BRIGHT)))
                        .clicked()
                    {
                        if let Err(e) = self.queue.resume_active() {
                            self.status_banner = Some((BannerKind::Error, e));
                        }
                    }
                } else {
                    let can_start = pending_count > 0;
                    let btn = if can_start {
                        colored_button("> Start Queue", GREEN_FILL, Some(GREEN_BRIGHT))
                    } else {
                        colored_button("> Start Queue", SLATE_BTN, None)
                    };
                    if ui.add_enabled(can_start, btn).clicked() {
                        self.queue.start_queue();
                    }
                }

                if ui
                    .add(colored_button("Bersihkan Selesai", SLATE_BTN, None))
                    .clicked()
                {
                    self.queue.clear_finished();
                }

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.checkbox(&mut self.show_logs, "Log");
                    ui.label(
                        egui::RichText::new(format!(
                            "Antre: {} | Selesai: {} | Core: {}",
                            pending_count, done_count, self.logical_cores
                        ))
                        .color(TEXT_WHITE),
                    );
                });
            });
            ui.add_space(6.0);
        });

        // Bottom Status Bar ("When Done" selector always active before or during encode)
        egui::TopBottomPanel::bottom("status_bar").show(ctx, |ui| {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if let Some((action, deadline)) = self.pending_when_done {
                    let secs_left = deadline
                        .saturating_duration_since(Instant::now())
                        .as_secs_f32()
                        .ceil() as u64;
                    ui.label(
                        egui::RichText::new(format!(
                            "When Done AKTIF: {} dalam {} detik",
                            action.label(),
                            secs_left
                        ))
                        .strong()
                        .color(YELLOW_BRIGHT),
                    );
                } else if snap.is_paused {
                    ui.label(
                        egui::RichText::new("Status: Encode Dijeda (Paused)").color(YELLOW_BRIGHT),
                    );
                } else if running_job.is_some() {
                    ui.label(
                        egui::RichText::new("Status: Memproses antrean...").color(CYAN_BRIGHT),
                    );
                } else if pending_count > 0 {
                    ui.label(
                        egui::RichText::new("Status: Siap (ada antrean Pending)").color(TEXT_WHITE),
                    );
                } else {
                    ui.label(egui::RichText::new("Ready").color(TEXT_SOFT));
                }

                if self.pending_when_done.is_none() && self.when_done != WhenDoneAction::DoNothing {
                    ui.separator();
                    ui.label(
                        egui::RichText::new(format!(
                            "Auto '{}' setelah semua antrean selesai",
                            self.when_done.label()
                        ))
                        .strong()
                        .color(YELLOW_BRIGHT),
                    );
                }

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let prev_action = self.when_done;
                    let selected_col = if self.when_done == WhenDoneAction::DoNothing {
                        TEXT_WHITE
                    } else {
                        YELLOW_BRIGHT
                    };
                    egui::ComboBox::from_id_salt("when_done_combo")
                        .width(175.0)
                        .selected_text(
                            egui::RichText::new(self.when_done.label())
                                .strong()
                                .color(selected_col),
                        )
                        .show_ui(ui, |ui| {
                            for action in WhenDoneAction::ALL {
                                ui.selectable_value(&mut self.when_done, action, action.label());
                            }
                        });
                    if self.when_done != prev_action {
                        if self.when_done == WhenDoneAction::DoNothing {
                            self.pending_when_done = None;
                            self.queue.log_message("[When Done] Diatur ke: Do nothing");
                        } else {
                            self.queue.log_message(format!(
                                "[When Done] Diatur ke: {} (aktif setelah semua antrean selesai)",
                                self.when_done.label()
                            ));
                        }
                    }
                    ui.label(
                        egui::RichText::new("When Done:")
                            .strong()
                            .color(CYAN_BRIGHT),
                    );
                });
            });
            ui.add_space(4.0);
        });

        // Bottom Collapsible Log Panel
        if self.show_logs {
            egui::TopBottomPanel::bottom("log_panel")
                .resizable(true)
                .default_height(130.0)
                .min_height(80.0)
                .show(ctx, |ui| {
                    ui.add_space(5.0);
                    ui.label(
                        egui::RichText::new("Log Aktivitas")
                            .strong()
                            .size(15.5)
                            .color(CYAN_BRIGHT),
                    );
                    egui::ScrollArea::vertical()
                        .stick_to_bottom(true)
                        .show(ui, |ui| {
                            if snap.logs.is_empty() {
                                ui.label(
                                    egui::RichText::new(
                                        "Belum ada aktivitas. Klik '+ Open File(s)' untuk memulai.",
                                    )
                                    .color(TEXT_SOFT),
                                );
                            } else {
                                for line in &snap.logs {
                                    ui.monospace(
                                        egui::RichText::new(line)
                                            .size(14.0)
                                            .color(log_line_color(line)),
                                    );
                                }
                            }
                        });
                });
        }

        // Main Area (always scrollable vertically so nothing ever clips off-screen)
        egui::CentralPanel::default().show(ctx, |ui| {
            egui::ScrollArea::vertical()
                .id_salt("main_vertical_scroll")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    let mut clear_banner = false;
                    if let Some((kind, banner)) = &self.status_banner {
                        let (text_col, bg_col, border_col) = match kind {
                            BannerKind::Success => (
                                GREEN_BRIGHT,
                                egui::Color32::from_rgb(18, 42, 28),
                                GREEN_BRIGHT,
                            ),
                            BannerKind::Warning => (
                                YELLOW_BRIGHT,
                                egui::Color32::from_rgb(46, 38, 16),
                                YELLOW_BRIGHT,
                            ),
                            BannerKind::Error => (
                                RED_BRIGHT,
                                egui::Color32::from_rgb(52, 20, 24),
                                RED_BRIGHT,
                            ),
                        };
                        egui::Frame::group(ui.style())
                            .fill(bg_col)
                            .stroke(egui::Stroke::new(1.0_f32, border_col))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.label(egui::RichText::new(banner).color(text_col).strong());
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            if ui.small_button("Tutup").clicked() {
                                                clear_banner = true;
                                            }
                                        },
                                    );
                                });
                            });
                        ui.add_space(6.0);
                    }
                    if clear_banner {
                        self.status_banner = None;
                    }

                    if let Some(active) = &running_job {
                        self.draw_active_card(ui, active);
                        ui.add_space(8.0);
                    }

                    self.draw_staging_panel(ui, snap.queue_running);

                    ui.horizontal(|ui| {
                        ui.label(
                            egui::RichText::new("Antrean Encode (Queue)")
                                .strong()
                                .size(18.0)
                                .color(CYAN_BRIGHT),
                        );
                        if snap.queue_running {
                            ui.label(
                                egui::RichText::new(
                                    "  (Tambah file, Pause/Resume, geser urutan, Edit, atau Duplikat ke style lain kapan saja)",
                                )
                                .color(TEXT_SOFT),
                            );
                        }
                    });
                    ui.separator();

                    if snap.items.is_empty() {
                        ui.add_space(28.0);
                        ui.vertical_centered(|ui| {
                            ui.label(
                                egui::RichText::new("Antrean masih kosong")
                                    .size(19.0)
                                    .strong()
                                    .color(CYAN_BRIGHT),
                            );
                            ui.add_space(8.0);
                            ui.label(
                                egui::RichText::new(
                                    "Klik '+ Open File(s)' untuk membuka 1 atau banyak video, centang 1 atau beberapa template (misal MP4 + MKV sekaligus),",
                                )
                                .color(TEXT_WHITE),
                            );
                            ui.label(
                                egui::RichText::new(
                                    "dan atur path/nama output masing-masing sebelum masuk ke antrean.",
                                )
                                .color(TEXT_WHITE),
                            );
                        });
                    } else {
                        self.draw_queue_list(ui, &snap.items);
                    }
                });
        });

        self.draw_when_done_modal(ctx);
    }
}

impl JinwooApp {
    fn run_when_done_action(&mut self, ctx: &egui::Context, action: WhenDoneAction) {
        self.pending_when_done = None;
        self.when_done = WhenDoneAction::DoNothing;
        self.queue
            .log_message(format!("[When Done] Menjalankan: {}", action.label()));

        match action {
            WhenDoneAction::DoNothing => {}
            WhenDoneAction::QuitApp => {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            system_action => {
                if let Err(err) = execute_system_when_done(system_action) {
                    self.queue
                        .log_message(format!("[When Done] Gagal: {}", err));
                    self.status_banner = Some((BannerKind::Error, err));
                } else {
                    self.status_banner = Some((
                        BannerKind::Success,
                        format!("Aksi When Done '{}' telah dijalankan.", system_action.label()),
                    ));
                }
            }
        }
    }

    fn draw_when_done_modal(&mut self, ctx: &egui::Context) {
        let Some((action, deadline)) = self.pending_when_done else {
            return;
        };

        let remaining = deadline.saturating_duration_since(Instant::now());
        let secs_f = remaining.as_secs_f32();
        let secs_display = secs_f.ceil() as u64;
        let frac = (secs_f / WHEN_DONE_DELAY_SECS as f32).clamp(0.0, 1.0);

        let mut cancel_clicked = false;
        let mut run_now_clicked = false;

        egui::Window::new("When Done: Aksi Otomatis")
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
            .default_width(440.0)
            .frame(
                egui::Frame::window(&ctx.style())
                    .fill(egui::Color32::from_rgb(20, 26, 36))
                    .stroke(egui::Stroke::new(2.0_f32, YELLOW_BRIGHT)),
            )
            .show(ctx, |ui| {
                ui.set_min_width(410.0);
                ui.add_space(4.0);
                ui.label(
                    egui::RichText::new("Semua antrean encode telah selesai!")
                        .strong()
                        .size(17.0)
                        .color(GREEN_BRIGHT),
                );
                ui.add_space(6.0);
                ui.label(
                    egui::RichText::new(format!(
                        "{} dalam {} detik...",
                        action.description(),
                        secs_display
                    ))
                    .strong()
                    .size(15.5)
                    .color(YELLOW_BRIGHT),
                );
                ui.add_space(8.0);
                draw_sleek_progress_bar(ui, frac, false);
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    if ui
                        .add(colored_button(
                            "Batalkan Aksi",
                            RED_FILL,
                            Some(RED_BRIGHT),
                        ))
                        .clicked()
                    {
                        cancel_clicked = true;
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .add(colored_button(
                                &format!("{} Sekarang", action.label()),
                                YELLOW_FILL,
                                Some(YELLOW_BRIGHT),
                            ))
                            .clicked()
                        {
                            run_now_clicked = true;
                        }
                    });
                });
                ui.add_space(4.0);
            });

        if cancel_clicked {
            self.pending_when_done = None;
            self.when_done = WhenDoneAction::DoNothing;
            self.queue
                .log_message("[When Done] Dibatalkan oleh pengguna.");
            self.status_banner = Some((
                BannerKind::Warning,
                format!("Aksi When Done '{}' dibatalkan.", action.label()),
            ));
        } else if run_now_clicked {
            self.run_when_done_action(ctx, action);
        }
    }

    fn draw_active_card(&mut self, ui: &mut egui::Ui, active: &QueueJob) {
        let JobStatus::Running(prog) = &active.status else {
            return;
        };
        let fname = active
            .input_path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("video");

        let accent = if prog.is_paused {
            YELLOW_BRIGHT
        } else {
            CYAN_BRIGHT
        };
        let card_bg = if prog.is_paused {
            egui::Color32::from_rgb(38, 34, 18)
        } else {
            egui::Color32::from_rgb(18, 32, 46)
        };
        let status_label = if prog.is_paused { "PAUSED" } else { "PROSES" };

        egui::Frame::group(ui.style())
            .fill(card_bg)
            .stroke(egui::Stroke::new(1.5_f32, accent))
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        egui::RichText::new(format!("[{}] #{}: {}", status_label, active.id, fname))
                            .strong()
                            .size(16.5)
                            .color(accent),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .add(colored_button("Batalkan", RED_FILL, Some(RED_BRIGHT)))
                            .clicked()
                        {
                            self.queue.cancel_or_remove(active.id);
                        }
                        if prog.is_paused {
                            if ui
                                .add(colored_button("> Resume", GREEN_FILL, Some(GREEN_BRIGHT)))
                                .clicked()
                            {
                                if let Err(e) = self.queue.resume_active() {
                                    self.status_banner = Some((BannerKind::Error, e));
                                }
                            }
                        } else if ui
                            .add(colored_button("|| Pause", YELLOW_FILL, Some(YELLOW_BRIGHT)))
                            .clicked()
                        {
                            if let Err(e) = self.queue.pause_active() {
                                self.status_banner = Some((BannerKind::Error, e));
                            }
                        }
                    });
                });

                ui.add_space(4.0);

                // Row 2: Clean Big Percentage + Telemetry Metrics ABOVE the bar (zero collision!)
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        egui::RichText::new(format!("{:.1}%", prog.pct))
                            .strong()
                            .size(22.0)
                            .color(accent),
                    );
                    ui.separator();
                    if prog.stage == "Encoding" {
                        ui.label(
                            egui::RichText::new(format!(
                                "Waktu: {} / {}",
                                format_duration(prog.shown_time_secs),
                                format_duration(prog.duration_secs)
                            ))
                            .color(TEXT_WHITE),
                        );
                        ui.separator();
                        ui.label(
                            egui::RichText::new(format!("Speed: {} fps ({})", prog.fps, prog.speed))
                                .color(CYAN_BRIGHT),
                        );
                        ui.separator();
                        ui.label(
                            egui::RichText::new(format!(
                                "Berjalan: {}",
                                format_duration(prog.elapsed_secs)
                            ))
                            .color(TEXT_WHITE),
                        );
                        ui.separator();
                        ui.label(
                            egui::RichText::new(format!("ETA: {}", format_duration(prog.eta_secs)))
                                .color(YELLOW_BRIGHT),
                        );
                        ui.separator();
                        ui.label(
                            egui::RichText::new(format!("Ukuran: {}", format_bytes(prog.out_bytes)))
                                .color(GREEN_BRIGHT),
                        );
                    } else {
                        ui.label(egui::RichText::new(&prog.stage).color(TEXT_WHITE));
                    }
                });

                ui.add_space(4.0);
                // Row 3: Sleek layered progress bar with NO spinner overlapping text
                draw_sleek_progress_bar(ui, prog.pct / 100.0, prog.is_paused);

                ui.add_space(4.0);
                ui.label(
                    egui::RichText::new(format!(
                        "Template: {}  ->  Output: {}",
                        active.template.name(),
                        active.output_path.display()
                    ))
                    .size(14.0)
                    .color(TEXT_SOFT),
                );
            });
    }

    fn draw_staging_panel(&mut self, ui: &mut egui::Ui, queue_running: bool) {
        let mut close_staging = false;
        let mut trigger_enqueue: Option<(Vec<StagedFile>, bool)> = None;

        let state_arc = Arc::clone(&self.probe_state);
        let mut guard = state_arc.lock().expect("probe lock");

        match &mut *guard {
            ProbeTaskState::Idle => {}
            ProbeTaskState::Scanning { total, done } => {
                egui::Frame::group(ui.style())
                    .fill(egui::Color32::from_rgb(22, 32, 46))
                    .stroke(egui::Stroke::new(1.2_f32, CYAN_BRIGHT))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(
                                egui::RichText::new(format!(
                                    "Memeriksa track video, audio & subtitle ({}/{})...",
                                    done, total
                                ))
                                .color(CYAN_BRIGHT)
                                .strong(),
                            );
                        });
                    });
                ui.add_space(8.0);
            }
            ProbeTaskState::Ready {
                files,
                multi_mp4_dir,
                multi_mkv_dir,
                errors,
                is_editing,
            } => {
                let header_title = if *is_editing {
                    "Edit Setup Antrean (1 file)".to_string()
                } else {
                    format!(
                        "Siapkan Antrean ({} file dipilih - bisa pilih banyak output style sekaligus)",
                        files.len()
                    )
                };

                egui::Frame::group(ui.style())
                    .fill(egui::Color32::from_rgb(22, 28, 38))
                    .stroke(egui::Stroke::new(1.5_f32, CYAN_BRIGHT))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(
                                egui::RichText::new(header_title)
                                    .strong()
                                    .size(17.5)
                                    .color(CYAN_BRIGHT),
                            );
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if ui
                                    .add(colored_button("Tutup", SLATE_BTN, None))
                                    .clicked()
                                {
                                    close_staging = true;
                                }
                            });
                        });

                        if !errors.is_empty() {
                            for err in errors.iter() {
                                ui.label(
                                    egui::RichText::new(format!("Gagal inspect: {}", err))
                                        .color(RED_BRIGHT)
                                        .strong(),
                                );
                            }
                        }

                        if !files.is_empty() {
                            ui.separator();
                            let chosen_templates = self.checked_templates();
                            let has_encode_tpl = chosen_templates
                                .iter()
                                .any(|(_, t)| *t != PresetTemplate::AnimeMkvRemux);
                            let has_mp4 = chosen_templates
                                .iter()
                                .any(|(_, t)| t.format() == OutputFormat::Mp4);
                            let has_mkv = chosen_templates
                                .iter()
                                .any(|(_, t)| t.format() == OutputFormat::Mkv);
                            let has_mkv_encode = chosen_templates
                                .iter()
                                .any(|(_, t)| t.format() == OutputFormat::Mkv && *t != PresetTemplate::AnimeMkvRemux);

                            // Scrollable middle body so action buttons below NEVER clip off-screen!
                            let body_max_h = (ui.available_height() - 95.0).clamp(180.0, 470.0);
                            egui::ScrollArea::vertical()
                                .id_salt("staging_body_scroll")
                                .max_height(body_max_h)
                                .auto_shrink([false, true])
                                .show(ui, |ui| {
                                    ui.horizontal_wrapped(|ui| {
                                        ui.label(
                                            egui::RichText::new(
                                                "1. Pilih Template Output (Centang 1 atau beberapa sekaligus):",
                                            )
                                            .strong()
                                            .color(TEXT_WHITE),
                                        );
                                        if ui
                                            .add(colored_button("MP4 + MKV (H.264)", SLATE_BTN, Some(CYAN_BRIGHT)))
                                            .clicked()
                                        {
                                            self.template_checked = [false; TEMPLATE_COUNT];
                                            self.template_checked[template_idx(PresetTemplate::AnimeMp4)] = true;
                                            self.template_checked[template_idx(PresetTemplate::AnimeMkv)] = true;
                                        }
                                        if ui
                                            .add(colored_button("MP4 + MKV (H.265 10-bit)", SLATE_BTN, Some(CYAN_BRIGHT)))
                                            .clicked()
                                        {
                                            self.template_checked = [false; TEMPLATE_COUNT];
                                            self.template_checked[template_idx(PresetTemplate::AnimeMp4H265)] = true;
                                            self.template_checked[template_idx(PresetTemplate::AnimeMkvH265)] = true;
                                        }
                                    });

                                    for (t_idx, tpl) in PresetTemplate::ALL.iter().copied().enumerate() {
                                        ui.horizontal_wrapped(|ui| {
                                            let mut checked = self.template_checked[t_idx];
                                            if ui
                                                .checkbox(&mut checked, egui::RichText::new(tpl.name()).strong())
                                                .changed()
                                            {
                                                let others_checked = self
                                                    .template_checked
                                                    .iter()
                                                    .enumerate()
                                                    .any(|(i, &c)| i != t_idx && c);
                                                if checked || others_checked {
                                                    self.template_checked[t_idx] = checked;
                                                }
                                            }

                                            if self.template_checked[t_idx] {
                                                if tpl != PresetTemplate::AnimeMkvRemux {
                                                    ui.label(egui::RichText::new("| CRF:").color(TEXT_SOFT));
                                                    ui.add(
                                                        egui::DragValue::new(&mut self.template_crfs[t_idx])
                                                            .range(14..=32),
                                                    );
                                                    ui.label(egui::RichText::new("Preset:").color(TEXT_SOFT));
                                                    egui::ComboBox::from_id_salt(format!("tpl_preset_{}", t_idx))
                                                        .selected_text(&self.template_presets[t_idx])
                                                        .width(92.0)
                                                        .show_ui(ui, |ui| {
                                                            for p in ["ultrafast", "superfast", "veryfast", "faster", "fast", "medium"] {
                                                                ui.selectable_value(
                                                                    &mut self.template_presets[t_idx],
                                                                    p.to_string(),
                                                                    p,
                                                                );
                                                            }
                                                        });
                                                }
                                                ui.label(
                                                    egui::RichText::new(format!("({})", tpl.description()))
                                                        .size(13.5)
                                                        .color(CYAN_BRIGHT),
                                                );
                                            }
                                        });
                                    }

                                    ui.add_space(4.0);
                                    ui.horizontal_wrapped(|ui| {
                                        if has_encode_tpl {
                                            ui.label(egui::RichText::new("RAM/Thread:").color(TEXT_WHITE));
                                            egui::ComboBox::from_id_salt("staging_ram")
                                                .selected_text(match self.memory_profile {
                                                    MemoryProfile::Balanced => "Balanced (8 th)",
                                                    MemoryProfile::LowRam => "Low-RAM (<=6 th)",
                                                    MemoryProfile::MaxSpeed => "Max Speed (Auto)",
                                                })
                                                .show_ui(ui, |ui| {
                                                    ui.selectable_value(
                                                        &mut self.memory_profile,
                                                        MemoryProfile::Balanced,
                                                        "Balanced (8 th)",
                                                    );
                                                    ui.selectable_value(
                                                        &mut self.memory_profile,
                                                        MemoryProfile::LowRam,
                                                        "Low-RAM (<=6 th)",
                                                    );
                                                    ui.selectable_value(
                                                        &mut self.memory_profile,
                                                        MemoryProfile::MaxSpeed,
                                                        "Max Speed (Auto)",
                                                    );
                                                });
                                        }
                                        if has_mkv_encode {
                                            ui.separator();
                                            ui.checkbox(
                                                &mut self.keep_surround_movie,
                                                "Pertahankan Audio 5.1/7.1 (MKV)",
                                            );
                                        }
                                    });

                                    ui.separator();
                                    if files.len() == 1 {
                                        let f = &mut files[0];
                                        ui.label(
                                            egui::RichText::new(
                                                "2. Output Path & Nama File (Bebas Diubah Per Output):",
                                            )
                                            .strong()
                                            .color(TEXT_WHITE),
                                        );
                                        for &(t_idx, tpl) in &chosen_templates {
                                            let mut path_str =
                                                f.output_paths[t_idx].to_string_lossy().into_owned();
                                            ui.horizontal(|ui| {
                                                let tag = if tpl == PresetTemplate::AnimeMkvRemux {
                                                    "[MKV Remux]".to_string()
                                                } else {
                                                    format!(
                                                        "[{} {}]",
                                                        tpl.format().ext().to_ascii_uppercase(),
                                                        tpl.video_codec().short_label()
                                                    )
                                                };
                                                ui.label(
                                                    egui::RichText::new(tag)
                                                        .strong()
                                                        .color(CYAN_BRIGHT),
                                                );
                                                let edit = ui.add_sized(
                                                    [(ui.available_width() - 250.0).max(160.0), 30.0],
                                                    egui::TextEdit::singleline(&mut path_str),
                                                );
                                                if edit.changed() {
                                                    f.output_paths[t_idx] = PathBuf::from(&path_str);
                                                }
                                                if ui
                                                    .add(colored_button(
                                                        "Save As...",
                                                        CYAN_FILL,
                                                        Some(CYAN_BRIGHT),
                                                    ))
                                                    .clicked()
                                                {
                                                    if let Some(chosen) = open_save_dialog_for(
                                                        &f.output_paths[t_idx],
                                                        tpl.format(),
                                                    ) {
                                                        f.output_paths[t_idx] = chosen;
                                                    }
                                                }
                                            });
                                        }
                                    } else {
                                        ui.label(
                                            egui::RichText::new(
                                                "2. Folder Output Batch (Nama Per File Juga Bisa Diedit):",
                                            )
                                            .strong()
                                            .color(TEXT_WHITE),
                                        );
                                        if has_mp4 {
                                            let mut dir_str = multi_mp4_dir.to_string_lossy().into_owned();
                                            ui.horizontal(|ui| {
                                                ui.label(
                                                    egui::RichText::new("Folder MP4:")
                                                        .strong()
                                                        .color(CYAN_BRIGHT),
                                                );
                                                let edit = ui.add_sized(
                                                    [(ui.available_width() - 250.0).max(160.0), 30.0],
                                                    egui::TextEdit::singleline(&mut dir_str),
                                                );
                                                if edit.changed() {
                                                    let new_dir = PathBuf::from(&dir_str);
                                                    *multi_mp4_dir = new_dir.clone();
                                                    update_batch_dir_for_format(
                                                        files,
                                                        OutputFormat::Mp4,
                                                        &new_dir,
                                                    );
                                                }
                                                if ui
                                                    .add(colored_button(
                                                        "Pilih Folder MP4...",
                                                        CYAN_FILL,
                                                        Some(CYAN_BRIGHT),
                                                    ))
                                                    .clicked()
                                                {
                                                    if let Some(chosen_dir) = rfd::FileDialog::new()
                                                        .set_title("Pilih Folder Output MP4")
                                                        .set_directory(&*multi_mp4_dir)
                                                        .pick_folder()
                                                    {
                                                        *multi_mp4_dir = chosen_dir.clone();
                                                        update_batch_dir_for_format(
                                                            files,
                                                            OutputFormat::Mp4,
                                                            &chosen_dir,
                                                        );
                                                    }
                                                }
                                            });
                                        }
                                        if has_mkv {
                                            let mut dir_str = multi_mkv_dir.to_string_lossy().into_owned();
                                            ui.horizontal(|ui| {
                                                ui.label(
                                                    egui::RichText::new("Folder MKV:")
                                                        .strong()
                                                        .color(CYAN_BRIGHT),
                                                );
                                                let edit = ui.add_sized(
                                                    [(ui.available_width() - 250.0).max(160.0), 30.0],
                                                    egui::TextEdit::singleline(&mut dir_str),
                                                );
                                                if edit.changed() {
                                                    let new_dir = PathBuf::from(&dir_str);
                                                    *multi_mkv_dir = new_dir.clone();
                                                    update_batch_dir_for_format(
                                                        files,
                                                        OutputFormat::Mkv,
                                                        &new_dir,
                                                    );
                                                }
                                                if ui
                                                    .add(colored_button(
                                                        "Pilih Folder MKV...",
                                                        CYAN_FILL,
                                                        Some(CYAN_BRIGHT),
                                                    ))
                                                    .clicked()
                                                {
                                                    if let Some(chosen_dir) = rfd::FileDialog::new()
                                                        .set_title("Pilih Folder Output MKV")
                                                        .set_directory(&*multi_mkv_dir)
                                                        .pick_folder()
                                                    {
                                                        *multi_mkv_dir = chosen_dir.clone();
                                                        update_batch_dir_for_format(
                                                            files,
                                                            OutputFormat::Mkv,
                                                            &chosen_dir,
                                                        );
                                                    }
                                                }
                                            });
                                        }
                                    }

                                    ui.add_space(4.0);
                                    ui.label(
                                        egui::RichText::new("3. Konfirmasi Track Audio & Subtitle:")
                                            .strong()
                                            .color(TEXT_WHITE),
                                    );
                                    let multi = files.len() > 1;
                                    for (idx, f) in files.iter_mut().enumerate() {
                                        draw_staged_file_card(
                                            ui,
                                            idx,
                                            f,
                                            &chosen_templates,
                                            has_mp4,
                                            has_mkv,
                                            multi,
                                        );
                                    }
                                });

                            ui.separator();
                            if let Some(err) = &self.staging_error {
                                ui.label(egui::RichText::new(err).color(RED_BRIGHT).strong());
                            }

                            let total_jobs = files.len() * chosen_templates.len();
                            ui.horizontal_wrapped(|ui| {
                                let add_label = if *is_editing {
                                    format!("+ Simpan {} Job ke Queue", total_jobs)
                                } else {
                                    format!("+ Tambah {} Job ke Queue", total_jobs)
                                };
                                if ui
                                    .add(colored_button(&add_label, CYAN_FILL, Some(CYAN_BRIGHT)))
                                    .clicked()
                                {
                                    trigger_enqueue = Some((files.clone(), false));
                                }

                                if !queue_running
                                    && ui
                                        .add(colored_button(
                                            "> Tambah & Langsung Mulai",
                                            GREEN_FILL,
                                            Some(GREEN_BRIGHT),
                                        ))
                                        .clicked()
                                {
                                    trigger_enqueue = Some((files.clone(), true));
                                }
                            });
                        }
                    });
                ui.add_space(8.0);
            }
        }

        if close_staging {
            *guard = ProbeTaskState::Idle;
            self.staging_error = None;
        }
        drop(guard);

        if let Some((staged_files, auto_start)) = trigger_enqueue {
            match self.enqueue_staged_files(&staged_files, auto_start) {
                Ok(()) => {
                    let mut guard = self.probe_state.lock().expect("probe lock");
                    *guard = ProbeTaskState::Idle;
                    self.staging_error = None;
                }
                Err(e) => {
                    self.staging_error = Some(e);
                }
            }
        }
    }

    fn draw_queue_list(&mut self, ui: &mut egui::Ui, items: &[QueueJob]) {
        let pending_ids: Vec<u64> = items
            .iter()
            .filter(|j| j.is_pending())
            .map(|j| j.id)
            .collect();
        let first_pending = pending_ids.first().copied();
        let last_pending = pending_ids.last().copied();
        let mut stage_action: Option<(u64, bool)> = None;

        for job in items {
            let in_name = job
                .input_path
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("video");
            let out_name = job
                .output_path
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("output");

            let (badge_text, badge_color, card_fill, border_color) = match &job.status {
                JobStatus::Pending => (
                    "ANTRE",
                    YELLOW_BRIGHT,
                    egui::Color32::from_rgb(26, 31, 42),
                    egui::Color32::from_rgb(70, 82, 105),
                ),
                JobStatus::Running(p) => {
                    if p.is_paused {
                        (
                            "PAUSED",
                            YELLOW_BRIGHT,
                            egui::Color32::from_rgb(38, 34, 18),
                            YELLOW_BRIGHT,
                        )
                    } else {
                        (
                            "PROSES",
                            CYAN_BRIGHT,
                            egui::Color32::from_rgb(18, 36, 52),
                            CYAN_BRIGHT,
                        )
                    }
                }
                JobStatus::Done { .. } => (
                    "SELESAI",
                    GREEN_BRIGHT,
                    egui::Color32::from_rgb(20, 36, 28),
                    GREEN_FILL,
                ),
                JobStatus::Cancelled => (
                    "BATAL",
                    YELLOW_BRIGHT,
                    egui::Color32::from_rgb(36, 32, 26),
                    YELLOW_FILL,
                ),
                JobStatus::Failed(_) => (
                    "GAGAL",
                    RED_BRIGHT,
                    egui::Color32::from_rgb(44, 22, 26),
                    RED_BRIGHT,
                ),
            };

            egui::Frame::group(ui.style())
                .fill(card_fill)
                .stroke(egui::Stroke::new(1.0_f32, border_color))
                .show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            egui::RichText::new(format!("[{}] #{}", badge_text, job.id))
                                .strong()
                                .color(badge_color),
                        );
                        ui.label(egui::RichText::new(in_name).strong().color(TEXT_WHITE));
                        ui.label(
                            egui::RichText::new(format!(
                                "({}) | {}",
                                format_duration(job.media.duration_secs),
                                job.template.name()
                            ))
                            .size(14.0)
                            .color(TEXT_SOFT),
                        );

                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            match &job.status {
                                JobStatus::Pending => {
                                    if ui
                                        .add(colored_button("Batal", RED_FILL, Some(RED_BRIGHT)))
                                        .on_hover_text("Batalkan item antrean ini")
                                        .clicked()
                                    {
                                        self.queue.cancel_or_remove(job.id);
                                    }
                                    if ui
                                        .add(colored_button("Save As", SLATE_BTN, None))
                                        .on_hover_text("Ubah folder atau nama file output")
                                        .clicked()
                                    {
                                        if let Some(new_out) =
                                            open_save_dialog_for(&job.output_path, job.plan.format)
                                        {
                                            if let Err(e) =
                                                self.queue.update_output_path(job.id, new_out)
                                            {
                                                self.status_banner = Some((BannerKind::Error, e));
                                            }
                                        }
                                    }
                                    if ui
                                        .add(colored_button("+ Output", SLATE_BTN, Some(CYAN_BRIGHT)))
                                        .on_hover_text("Tambah style output lain (misal MKV/MP4) dari file ini")
                                        .clicked()
                                    {
                                        stage_action = Some((job.id, false));
                                    }
                                    if ui
                                        .add(colored_button("Edit", CYAN_FILL, Some(CYAN_BRIGHT)))
                                        .on_hover_text(
                                            "Keluarkan dari queue & buka ulang halaman Setup Template",
                                        )
                                        .clicked()
                                    {
                                        stage_action = Some((job.id, true));
                                    }
                                    let can_down = Some(job.id) != last_pending;
                                    if ui
                                        .add_enabled(can_down, colored_button("Turun", SLATE_BTN, None))
                                        .clicked()
                                    {
                                        self.queue.move_down(job.id);
                                    }
                                    let can_up = Some(job.id) != first_pending;
                                    if ui
                                        .add_enabled(can_up, colored_button("Naik", SLATE_BTN, None))
                                        .clicked()
                                    {
                                        self.queue.move_up(job.id);
                                    }
                                    if ui
                                        .add_enabled(can_up, colored_button("Top", SLATE_BTN, None))
                                        .clicked()
                                    {
                                        self.queue.move_to_top(job.id);
                                    }
                                }
                                JobStatus::Running(prog) => {
                                    if ui
                                        .add(colored_button("Batalkan", RED_FILL, Some(RED_BRIGHT)))
                                        .clicked()
                                    {
                                        self.queue.cancel_or_remove(job.id);
                                    }
                                    if ui
                                        .add(colored_button("+ Output", SLATE_BTN, Some(CYAN_BRIGHT)))
                                        .on_hover_text("Tambah style output lain dari file ini ke antrean")
                                        .clicked()
                                    {
                                        stage_action = Some((job.id, false));
                                    }
                                    if prog.is_paused {
                                        if ui
                                            .add(colored_button(
                                                "> Resume",
                                                GREEN_FILL,
                                                Some(GREEN_BRIGHT),
                                            ))
                                            .clicked()
                                        {
                                            if let Err(e) = self.queue.resume_active() {
                                                self.status_banner = Some((BannerKind::Error, e));
                                            }
                                        }
                                    } else if ui
                                        .add(colored_button(
                                            "|| Pause",
                                            YELLOW_FILL,
                                            Some(YELLOW_BRIGHT),
                                        ))
                                        .clicked()
                                    {
                                        if let Err(e) = self.queue.pause_active() {
                                            self.status_banner = Some((BannerKind::Error, e));
                                        }
                                    }
                                    ui.label(
                                        egui::RichText::new(format!("{:.1}% | {}", prog.pct, prog.speed))
                                            .color(if prog.is_paused { YELLOW_BRIGHT } else { CYAN_BRIGHT })
                                            .strong(),
                                    );
                                }
                                JobStatus::Done {
                                    elapsed_secs,
                                    out_bytes,
                                } => {
                                    if ui
                                        .add(colored_button("Hapus", SLATE_BTN, None))
                                        .clicked()
                                    {
                                        self.queue.cancel_or_remove(job.id);
                                    }
                                    if ui
                                        .add(colored_button("+ Output", SLATE_BTN, Some(CYAN_BRIGHT)))
                                        .on_hover_text("Encode ulang file ini ke style output lain")
                                        .clicked()
                                    {
                                        stage_action = Some((job.id, false));
                                    }
                                    if ui
                                        .add(colored_button("Buka Folder", GREEN_FILL, Some(GREEN_BRIGHT)))
                                        .clicked()
                                    {
                                        open_in_explorer(&job.output_path);
                                    }
                                    ui.label(
                                        egui::RichText::new(format!(
                                            "{} | {} -> {}",
                                            format_duration(*elapsed_secs),
                                            format_bytes(job.media.size_bytes),
                                            format_bytes(*out_bytes)
                                        ))
                                        .color(GREEN_BRIGHT),
                                    );
                                }
                                JobStatus::Cancelled | JobStatus::Failed(_) => {
                                    if ui
                                        .add(colored_button("Hapus", SLATE_BTN, None))
                                        .clicked()
                                    {
                                        self.queue.cancel_or_remove(job.id);
                                    }
                                    if ui
                                        .add(colored_button("Edit", CYAN_FILL, Some(CYAN_BRIGHT)))
                                        .on_hover_text("Edit ulang setup item ini")
                                        .clicked()
                                    {
                                        stage_action = Some((job.id, true));
                                    }
                                    if ui
                                        .add(colored_button("Ulangi", GREEN_FILL, Some(GREEN_BRIGHT)))
                                        .clicked()
                                    {
                                        self.queue.retry_job(job.id);
                                    }
                                }
                            }
                        });
                    });

                    let audio_desc: Vec<String> = job
                        .plan
                        .audio_tracks
                        .iter()
                        .map(|a| {
                            let tag = match a.action {
                                AudioAction::Copy => "copy",
                                AudioAction::TranscodeAac { .. } => "aac",
                            };
                            format!("{}({})", a.lang_code, tag)
                        })
                        .collect();
                    let sub_desc = match &job.plan.subtitle {
                        SubtitlePlan::BurnIn { title, .. } => format!("Burn-In: {}", title),
                        SubtitlePlan::CopyAll {
                            tracks,
                            default_output_pos,
                        } => {
                            let def = default_output_pos
                                .and_then(|p| tracks[p].title.as_deref())
                                .unwrap_or("-");
                            format!("Copy {} sub (Default: {})", tracks.len(), def)
                        }
                        SubtitlePlan::None => "Tanpa subtitle".to_string(),
                    };
                    let v_codec = if job.plan.video.remux_copy {
                        "Copy".to_string()
                    } else {
                        format!(
                            "{} CRF {} ({})",
                            job.plan.video.video_codec.short_label(),
                            job.plan.video.crf,
                            job.plan.video.preset
                        )
                    };
                    let v_tag = job
                        .plan
                        .video
                        .video_title
                        .as_deref()
                        .map(|t| format!(" | Track: \"{}\"", t))
                        .unwrap_or_default();

                    ui.label(
                        egui::RichText::new(format!(
                            "   -> {} ({}) | {}{} | Audio: [{}] | {}",
                            out_name,
                            job.output_path
                                .parent()
                                .map(|p| p.display().to_string())
                                .unwrap_or_default(),
                            v_codec,
                            v_tag,
                            audio_desc.join(", "),
                            sub_desc
                        ))
                        .size(14.0)
                        .color(TEXT_SOFT),
                    );

                    if let JobStatus::Failed(err) = &job.status {
                        ui.label(
                            egui::RichText::new(format!("   Error: {}", err))
                                .color(RED_BRIGHT)
                                .strong(),
                        );
                    }
                });
            ui.add_space(4.0);
        }

        if let Some((id, is_edit)) = stage_action {
            self.open_job_in_staging(id, is_edit);
        }
    }
}

fn update_batch_dir_for_format(files: &mut [StagedFile], format: OutputFormat, new_dir: &Path) {
    for f in files.iter_mut() {
        for (t_idx, tpl) in PresetTemplate::ALL.iter().enumerate() {
            if tpl.format() == format {
                if let Some(fname) = f.output_paths[t_idx]
                    .file_name()
                    .map(|n| n.to_os_string())
                {
                    f.output_paths[t_idx] = new_dir.join(fname);
                }
            }
        }
    }
}

fn draw_staged_file_card(
    ui: &mut egui::Ui,
    idx: usize,
    f: &mut StagedFile,
    chosen_templates: &[(usize, PresetTemplate)],
    has_mp4: bool,
    has_mkv: bool,
    show_editable_output: bool,
) {
    let fname = f
        .input_path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("video");
    let res = f
        .media
        .video_streams
        .first()
        .map(|v| format!("{}x{}", v.width, v.height))
        .unwrap_or_else(|| "?".into());

    egui::Frame::group(ui.style())
        .fill(egui::Color32::from_rgb(18, 22, 30))
        .stroke(egui::Stroke::new(1.0_f32, egui::Color32::from_rgb(52, 65, 84)))
        .show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    egui::RichText::new(format!("[{}] {}", idx + 1, fname))
                        .strong()
                        .color(TEXT_WHITE),
                );
                ui.label(
                    egui::RichText::new(format!(
                        "{} | {} | {} audio | {} sub | {} chapters",
                        res,
                        format_duration(f.media.duration_secs),
                        f.media.audio_streams.len(),
                        f.media.subtitle_streams.len(),
                        f.media.chapter_count
                    ))
                    .size(14.0)
                    .color(TEXT_SOFT),
                );
            });

            if show_editable_output {
                for &(t_idx, tpl) in chosen_templates {
                    let mut out_name = f.output_paths[t_idx]
                        .file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or("output")
                        .to_string();
                    ui.horizontal(|ui| {
                        let tag = if tpl == PresetTemplate::AnimeMkvRemux {
                            "Output [MKV Remux]:".to_string()
                        } else {
                            format!(
                                "Output [{} {}]:",
                                tpl.format().ext().to_ascii_uppercase(),
                                tpl.video_codec().short_label()
                            )
                        };
                        ui.label(egui::RichText::new(tag).color(CYAN_BRIGHT));
                        if ui
                            .add_sized([320.0, 28.0], egui::TextEdit::singleline(&mut out_name))
                            .changed()
                        {
                            let parent = f.output_paths[t_idx]
                                .parent()
                                .unwrap_or_else(|| Path::new("."))
                                .to_path_buf();
                            f.output_paths[t_idx] = parent.join(&out_name);
                        }
                        if ui
                            .add(colored_button("Save As...", CYAN_FILL, Some(CYAN_BRIGHT)))
                            .clicked()
                        {
                            if let Some(chosen) =
                                open_save_dialog_for(&f.output_paths[t_idx], tpl.format())
                            {
                                f.output_paths[t_idx] = chosen;
                            }
                        }
                    });
                }
            }

            if has_mp4 {
                ui.horizontal_wrapped(|ui| {
                    ui.label(egui::RichText::new("Audio MP4:").color(TEXT_WHITE));
                    let selected_label = f
                        .selections
                        .mp4_audio_pos
                        .and_then(|p| f.media.audio_streams.get(p))
                        .map(format_audio_summary)
                        .unwrap_or_else(|| "Pilih Track Audio...".to_string());
                    let missing_jp = f
                        .selections
                        .mp4_audio_pos
                        .and_then(|p| f.media.audio_streams.get(p))
                        .map(|a| a.lang_class != LanguageClass::Japanese)
                        .unwrap_or(true);
                    if missing_jp {
                        ui.label(
                            egui::RichText::new("[!] Non-JP:")
                                .color(YELLOW_BRIGHT)
                                .strong(),
                        );
                    }
                    egui::ComboBox::from_id_salt(format!("mp4_aud_{}", idx))
                        .selected_text(selected_label)
                        .show_ui(ui, |ui| {
                            for (i, a) in f.media.audio_streams.iter().enumerate() {
                                ui.selectable_value(
                                    &mut f.selections.mp4_audio_pos,
                                    Some(i),
                                    format_audio_summary(a),
                                );
                            }
                        });
                });

                ui.horizontal_wrapped(|ui| {
                    ui.label(egui::RichText::new("Burn-In Sub MP4:").color(TEXT_WHITE));
                    let selected_sub = f
                        .selections
                        .mp4_sub_pos
                        .and_then(|p| f.media.subtitle_streams.get(p))
                        .map(format_sub_summary)
                        .unwrap_or_else(|| "Pilih Subtitle...".to_string());
                    let missing_id = f
                        .selections
                        .mp4_sub_pos
                        .and_then(|p| f.media.subtitle_streams.get(p))
                        .map(|s| s.lang_class != LanguageClass::Indonesian)
                        .unwrap_or(true);
                    if missing_id {
                        ui.label(
                            egui::RichText::new("[!] Non-ID:")
                                .color(YELLOW_BRIGHT)
                                .strong(),
                        );
                    }
                    egui::ComboBox::from_id_salt(format!("mp4_sub_{}", idx))
                        .selected_text(selected_sub)
                        .show_ui(ui, |ui| {
                            for (i, s) in f.media.subtitle_streams.iter().enumerate() {
                                ui.selectable_value(
                                    &mut f.selections.mp4_sub_pos,
                                    Some(i),
                                    format_sub_summary(s),
                                );
                            }
                        });
                });
            }

            if has_mkv {
                let mut base_order = Vec::new();
                for a in &f.media.audio_streams {
                    if a.lang_class == LanguageClass::Indonesian {
                        base_order.push(format!("ID(#{})", a.index));
                    }
                }
                for a in &f.media.audio_streams {
                    if a.lang_class == LanguageClass::Japanese {
                        base_order.push(format!("JP(#{})", a.index));
                    }
                }
                for a in &f.media.audio_streams {
                    if a.lang_class == LanguageClass::English {
                        base_order.push(format!("EN(#{})", a.index));
                    }
                }
                let def_sub = crate::planner::pick_mkv_default_subtitle(&f.media.subtitle_streams)
                    .and_then(|p| f.media.subtitle_streams.get(p))
                    .map(|s| {
                        format!(
                            "#{} \"{}\"",
                            s.index,
                            s.title.as_deref().unwrap_or("Bahasa Indonesia")
                        )
                    })
                    .unwrap_or_else(|| "Tidak ada sub ID".into());
                ui.label(
                    egui::RichText::new(format!(
                        "MKV Video: \"JinwooStream\" | Audio: [{}] | Subtitle: {} track (Default: {})",
                        base_order.join(" -> "),
                        f.media.subtitle_streams.len(),
                        def_sub
                    ))
                    .size(14.0)
                    .color(CYAN_BRIGHT),
                );

                if !f.selections.mkv_extra_audio_flags.is_empty() {
                    ui.add_space(3.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            egui::RichText::new(
                                "[!] Audio MKV selain ID/JP/EN (centang jika diikutsertakan):",
                            )
                            .color(YELLOW_BRIGHT)
                            .strong(),
                        );
                        if ui
                            .add(colored_button("Ikutkan Semua", SLATE_BTN, Some(YELLOW_BRIGHT)))
                            .clicked()
                        {
                            for (_, flag) in f.selections.mkv_extra_audio_flags.iter_mut() {
                                *flag = true;
                            }
                        }
                        if ui
                            .add(colored_button("Buang Semua", SLATE_BTN, None))
                            .clicked()
                        {
                            for (_, flag) in f.selections.mkv_extra_audio_flags.iter_mut() {
                                *flag = false;
                            }
                        }
                    });
                    for (pos, flag) in f.selections.mkv_extra_audio_flags.iter_mut() {
                        if let Some(a) = f.media.audio_streams.get(*pos) {
                            ui.checkbox(flag, format_audio_summary(a));
                        }
                    }
                }
            }
        });
    ui.add_space(4.0);
}
