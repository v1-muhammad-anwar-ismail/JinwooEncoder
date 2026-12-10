use std::path::PathBuf;
use std::process::Child;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;

use eframe::egui;

use crate::planner::{EncodeConfig, EncodePlan, GuiSelections, PresetTemplate};
use crate::probe::MediaInfo;
use crate::runner::{
    EncodeOutcome, PauseTracker, ProgressSnapshot, ToolPaths, execute_encode_cancellable,
};
use crate::win_proc;

#[derive(Debug, Clone)]
pub enum JobStatus {
    Pending,
    Running(ProgressSnapshot),
    Done {
        elapsed_secs: f64,
        out_bytes: u64,
    },
    Cancelled,
    Failed(String),
}

#[derive(Debug, Clone)]
pub struct QueueJob {
    pub id: u64,
    pub input_path: PathBuf,
    pub output_path: PathBuf,
    pub template: PresetTemplate,
    pub config: EncodeConfig,
    pub selections: GuiSelections,
    pub is_interlaced: bool,
    pub media: MediaInfo,
    pub plan: EncodePlan,
    pub status: JobStatus,
}

#[derive(Debug, Clone)]
pub struct NewQueueJob {
    pub input_path: PathBuf,
    pub output_path: PathBuf,
    pub template: PresetTemplate,
    pub config: EncodeConfig,
    pub selections: GuiSelections,
    pub is_interlaced: bool,
    pub media: MediaInfo,
    pub plan: EncodePlan,
}

impl QueueJob {
    pub fn is_pending(&self) -> bool {
        matches!(self.status, JobStatus::Pending)
    }

    pub fn is_running(&self) -> bool {
        matches!(self.status, JobStatus::Running(_))
    }
}

pub struct QueueState {
    pub next_id: u64,
    pub items: Vec<QueueJob>,
    pub queue_running: bool,
    pub is_paused: bool,
    pub batch_had_completion: bool,
    pub last_stopped_by_cancel: bool,
    pub done_trigger_seq: u64,
    pub logs: Vec<String>,
    pub repaint_ctx: Option<egui::Context>,
}

impl QueueState {
    fn new() -> Self {
        Self {
            next_id: 1,
            items: Vec::new(),
            queue_running: false,
            is_paused: false,
            batch_had_completion: false,
            last_stopped_by_cancel: false,
            done_trigger_seq: 0,
            logs: Vec::new(),
            repaint_ctx: None,
        }
    }

    fn push_log(&mut self, msg: String) {
        if self.logs.len() >= 200 {
            self.logs.remove(0);
        }
        self.logs.push(msg);
    }

    fn request_repaint(&self) {
        if let Some(ctx) = &self.repaint_ctx {
            ctx.request_repaint();
        }
    }
}

#[derive(Clone)]
pub struct QueueController {
    inner: Arc<(Mutex<QueueState>, Condvar)>,
    active_child: Arc<Mutex<Option<Child>>>,
    cancel_active_flag: Arc<AtomicBool>,
    pause_tracker: Arc<Mutex<PauseTracker>>,
}

#[derive(Debug, Clone)]
pub struct QueueSnapshot {
    pub items: Vec<QueueJob>,
    pub queue_running: bool,
    pub is_paused: bool,
    pub done_trigger_seq: u64,
    pub logs: Vec<String>,
}

impl QueueController {
    pub fn spawn(tools: ToolPaths) -> Self {
        let inner = Arc::new((Mutex::new(QueueState::new()), Condvar::new()));
        let active_child = Arc::new(Mutex::new(None));
        let cancel_active_flag = Arc::new(AtomicBool::new(false));
        let pause_tracker = Arc::new(Mutex::new(PauseTracker::default()));

        let worker_inner = Arc::clone(&inner);
        let worker_child = Arc::clone(&active_child);
        let worker_cancel = Arc::clone(&cancel_active_flag);
        let worker_pause = Arc::clone(&pause_tracker);

        thread::spawn(move || {
            worker_loop(
                tools,
                worker_inner,
                worker_child,
                worker_cancel,
                worker_pause,
            );
        });

        Self {
            inner,
            active_child,
            cancel_active_flag,
            pause_tracker,
        }
    }

    pub fn set_repaint_ctx(&self, ctx: egui::Context) {
        if let Ok(mut state) = self.inner.0.lock() {
            state.repaint_ctx = Some(ctx);
        }
    }

    pub fn snapshot(&self) -> QueueSnapshot {
        let guard = self.inner.0.lock().expect("queue lock");
        QueueSnapshot {
            items: guard.items.clone(),
            queue_running: guard.queue_running,
            is_paused: guard.is_paused,
            done_trigger_seq: guard.done_trigger_seq,
            logs: guard.logs.clone(),
        }
    }

    pub fn log_message(&self, msg: impl Into<String>) {
        if let Ok(mut guard) = self.inner.0.lock() {
            guard.push_log(msg.into());
            guard.request_repaint();
        }
    }

    pub fn add_job(&self, spec: NewQueueJob) -> u64 {
        let (lock, cvar) = &*self.inner;
        let mut guard = lock.lock().expect("queue lock");
        let id = guard.next_id;
        guard.next_id += 1;
        let file_name = spec
            .input_path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("file")
            .to_string();
        let tpl_name = spec.template.name();
        guard.items.push(QueueJob {
            id,
            input_path: spec.input_path,
            output_path: spec.output_path,
            template: spec.template,
            config: spec.config,
            selections: spec.selections,
            is_interlaced: spec.is_interlaced,
            media: spec.media,
            plan: spec.plan,
            status: JobStatus::Pending,
        });
        guard.push_log(format!("[Queue #{}] Ditambahkan: {} ({})", id, file_name, tpl_name));
        guard.request_repaint();
        cvar.notify_all();
        id
    }

    pub fn take_for_edit(&self, id: u64) -> Result<QueueJob, String> {
        let (lock, _) = &*self.inner;
        let mut guard = lock.lock().expect("queue lock");
        let Some(pos) = guard.items.iter().position(|j| j.id == id) else {
            return Err("Item queue tidak ditemukan.".into());
        };
        if guard.items[pos].is_running() {
            return Err("Tidak bisa mengedit item yang sedang berjalan; batalkan terlebih dahulu.".into());
        }
        let job = guard.items.remove(pos);
        let fname = job
            .input_path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("file")
            .to_string();
        guard.push_log(format!("[Queue #{}] Dikeluarkan untuk diedit: {}", id, fname));
        guard.request_repaint();
        Ok(job)
    }

    pub fn clone_for_other_output(&self, id: u64) -> Result<QueueJob, String> {
        let (lock, _) = &*self.inner;
        let guard = lock.lock().expect("queue lock");
        guard
            .items
            .iter()
            .find(|j| j.id == id)
            .cloned()
            .ok_or_else(|| "Item queue tidak ditemukan.".into())
    }

    pub fn start_queue(&self) {
        let (lock, cvar) = &*self.inner;
        let mut guard = lock.lock().expect("queue lock");
        guard.queue_running = true;
        guard.is_paused = false;
        guard.batch_had_completion = false;
        guard.last_stopped_by_cancel = false;
        guard.push_log("[Queue] Antrean dimulai.".to_string());
        guard.request_repaint();
        cvar.notify_all();
    }

    pub fn pause_active(&self) -> Result<(), String> {
        if let Ok(child_guard) = self.active_child.lock() {
            if let Some(child) = child_guard.as_ref() {
                win_proc::suspend_pid(child.id())?;
            }
        }
        if let Ok(mut pt) = self.pause_tracker.lock() {
            pt.mark_paused();
        }
        let (lock, _) = &*self.inner;
        let mut guard = lock.lock().expect("queue lock");
        guard.is_paused = true;
        for item in guard.items.iter_mut() {
            if let JobStatus::Running(snap) = &mut item.status {
                snap.is_paused = true;
            }
        }
        guard.push_log("[Queue] Encode dijeda (Pause).".to_string());
        guard.request_repaint();
        Ok(())
    }

    pub fn resume_active(&self) -> Result<(), String> {
        if let Ok(child_guard) = self.active_child.lock() {
            if let Some(child) = child_guard.as_ref() {
                win_proc::resume_pid(child.id())?;
            }
        }
        if let Ok(mut pt) = self.pause_tracker.lock() {
            pt.mark_resumed();
        }
        let (lock, cvar) = &*self.inner;
        let mut guard = lock.lock().expect("queue lock");
        guard.is_paused = false;
        guard.queue_running = true;
        for item in guard.items.iter_mut() {
            if let JobStatus::Running(snap) = &mut item.status {
                snap.is_paused = false;
            }
        }
        guard.push_log("[Queue] Encode dilanjutkan (Resume).".to_string());
        guard.request_repaint();
        cvar.notify_all();
        Ok(())
    }

    pub fn move_up(&self, id: u64) {
        let (lock, _) = &*self.inner;
        let mut guard = lock.lock().expect("queue lock");
        let Some(pos) = guard.items.iter().position(|j| j.id == id && j.is_pending()) else {
            return;
        };
        if let Some(prev_pending) = guard.items[..pos].iter().rposition(|j| j.is_pending()) {
            guard.items.swap(pos, prev_pending);
            guard.request_repaint();
        }
    }

    pub fn move_down(&self, id: u64) {
        let (lock, _) = &*self.inner;
        let mut guard = lock.lock().expect("queue lock");
        let Some(pos) = guard.items.iter().position(|j| j.id == id && j.is_pending()) else {
            return;
        };
        if let Some(rel_next) = guard.items[pos + 1..].iter().position(|j| j.is_pending()) {
            let next_pending = pos + 1 + rel_next;
            guard.items.swap(pos, next_pending);
            guard.request_repaint();
        }
    }

    pub fn move_to_top(&self, id: u64) {
        let (lock, _) = &*self.inner;
        let mut guard = lock.lock().expect("queue lock");
        let Some(pos) = guard.items.iter().position(|j| j.id == id && j.is_pending()) else {
            return;
        };
        if let Some(first_pending) = guard.items.iter().position(|j| j.is_pending()) {
            if first_pending < pos {
                let job = guard.items.remove(pos);
                guard.items.insert(first_pending, job);
                guard.request_repaint();
            }
        }
    }

    pub fn update_output_path(&self, id: u64, new_output: PathBuf) -> Result<(), String> {
        let (lock, _) = &*self.inner;
        let mut guard = lock.lock().expect("queue lock");
        let Some(job) = guard.items.iter_mut().find(|j| j.id == id) else {
            return Err("Item queue tidak ditemukan.".into());
        };
        if !job.is_pending() {
            return Err("Path output hanya bisa diubah saat status masih Pending.".into());
        }
        if job.input_path == new_output {
            return Err("Path output tidak boleh sama dengan file input.".into());
        }
        job.output_path = new_output.clone();
        guard.push_log(format!("[Queue #{}] Output diubah -> {}", id, new_output.display()));
        guard.request_repaint();
        Ok(())
    }

    pub fn cancel_or_remove(&self, id: u64) {
        let (lock, cvar) = &*self.inner;
        let mut should_kill_child = false;
        {
            let mut guard = lock.lock().expect("queue lock");
            let Some(pos) = guard.items.iter().position(|j| j.id == id) else {
                return;
            };
            match &guard.items[pos].status {
                JobStatus::Pending => {
                    guard.items[pos].status = JobStatus::Cancelled;
                    guard.push_log(format!("[Queue #{}] Antrean dibatalkan.", id));
                }
                JobStatus::Running(_) => {
                    self.cancel_active_flag.store(true, Ordering::SeqCst);
                    should_kill_child = true;
                    guard.push_log(format!("[Queue #{}] Membatalkan proses encode aktif...", id));
                }
                JobStatus::Done { .. } | JobStatus::Cancelled | JobStatus::Failed(_) => {
                    guard.items.remove(pos);
                }
            }
            guard.request_repaint();
            cvar.notify_all();
        }

        if should_kill_child {
            if let Ok(mut pt) = self.pause_tracker.lock() {
                pt.mark_resumed();
            }
            if let Ok(mut child_guard) = self.active_child.lock() {
                if let Some(child) = child_guard.as_mut() {
                    let _ = win_proc::resume_pid(child.id());
                    let _ = child.kill();
                }
            }
        }
    }

    pub fn retry_job(&self, id: u64) {
        let (lock, cvar) = &*self.inner;
        let mut guard = lock.lock().expect("queue lock");
        if let Some(job) = guard.items.iter_mut().find(|j| j.id == id) {
            if matches!(job.status, JobStatus::Cancelled | JobStatus::Failed(_)) {
                job.status = JobStatus::Pending;
                guard.push_log(format!("[Queue #{}] Dimasukkan kembali ke antrean Pending.", id));
                guard.request_repaint();
                cvar.notify_all();
            }
        }
    }

    pub fn clear_finished(&self) {
        let (lock, _) = &*self.inner;
        let mut guard = lock.lock().expect("queue lock");
        guard
            .items
            .retain(|j| j.is_pending() || j.is_running());
        guard.request_repaint();
    }
}

fn worker_loop(
    tools: ToolPaths,
    inner: Arc<(Mutex<QueueState>, Condvar)>,
    active_child: Arc<Mutex<Option<Child>>>,
    cancel_active_flag: Arc<AtomicBool>,
    pause_tracker: Arc<Mutex<PauseTracker>>,
) {
    let (lock, cvar) = &*inner;
    loop {
        let next_job = {
            let mut guard = lock.lock().expect("queue lock");
            loop {
                if guard.queue_running && !guard.is_paused {
                    if let Some(pos) = guard.items.iter().position(|j| j.is_pending()) {
                        guard.items[pos].status = JobStatus::Running(ProgressSnapshot {
                            pct: 0.0,
                            shown_time_secs: 0.0,
                            duration_secs: guard.items[pos].media.duration_secs,
                            elapsed_secs: 0.0,
                            eta_secs: 0.0,
                            fps: "0.0".into(),
                            speed: "0.0x".into(),
                            out_bytes: 0,
                            stage: "Memulai...".into(),
                            is_paused: false,
                        });
                        guard.request_repaint();
                        break guard.items[pos].clone();
                    }
                    // Queue drained
                    guard.queue_running = false;
                    guard.is_paused = false;
                    if guard.batch_had_completion && !guard.last_stopped_by_cancel {
                        guard.done_trigger_seq = guard.done_trigger_seq.saturating_add(1);
                    }
                    guard.batch_had_completion = false;
                    guard.last_stopped_by_cancel = false;
                    guard.push_log("[Queue] Semua antrean selesai diproses.".to_string());
                    guard.request_repaint();
                }
                guard = cvar.wait(guard).expect("condvar wait");
            }
        };

        cancel_active_flag.store(false, Ordering::SeqCst);
        if let Ok(mut pt) = pause_tracker.lock() {
            pt.reset();
        }

        let job_id = next_job.id;
        let inner_prog = Arc::clone(&inner);
        let res = execute_encode_cancellable(
            &tools,
            &next_job.input_path,
            &next_job.output_path,
            &next_job.media,
            &next_job.plan,
            &active_child,
            &cancel_active_flag,
            &pause_tracker,
            |snap| {
                if let Ok(mut guard) = inner_prog.0.lock() {
                    if let Some(item) = guard.items.iter_mut().find(|j| j.id == job_id) {
                        if item.is_running() {
                            item.status = JobStatus::Running(snap);
                        }
                    }
                    guard.request_repaint();
                }
            },
        );

        let mut guard = lock.lock().expect("queue lock");
        guard.is_paused = false;
        let pos_opt = guard.items.iter().position(|j| j.id == job_id);
        match res {
            Ok(EncodeOutcome::Finished {
                elapsed_secs,
                out_bytes,
                notes,
            }) => {
                if let Some(pos) = pos_opt {
                    guard.items[pos].status = JobStatus::Done {
                        elapsed_secs,
                        out_bytes,
                    };
                }
                guard.batch_had_completion = true;
                guard.last_stopped_by_cancel = false;
                guard.push_log(format!(
                    "[Queue #{}] Selesai -> {}",
                    job_id,
                    next_job.output_path.display()
                ));
                if !notes.is_empty() {
                    guard.push_log(format!("[Queue #{}] FFmpeg: {}", job_id, notes));
                }
            }
            Ok(EncodeOutcome::Cancelled) => {
                if let Some(pos) = pos_opt {
                    guard.items[pos].status = JobStatus::Cancelled;
                }
                guard.last_stopped_by_cancel = true;
                guard.push_log(format!("[Queue #{}] Dibatalkan.", job_id));
            }
            Err(err) => {
                if let Some(pos) = pos_opt {
                    guard.items[pos].status = JobStatus::Failed(err.clone());
                }
                guard.last_stopped_by_cancel = false;
                guard.push_log(format!("[Queue #{}] Gagal: {}", job_id, err));
            }
        }
        guard.request_repaint();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::planner::{ContentKind, EncodeConfig, ExtraAudioPolicy, GuiSelections, MemoryProfile, OutputFormat, VideoCodec, build_plan_direct};
    use crate::probe::{AudioStream, LanguageClass, SubtitleStream, VideoStream};

    fn sample_media_and_plan() -> (MediaInfo, EncodeConfig, GuiSelections, EncodePlan) {
        let media = MediaInfo {
            duration_secs: 120.0,
            size_bytes: 50_000_000,
            format_name: "matroska,webm".into(),
            video_streams: vec![VideoStream {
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
            }],
            audio_streams: vec![AudioStream {
                index: 1,
                codec_name: "aac".into(),
                channels: 2,
                sample_rate: 48000,
                bit_rate: Some(192000),
                language: Some("jpn".into()),
                title: Some("Japanese".into()),
                lang_class: LanguageClass::Japanese,
                is_default: true,
            }],
            subtitle_streams: vec![SubtitleStream {
                index: 2,
                codec_name: "ass".into(),
                language: Some("ind".into()),
                title: Some("Bahasa Indonesia".into()),
                lang_class: LanguageClass::Indonesian,
                is_default: false,
                is_forced: false,
                is_text_based: true,
                is_image_based: false,
            }],
            attachment_count: 0,
            chapter_count: 2,
        };
        let cfg = EncodeConfig {
            format: OutputFormat::Mp4,
            content: ContentKind::Anime,
            video_codec: VideoCodec::H264,
            crf: Some(22),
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
        };
        let sel = GuiSelections::from_media(&media);
        let plan = build_plan_direct(&media, &cfg, false, 8, &sel).unwrap();
        (media, cfg, sel, plan)
    }

    #[test]
    fn queue_can_reorder_edit_and_cancel_pending_jobs() {
        let dummy_tools = ToolPaths {
            ffmpeg: PathBuf::from("ffmpeg.exe"),
            ffprobe: PathBuf::from("ffprobe.exe"),
        };
        let q = QueueController::spawn(dummy_tools);
        let (m, c, s, p) = sample_media_and_plan();

        let make_spec = |inp: &str, out: &str| NewQueueJob {
            input_path: inp.into(),
            output_path: out.into(),
            template: PresetTemplate::AnimeMp4,
            config: c.clone(),
            selections: s.clone(),
            is_interlaced: false,
            media: m.clone(),
            plan: p.clone(),
        };

        let id1 = q.add_job(make_spec("a.mkv", "a.mp4"));
        let id2 = q.add_job(make_spec("b.mkv", "b.mp4"));
        let id3 = q.add_job(make_spec("c.mkv", "c.mp4"));

        q.move_to_top(id3);
        let snap = q.snapshot();
        let ids: Vec<u64> = snap.items.iter().map(|i| i.id).collect();
        assert_eq!(ids, vec![id3, id1, id2]);

        q.move_down(id3);
        let ids2: Vec<u64> = q.snapshot().items.iter().map(|i| i.id).collect();
        assert_eq!(ids2, vec![id1, id3, id2]);

        q.update_output_path(id2, PathBuf::from("b_custom.mp4")).unwrap();
        assert_eq!(q.snapshot().items[2].output_path, PathBuf::from("b_custom.mp4"));

        let edited = q.take_for_edit(id3).unwrap();
        assert_eq!(edited.input_path, PathBuf::from("c.mkv"));
        assert_eq!(edited.config.effective_crf(), 22);
        assert_eq!(q.snapshot().items.len(), 2);

        q.cancel_or_remove(id2);
        assert!(matches!(q.snapshot().items[1].status, JobStatus::Cancelled));
    }

    #[test]
    fn queue_executes_and_cancels_running_ffmpeg_job() {
        use std::time::{Duration, Instant};
        use crate::probe::{new_hidden_cmd, probe_media};
        use crate::runner::{locate_tools, make_part_output_path};

        let Ok(tools) = locate_tools(None) else {
            return;
        };

        let tmp = std::env::temp_dir().join(format!("jinwoo_q_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();

        let src_long = tmp.join("long.mkv");
        let src_short = tmp.join("short.mkv");
        let out_done = tmp.join("done.mp4");
        let out_cancel = tmp.join("cancel.mp4");

        let sub_path = tmp.join("sub.ass");
        std::fs::write(
            &sub_path,
            "[Script Info]\nScriptType: v4.00+\n[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\nDialogue: 0,0:00:00.00,0:00:05.00,Default,,0,0,0,,Test\n",
        )
        .unwrap();

        for (dst, dur, res) in [
            (&src_long, "15", "1920x1080"),
            (&src_short, "1", "640x360"),
        ] {
            let mk = new_hidden_cmd(&tools.ffmpeg)
                .args([
                    "-y", "-v", "error", "-f", "lavfi", "-i",
                    &format!("testsrc2=size={}:rate=24000/1001:duration={}", res, dur),
                    "-f", "lavfi", "-i", &format!("sine=frequency=440:sample_rate=48000:duration={}", dur),
                    "-i",
                ])
                .arg(&sub_path)
                .args([
                    "-map", "0:v", "-map", "1:a", "-map", "2:s",
                    "-c:v", "libx264", "-preset", "ultrafast", "-c:a", "aac",
                    "-metadata:s:a:0", "language=jpn",
                    "-c:s", "ass", "-metadata:s:s:0", "language=ind",
                ])
                .arg(dst)
                .output()
                .unwrap();
            assert!(mk.status.success(), "failed creating sample mkv");
        }

        let m_long = probe_media(&tools.ffprobe, &src_long).unwrap();
        let cfg_slow = PresetTemplate::AnimeMp4.to_config(Some(24), Some("medium"), MemoryProfile::Balanced, false);
        let sel_long = GuiSelections::from_media(&m_long);
        let plan_long = build_plan_direct(&m_long, &cfg_slow, false, 4, &sel_long).unwrap();

        let m_short = probe_media(&tools.ffprobe, &src_short).unwrap();
        let cfg_fast = PresetTemplate::AnimeMp4.to_config(Some(28), Some("ultrafast"), MemoryProfile::Balanced, false);
        let sel_short = GuiSelections::from_media(&m_short);
        let plan_short = build_plan_direct(&m_short, &cfg_fast, false, 4, &sel_short).unwrap();

        let q = QueueController::spawn(tools);
        let id_cancel = q.add_job(NewQueueJob {
            input_path: src_long,
            output_path: out_cancel.clone(),
            template: PresetTemplate::AnimeMp4,
            config: cfg_slow,
            selections: sel_long,
            is_interlaced: false,
            media: m_long,
            plan: plan_long,
        });
        let id_next = q.add_job(NewQueueJob {
            input_path: src_short,
            output_path: out_done.clone(),
            template: PresetTemplate::AnimeMp4,
            config: cfg_fast,
            selections: sel_short,
            is_interlaced: false,
            media: m_short,
            plan: plan_short,
        });

        q.start_queue();

        // Wait until id_cancel is actively encoding in FFmpeg, then cancel mid-flight!
        let deadline = Instant::now() + Duration::from_secs(15);
        while Instant::now() < deadline {
            let snap = q.snapshot();
            if let Some(j) = snap.items.iter().find(|j| j.id == id_cancel) {
                if let JobStatus::Running(p) = &j.status {
                    if p.stage == "Encoding" {
                        break;
                    }
                }
            }
            thread::sleep(Duration::from_millis(10));
        }
        q.cancel_or_remove(id_cancel);

        // Wait for queue to finish id_next
        let finish_deadline = Instant::now() + Duration::from_secs(30);
        while Instant::now() < finish_deadline {
            let snap = q.snapshot();
            let j1 = snap.items.iter().find(|j| j.id == id_cancel).unwrap();
            let j2 = snap.items.iter().find(|j| j.id == id_next).unwrap();
            if matches!(j1.status, JobStatus::Cancelled) && matches!(j2.status, JobStatus::Done { .. }) {
                break;
            }
            thread::sleep(Duration::from_millis(50));
        }

        let snap = q.snapshot();
        assert!(matches!(snap.items[0].status, JobStatus::Cancelled), "expected Cancelled, got {:?}", snap.items[0].status);
        assert!(matches!(snap.items[1].status, JobStatus::Done { .. }), "expected Done, got {:?}", snap.items[1].status);
        assert!(!out_cancel.exists());
        assert!(!make_part_output_path(&out_cancel).exists());
        assert!(out_done.is_file());

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn queue_can_pause_and_resume_running_ffmpeg_job() {
        use std::time::{Duration, Instant};
        use crate::probe::{new_hidden_cmd, probe_media};
        use crate::runner::locate_tools;

        let Ok(tools) = locate_tools(None) else {
            return;
        };

        let tmp = std::env::temp_dir().join(format!("jinwoo_pause_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();

        let src = tmp.join("src.mkv");
        let out = tmp.join("resumed.mp4");
        let sub_path = tmp.join("sub.ass");
        std::fs::write(
            &sub_path,
            "[Script Info]\nScriptType: v4.00+\n[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\nDialogue: 0,0:00:00.00,0:00:02.00,Default,,0,0,0,,Test\n",
        )
        .unwrap();

        let mk = new_hidden_cmd(&tools.ffmpeg)
            .args([
                "-y", "-v", "error", "-f", "lavfi", "-i",
                "testsrc2=size=1280x720:rate=24000/1001:duration=3",
                "-f", "lavfi", "-i", "sine=frequency=440:sample_rate=48000:duration=3",
                "-i",
            ])
            .arg(&sub_path)
            .args([
                "-map", "0:v", "-map", "1:a", "-map", "2:s",
                "-c:v", "libx264", "-preset", "ultrafast", "-c:a", "aac",
                "-metadata:s:a:0", "language=jpn",
                "-c:s", "ass", "-metadata:s:s:0", "language=ind",
            ])
            .arg(&src)
            .output()
            .unwrap();
        assert!(mk.status.success());

        let media = probe_media(&tools.ffprobe, &src).unwrap();
        let cfg = PresetTemplate::AnimeMp4.to_config(Some(24), Some("faster"), MemoryProfile::Balanced, false);
        let sel = GuiSelections::from_media(&media);
        let plan = build_plan_direct(&media, &cfg, false, 4, &sel).unwrap();

        let q = QueueController::spawn(tools);
        let id = q.add_job(NewQueueJob {
            input_path: src,
            output_path: out.clone(),
            template: PresetTemplate::AnimeMp4,
            config: cfg,
            selections: sel,
            is_interlaced: false,
            media,
            plan,
        });
        q.start_queue();

        // Wait until FFmpeg enters Encoding
        let deadline = Instant::now() + Duration::from_secs(15);
        while Instant::now() < deadline {
            let snap = q.snapshot();
            if let Some(j) = snap.items.iter().find(|j| j.id == id) {
                if let JobStatus::Running(p) = &j.status {
                    if p.stage == "Encoding" {
                        break;
                    }
                }
            }
            thread::sleep(Duration::from_millis(10));
        }

        q.pause_active().unwrap();
        assert!(q.snapshot().is_paused);
        thread::sleep(Duration::from_millis(250));
        assert!(q.snapshot().items[0].is_running());

        q.resume_active().unwrap();
        assert!(!q.snapshot().is_paused);

        let done_deadline = Instant::now() + Duration::from_secs(30);
        while Instant::now() < done_deadline {
            let snap = q.snapshot();
            if matches!(snap.items[0].status, JobStatus::Done { .. }) {
                break;
            }
            thread::sleep(Duration::from_millis(50));
        }

        assert!(matches!(q.snapshot().items[0].status, JobStatus::Done { .. }));
        assert!(out.is_file());
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn when_done_signal_fires_only_when_queue_drains_with_completed_job() {
        use std::time::{Duration, Instant};
        use crate::probe::{new_hidden_cmd, probe_media};
        use crate::runner::locate_tools;

        let Ok(tools) = locate_tools(None) else {
            return;
        };

        let tmp = std::env::temp_dir().join(format!("jinwoo_whendone_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();

        let src = tmp.join("src.mkv");
        let out1 = tmp.join("out1.mkv");
        let out2 = tmp.join("out2.mkv");
        let out3 = tmp.join("out3.mkv");
        let sub_path = tmp.join("sub.ass");
        std::fs::write(
            &sub_path,
            "[Script Info]\nScriptType: v4.00+\n[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\nDialogue: 0,0:00:00.00,0:00:01.50,Default,,0,0,0,,Test\n",
        )
        .unwrap();

        let mk = new_hidden_cmd(&tools.ffmpeg)
            .args([
                "-y", "-v", "error", "-f", "lavfi", "-i",
                "testsrc2=size=640x360:rate=24000/1001:duration=2",
                "-f", "lavfi", "-i", "sine=frequency=440:sample_rate=48000:duration=2",
                "-i",
            ])
            .arg(&sub_path)
            .args([
                "-map", "0:v", "-map", "1:a", "-map", "2:s",
                "-c:v", "libx264", "-preset", "ultrafast", "-c:a", "aac",
                "-metadata:s:a:0", "language=jpn",
                "-c:s", "ass", "-metadata:s:s:0", "language=ind",
            ])
            .arg(&src)
            .output()
            .unwrap();
        assert!(mk.status.success());

        let media = probe_media(&tools.ffprobe, &src).unwrap();
        let cfg = PresetTemplate::AnimeMkv.to_config(Some(28), Some("ultrafast"), MemoryProfile::Balanced, false);
        let sel = GuiSelections::from_media(&media);
        let plan = build_plan_direct(&media, &cfg, false, 4, &sel).unwrap();

        let q = QueueController::spawn(tools);
        assert_eq!(q.snapshot().done_trigger_seq, 0);

        let id1 = q.add_job(NewQueueJob {
            input_path: src.clone(),
            output_path: out1.clone(),
            template: PresetTemplate::AnimeMkv,
            config: cfg.clone(),
            selections: sel.clone(),
            is_interlaced: false,
            media: media.clone(),
            plan: plan.clone(),
        });
        let id2 = q.add_job(NewQueueJob {
            input_path: src.clone(),
            output_path: out2.clone(),
            template: PresetTemplate::AnimeMkv,
            config: cfg.clone(),
            selections: sel.clone(),
            is_interlaced: false,
            media: media.clone(),
            plan: plan.clone(),
        });

        q.start_queue();

        // While job #1 is Done and job #2 not yet drained, done_trigger_seq must remain 0
        let deadline = Instant::now() + Duration::from_secs(30);
        while Instant::now() < deadline {
            let s = q.snapshot();
            if matches!(s.items.iter().find(|j| j.id == id1).unwrap().status, JobStatus::Done { .. })
                && s.queue_running
            {
                assert_eq!(s.done_trigger_seq, 0);
            }
            if !s.queue_running
                && matches!(s.items.iter().find(|j| j.id == id2).unwrap().status, JobStatus::Done { .. })
            {
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(q.snapshot().done_trigger_seq, 1);

        // Now add a job, start queue, cancel it manually -> done_trigger_seq must stay 1
        let id3 = q.add_job(NewQueueJob {
            input_path: src,
            output_path: out3,
            template: PresetTemplate::AnimeMkv,
            config: cfg,
            selections: sel,
            is_interlaced: false,
            media,
            plan,
        });
        q.start_queue();
        let wait_start = Instant::now() + Duration::from_secs(10);
        while Instant::now() < wait_start {
            if q.snapshot().items.iter().any(|j| j.id == id3 && j.is_running()) {
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        q.cancel_or_remove(id3);

        let wait_drain = Instant::now() + Duration::from_secs(10);
        while Instant::now() < wait_drain {
            if !q.snapshot().queue_running {
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(q.snapshot().done_trigger_seq, 1);

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
