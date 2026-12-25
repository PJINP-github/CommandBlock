use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use eframe::egui;

use command_block::journal;
use command_block::voice::{
    self, Board, MatchMode, ToggleGuard, VoiceSettings, command_text, command_too_long,
};

const BACKGROUND: egui::Color32 = egui::Color32::from_rgb(28, 28, 30);
const BORDER: egui::Color32 = egui::Color32::from_rgb(48, 54, 61);
const FIELD: egui::Color32 = egui::Color32::from_rgb(22, 22, 24);
const MUTED: egui::Color32 = egui::Color32::from_rgb(139, 148, 158);
const STATUS: egui::Color32 = egui::Color32::from_rgb(186, 154, 122);
const VALUE: egui::Color32 = egui::Color32::from_rgb(230, 237, 243);

pub const VOICE_SIZE: egui::Vec2 = egui::vec2(820.0, 460.0);

struct Heard {
    utterance: String,
    ended: bool,
    note: String,
}

struct Session {
    stop: Arc<AtomicBool>,
    #[cfg(feature = "asr")]
    _stream: cpal::Stream,
    worker: Option<JoinHandle<()>>,
}

struct VoiceUi {
    settings: VoiceSettings,
    board: Board,
    listening: bool,
    status: String,
    abandoned: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum VoiceAction {
    None,
    Start,
    Stop,
    Save,
}

enum MicCmd {
    Start(u64),
    Stop,
    Release,
    Shutdown,
}

enum Boot {
    Ready(Session),
    Failed(String),
    Stopped,
}

/// The mic thread and the recognizer stay down until the first start.
struct MicGate {
    tx: Sender<MicCmd>,
    rx: Mutex<Option<Receiver<MicCmd>>>,
    thread: Mutex<Option<JoinHandle<()>>>,
    ui: Arc<Mutex<VoiceUi>>,
    volume: Arc<Mutex<f32>>,
    heard: Sender<Heard>,
    ticket: Arc<AtomicU64>,
    wave: Arc<Mutex<LiveWave>>,
}

#[derive(Clone)]
pub struct VoicePanel {
    ui: Arc<Mutex<VoiceUi>>,
    pending: Arc<Mutex<VoiceAction>>,
    volume: Arc<Mutex<f32>>,
    gate: Arc<MicGate>,
    pulse: Arc<Mutex<Option<Instant>>>,
    wave: Arc<Mutex<LiveWave>>,
}

struct LiveWave {
    bars: voice::WaveBars,
    since: Instant,
}

impl LiveWave {
    fn new() -> Self {
        Self {
            bars: voice::WaveBars::default(),
            since: Instant::now(),
        }
    }
}

pub struct VoiceEngine {
    ui: Arc<Mutex<VoiceUi>>,
    pending: Arc<Mutex<VoiceAction>>,
    volume: Arc<Mutex<f32>>,
    events: Mutex<Receiver<Heard>>,
    toggle: ToggleGuard,
    gate: Arc<MicGate>,
    pulse: Arc<Mutex<Option<Instant>>>,
    wave: Arc<Mutex<LiveWave>>,
}

impl VoiceEngine {
    pub fn new() -> Self {
        let settings = load_settings();
        let (sender, events) = mpsc::channel();
        let (mic_tx, mic_rx) = mpsc::channel();
        let ui = Arc::new(Mutex::new(VoiceUi {
            settings,
            board: Board::default(),
            listening: false,
            status: String::new(),
            abandoned: false,
        }));
        let volume = Arc::new(Mutex::new(
            ui.lock()
                .unwrap_or_else(|err| err.into_inner())
                .settings
                .volume,
        ));
        let pulse = Arc::new(Mutex::new(None));
        let wave = Arc::new(Mutex::new(LiveWave::new()));
        let gate = Arc::new(MicGate {
            tx: mic_tx,
            rx: Mutex::new(Some(mic_rx)),
            thread: Mutex::new(None),
            ui: Arc::clone(&ui),
            volume: Arc::clone(&volume),
            heard: sender,
            ticket: Arc::new(AtomicU64::new(0)),
            wave: Arc::clone(&wave),
        });
        Self {
            volume,
            events: Mutex::new(events),
            toggle: ToggleGuard::new(),
            pending: Arc::new(Mutex::new(VoiceAction::None)),
            ui,
            gate,
            pulse,
            wave,
        }
    }

    pub fn panel(&self) -> VoicePanel {
        VoicePanel {
            ui: Arc::clone(&self.ui),
            pending: Arc::clone(&self.pending),
            volume: Arc::clone(&self.volume),
            gate: Arc::clone(&self.gate),
            pulse: Arc::clone(&self.pulse),
            wave: Arc::clone(&self.wave),
        }
    }

    pub fn listening(&self) -> bool {
        self.ui().listening
    }

    pub fn apply(&mut self) {
        let action = std::mem::replace(
            &mut *self.pending.lock().unwrap_or_else(|err| err.into_inner()),
            VoiceAction::None,
        );
        match action {
            VoiceAction::Start => self.gate.start(),
            VoiceAction::Stop => self.gate.stop(),
            VoiceAction::Save => self.save(),
            VoiceAction::None => {}
        }
    }

    pub fn toggle(&mut self, now: Instant) -> bool {
        if !self.toggle.allow(now) {
            return false;
        }
        if self.listening() || self.ui().status == "正在开启" {
            self.gate.stop();
        } else {
            self.gate.start();
        }
        *self.pulse.lock().unwrap_or_else(|err| err.into_inner()) =
            Some(now + Duration::from_millis(800));
        true
    }

    pub fn save(&self) {
        let settings = self.ui().settings.clone();
        let listening = self.listening();
        match save_settings(&settings) {
            Ok(()) => self.set_status("已保存", listening),
            Err(()) => self.set_status("未能保存", listening),
        }
    }

    pub fn poll(&mut self) -> Option<String> {
        let pending = {
            let events = self.events.lock().unwrap_or_else(|err| err.into_inner());
            let mut pending = Vec::new();
            while let Ok(heard) = events.try_recv() {
                pending.push(heard);
            }
            pending
        };
        if pending.is_empty() {
            return None;
        }
        let mut command = None;
        let mut release = false;
        let mut notes = Vec::new();
        {
            let mut ui = self.ui.lock().unwrap_or_else(|err| err.into_inner());
            for heard in pending {
                let failed = heard.note == "模型未就绪" || heard.note == "无法录音";
                if failed {
                    notes.push(heard.note.clone());
                    release = true;
                }
                if !heard.note.is_empty() {
                    ui.status = heard.note;
                }
                if failed {
                    ui.listening = false;
                }
                if !heard.utterance.is_empty() {
                    ui.board.set_live(&heard.utterance);
                    if command_too_long(&ui.settings, ui.board.live()) {
                        ui.abandoned = true;
                        ui.status = "指令过长".to_string();
                    }
                }
                if heard.ended {
                    let utterance = ui.board.live().to_string();
                    ui.board.commit_live();
                    if !ui.abandoned
                        && let Some(text) = command_text(&ui.settings, &utterance)
                    {
                        command = Some(text);
                        ui.status = "正在听".to_string();
                    }
                    ui.abandoned = false;
                }
            }
        }
        for note in notes {
            journal::note("frontend", &note);
        }
        if release {
            let _ = self.gate.tx.send(MicCmd::Release);
        }
        command
    }

    fn set_status(&self, status: &str, listening: bool) {
        let mut ui = self.ui.lock().unwrap_or_else(|err| err.into_inner());
        ui.status = status.to_string();
        ui.listening = listening;
    }

    fn ui(&self) -> std::sync::MutexGuard<'_, VoiceUi> {
        self.ui.lock().unwrap_or_else(|err| err.into_inner())
    }
}

impl Drop for VoiceEngine {
    fn drop(&mut self) {
        let handle = self
            .gate
            .thread
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .take();
        if let Some(handle) = handle {
            let _ = self.gate.tx.send(MicCmd::Shutdown);
            let _ = handle.join();
        }
    }
}

impl MicGate {
    fn start(&self) {
        let ticket = self.ticket.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
        self.ensure();
        write_status(&self.ui, "正在开启", false);
        let _ = self.tx.send(MicCmd::Start(ticket));
    }

    fn stop(&self) {
        self.ticket.fetch_add(1, Ordering::Relaxed);
        let running = self
            .thread
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .is_some();
        if running {
            let _ = self.tx.send(MicCmd::Stop);
        } else {
            write_status(&self.ui, "已关闭", false);
        }
    }

    fn ensure(&self) {
        let mut slot = self.thread.lock().unwrap_or_else(|err| err.into_inner());
        if slot.is_some() {
            return;
        }
        let rx = match self.rx.lock().unwrap_or_else(|err| err.into_inner()).take() {
            Some(rx) => rx,
            None => return,
        };
        let ui = Arc::clone(&self.ui);
        let volume = Arc::clone(&self.volume);
        let heard = self.heard.clone();
        let ticket = Arc::clone(&self.ticket);
        let wave = Arc::clone(&self.wave);
        *slot = Some(std::thread::spawn(move || {
            mic_loop(rx, ui, volume, heard, ticket, wave)
        }));
    }
}

fn write_status(ui: &Mutex<VoiceUi>, status: &str, listening: bool) {
    let mut ui = ui.lock().unwrap_or_else(|err| err.into_inner());
    ui.status = status.to_string();
    ui.listening = listening;
}

fn end_session(session: &mut Option<Session>, ui: &Mutex<VoiceUi>) {
    if let Some(mut session) = session.take() {
        session.stop.store(true, Ordering::Relaxed);
        #[cfg(feature = "asr")]
        drop(session._stream);
        if let Some(worker) = session.worker.take() {
            std::thread::spawn(move || {
                let _ = worker.join();
            });
        }
    }
    ui.lock().unwrap_or_else(|err| err.into_inner()).listening = false;
}

fn begin_session(
    ui: &Mutex<VoiceUi>,
    volume: Arc<Mutex<f32>>,
    tx: Sender<Heard>,
    ticket: u64,
    tickets: &AtomicU64,
    wave: Arc<Mutex<LiveWave>>,
) -> Boot {
    #[cfg(not(feature = "asr"))]
    {
        let _ = (ui, volume, tx, ticket, tickets, wave);
        return Boot::Failed("语音未编译".to_string());
    }
    #[cfg(feature = "asr")]
    {
        if tickets.load(Ordering::Relaxed) != ticket {
            return Boot::Stopped;
        }
        let (model, threads) = {
            let ui = ui.lock().unwrap_or_else(|err| err.into_inner());
            (ui.settings.model.clone(), ui.settings.threads)
        };
        let Some(files) = find_model(&model) else {
            return Boot::Failed("模型未就绪".to_string());
        };
        let Some(recognizer) = load_recognizer(&model, threads, &files) else {
            return Boot::Failed("模型未就绪".to_string());
        };
        if tickets.load(Ordering::Relaxed) != ticket {
            return Boot::Stopped;
        }
        let stop = Arc::new(AtomicBool::new(false));
        let samples = Arc::new(Mutex::new(Vec::<f32>::new()));
        let stream = match open_input(Arc::clone(&samples), Arc::clone(&stop), Arc::clone(&wave)) {
            Ok(stream) => stream,
            Err(note) => return Boot::Failed(note),
        };
        if tickets.load(Ordering::Relaxed) != ticket {
            drop(stream);
            return Boot::Stopped;
        }
        let worker = spawn_worker(recognizer, Arc::clone(&stop), samples, volume, tx);
        Boot::Ready(Session {
            stop,
            _stream: stream,
            worker: Some(worker),
        })
    }
}

fn mic_loop(
    rx: Receiver<MicCmd>,
    ui: Arc<Mutex<VoiceUi>>,
    volume: Arc<Mutex<f32>>,
    tx: Sender<Heard>,
    tickets: Arc<AtomicU64>,
    wave: Arc<Mutex<LiveWave>>,
) {
    let mut session = None;
    while let Ok(cmd) = rx.recv() {
        match cmd {
            MicCmd::Start(ticket) => {
                if tickets.load(Ordering::Relaxed) != ticket {
                    continue;
                }
                end_session(&mut session, &ui);
                write_status(&ui, "正在开启", false);
                match begin_session(
                    &ui,
                    Arc::clone(&volume),
                    tx.clone(),
                    ticket,
                    &tickets,
                    Arc::clone(&wave),
                ) {
                    Boot::Ready(next) => {
                        if tickets.load(Ordering::Relaxed) != ticket {
                            let mut next = Some(next);
                            end_session(&mut next, &ui);
                            write_status(&ui, "已关闭", false);
                            continue;
                        }
                        session = Some(next);
                        write_status(&ui, "正在听", true);
                        ui.lock().unwrap_or_else(|err| err.into_inner()).abandoned = false;
                        journal::note("frontend", "语音开");
                    }
                    Boot::Failed(note) => {
                        journal::note("frontend", &note);
                        write_status(&ui, &note, false);
                    }
                    Boot::Stopped => write_status(&ui, "已关闭", false),
                }
            }
            MicCmd::Stop => {
                let was = ui.lock().unwrap_or_else(|err| err.into_inner()).listening;
                end_session(&mut session, &ui);
                write_status(&ui, "已关闭", false);
                if was {
                    journal::note("frontend", "语音关");
                }
            }
            MicCmd::Release => end_session(&mut session, &ui),
            MicCmd::Shutdown => {
                end_session(&mut session, &ui);
                break;
            }
        }
    }
}

pub fn draw(ui: &mut egui::Ui, close: &AtomicBool, placed: &AtomicBool, panel: &VoicePanel) {
    if ui.input(|input| input.viewport().close_requested()) {
        close.store(true, Ordering::Relaxed);
        let parent = ui.ctx().parent_viewport_id();
        ui.ctx().request_repaint_of(parent);
        return;
    }
    if !placed.load(Ordering::Relaxed)
        && let Some(cmd) = egui::ViewportCommand::center_on_screen(ui.ctx())
    {
        ui.ctx().send_viewport_cmd(cmd);
        placed.store(true, Ordering::Relaxed);
    }
    let (mut settings, shown, status, listening_now) = {
        let inner = panel.ui.lock().unwrap_or_else(|err| err.into_inner());
        (
            inner.settings.clone(),
            inner.board.show(),
            inner.status.clone(),
            inner.listening,
        )
    };
    let wave_levels = {
        let mut wave = panel.wave.lock().unwrap_or_else(|err| err.into_inner());
        if !listening_now {
            wave.bars.clear();
        }
        wave.bars.levels()
    };
    let mut action = VoiceAction::None;
    egui::Frame::new()
        .fill(BACKGROUND)
        .inner_margin(egui::Margin::symmetric(22, 16))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new("语音转文字表述")
                        .size(16.0)
                        .color(VALUE),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if !status.is_empty() {
                        ui.label(egui::RichText::new(&status).size(13.0).color(STATUS));
                    }
                });
            });
            ui.add_space(8.0);
            transcript_box(ui, &shown);
            ui.add_space(12.0);
            ui.columns(4, |cols| {
                caption(&mut cols[0], "认可音量阈值范围");
                cols[0].add(
                    egui::Slider::new(&mut settings.volume, 0.0..=1.0)
                        .show_value(false)
                        .trailing_fill(true),
                );
                volume_wave(&mut cols[0], &wave_levels, settings.volume);
                caption(&mut cols[1], "匹配范围提示词");
                egui::TextEdit::singleline(&mut settings.wake)
                    .id_salt("voice-wake")
                    .desired_width(cols[1].available_width())
                    .show(&mut cols[1]);
                caption(&mut cols[2], "划分过滤固保单位");
                cols[2].horizontal(|ui| {
                    ui.label(egui::RichText::new("中文词数隔离").size(13.0).color(VALUE));
                    ui.add(egui::DragValue::new(&mut settings.max_chars).range(1..=50));
                });
                caption(&mut cols[3], "匹配语音机制");
                let mode_label = match settings.mode {
                    MatchMode::Wake => "启动词",
                    MatchMode::Cooldown => "冷却",
                };
                egui::ComboBox::from_id_salt("voice-mode")
                    .selected_text(mode_label)
                    .width(cols[3].available_width())
                    .show_ui(&mut cols[3], |ui| {
                        ui.selectable_value(&mut settings.mode, MatchMode::Wake, "启动词");
                        ui.selectable_value(&mut settings.mode, MatchMode::Cooldown, "冷却");
                    });
            });
            ui.add_space(14.0);
            ui.horizontal(|ui| {
                if ui
                    .add(egui::Button::new("开启语音").min_size(egui::vec2(120.0, 32.0)))
                    .clicked()
                {
                    action = VoiceAction::Start;
                }
                if ui
                    .add(egui::Button::new("关闭语音").min_size(egui::vec2(120.0, 32.0)))
                    .clicked()
                {
                    action = VoiceAction::Stop;
                }
                let spare = (ui.available_width() - 96.0).max(0.0);
                ui.add_space(spare);
                if ui
                    .add(egui::Button::new("确认").min_size(egui::vec2(96.0, 32.0)))
                    .clicked()
                {
                    action = VoiceAction::Save;
                }
            });
        });
    let settings = settings.clamped();
    {
        let mut inner = panel.ui.lock().unwrap_or_else(|err| err.into_inner());
        if settings != inner.settings {
            *panel.volume.lock().unwrap_or_else(|err| err.into_inner()) = settings.volume;
            inner.settings = settings;
        }
    }
    if action != VoiceAction::None {
        match action {
            VoiceAction::Start => panel.gate.start(),
            VoiceAction::Stop => panel.gate.stop(),
            VoiceAction::Save => {
                *panel.pending.lock().unwrap_or_else(|err| err.into_inner()) = VoiceAction::Save;
            }
            VoiceAction::None => {}
        }
        *panel.pulse.lock().unwrap_or_else(|err| err.into_inner()) =
            Some(Instant::now() + Duration::from_millis(800));
        ui.ctx().request_repaint_of(ui.ctx().parent_viewport_id());
    }
    let listening = panel
        .ui
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .listening;
    let pulsed = panel
        .pulse
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .is_some_and(|until| Instant::now() < until);
    if listening || status == "正在开启" || pulsed {
        ui.ctx().request_repaint_after(Duration::from_millis(32));
        ui.ctx().request_repaint_of(ui.ctx().parent_viewport_id());
    }
}

fn volume_wave(ui: &mut egui::Ui, levels: &[f32; voice::WAVE_BARS], threshold: f32) {
    ui.add_space(6.0);
    let width = ui.available_width();
    let height = 52.0;
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::hover());
    ui.painter().rect(
        rect,
        6.0,
        FIELD,
        egui::Stroke::new(1.0, BORDER),
        egui::StrokeKind::Inside,
    );
    let inner = rect.shrink2(egui::vec2(6.0, 6.0));
    let center_y = inner.center().y;
    let half = inner.height() * 0.5;
    ui.painter()
        .hline(inner.x_range(), center_y, egui::Stroke::new(1.0, BORDER));
    let gate = voice::wave_span(threshold) * half;
    if gate > 0.5 {
        let guide = egui::Stroke::new(1.0, STATUS);
        ui.painter().hline(inner.x_range(), center_y - gate, guide);
        ui.painter().hline(inner.x_range(), center_y + gate, guide);
    }
    let slot = inner.width() / voice::WAVE_BARS as f32;
    let bar_w = (slot - 1.0).max(1.0);
    for (index, level) in levels.iter().enumerate() {
        let span = voice::wave_span(*level) * half;
        if span < 0.5 {
            continue;
        }
        let x = inner.left() + index as f32 * slot;
        let color = if voice::volume_ok(threshold, *level) {
            VALUE
        } else {
            MUTED
        };
        ui.painter().rect_filled(
            egui::Rect::from_min_max(
                egui::pos2(x, center_y - span),
                egui::pos2((x + bar_w).min(inner.right()), center_y + span),
            ),
            1.0,
            color,
        );
    }
}

fn caption(ui: &mut egui::Ui, text: &str) {
    ui.label(egui::RichText::new(text).size(13.0).color(MUTED));
}

fn transcript_box(ui: &mut egui::Ui, text: &str) {
    let width = ui.available_width();
    let height = 168.0;
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::hover());
    ui.painter().rect(
        rect,
        8.0,
        FIELD,
        egui::Stroke::new(1.0, BORDER),
        egui::StrokeKind::Inside,
    );
    let inner = rect.shrink2(egui::vec2(16.0, 12.0));
    let galley = ui.painter().layout(
        text.to_owned(),
        egui::FontId::proportional(28.0),
        VALUE,
        inner.width(),
    );
    let pos = egui::Align2::CENTER_CENTER
        .anchor_size(inner.center(), galley.size())
        .min;
    ui.painter().galley(pos, galley, VALUE);
}

fn load_settings() -> VoiceSettings {
    let Some(path) = command_block::paths::voice_file() else {
        return VoiceSettings::default();
    };
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return VoiceSettings::default();
        }
        Err(_) => {
            journal::note("frontend", "配置不可用");
            return VoiceSettings::default();
        }
    };
    match voice::decode_voice(&text) {
        Ok(settings) => settings,
        Err(_) => {
            journal::note("frontend", "配置不可用");
            VoiceSettings::default()
        }
    }
}

fn save_settings(settings: &VoiceSettings) -> Result<(), ()> {
    let path = command_block::paths::voice_file().ok_or(())?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|_| ())?;
    }
    let body = voice::encode_voice(settings).map_err(|_| ())?;
    std::fs::write(path, body).map_err(|_| ())
}

#[cfg(feature = "asr")]
struct ModelFiles {
    model: std::path::PathBuf,
    tokens: std::path::PathBuf,
}

#[cfg(feature = "asr")]
fn find_model(kind: &str) -> Option<ModelFiles> {
    if kind.is_empty()
        || !kind
            .chars()
            .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '_')
    {
        return None;
    }
    let root = command_block::paths::voice_model_dir()?;
    let (model, tokens) = model_pair(&root.join(kind))?;
    Some(ModelFiles { model, tokens })
}

#[cfg(feature = "asr")]
fn model_pair(dir: &std::path::Path) -> Option<(std::path::PathBuf, std::path::PathBuf)> {
    let tokens = dir.join("tokens.txt");
    if !tokens.is_file() {
        return None;
    }
    let int8 = dir.join("model.int8.onnx");
    if int8.is_file() {
        return Some((int8, tokens));
    }
    let plain = dir.join("model.onnx");
    if plain.is_file() {
        return Some((plain, tokens));
    }
    None
}

#[cfg(feature = "asr")]
fn open_input(
    samples: Arc<Mutex<Vec<f32>>>,
    stop: Arc<AtomicBool>,
    wave: Arc<Mutex<LiveWave>>,
) -> Result<cpal::Stream, String> {
    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
    let host = cpal::default_host();
    let device = host.default_input_device().ok_or("没有麦克风")?;
    let supported = device.default_input_config().map_err(|_| "无法录音")?;
    let channels = supported.channels().max(1) as usize;
    let rate = supported.sample_rate().0;
    let config = supported.config();
    let stream = match supported.sample_format() {
        cpal::SampleFormat::F32 => {
            build_stream::<f32>(&device, &config, samples, channels, rate, stop, wave)
        }
        cpal::SampleFormat::I16 => {
            build_stream::<i16>(&device, &config, samples, channels, rate, stop, wave)
        }
        cpal::SampleFormat::U16 => {
            build_stream::<u16>(&device, &config, samples, channels, rate, stop, wave)
        }
        _ => return Err("无法录音".to_string()),
    }
    .map_err(|_| "无法录音".to_string())?;
    stream.play().map_err(|_| "无法录音")?;
    Ok(stream)
}

#[cfg(feature = "asr")]
fn build_stream<T>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    samples: Arc<Mutex<Vec<f32>>>,
    channels: usize,
    rate: u32,
    stop: Arc<AtomicBool>,
    wave: Arc<Mutex<LiveWave>>,
) -> Result<cpal::Stream, cpal::BuildStreamError>
where
    T: cpal::SizedSample + SampleToF32,
{
    use cpal::traits::DeviceTrait;
    device.build_input_stream(
        config,
        move |data: &[T], _| {
            if stop.load(Ordering::Relaxed) {
                return;
            }
            let mono = mono_f32(data, channels.max(1));
            push_input_wave(&wave, &mono);
            let converted = resample(&mono, rate, 16_000);
            let mut buf = samples.lock().unwrap_or_else(|err| err.into_inner());
            buf.extend(converted);
            let cap = 16_000 * 8;
            if buf.len() > cap {
                let extra = buf.len() - cap;
                buf.drain(..extra);
            }
        },
        move |_| {},
        None,
    )
}

#[cfg(feature = "asr")]
fn push_input_wave(wave: &Mutex<LiveWave>, samples: &[f32]) {
    if samples.is_empty() {
        return;
    }
    let peak = samples
        .iter()
        .fold(0.0_f32, |max, sample| max.max(sample.abs()));
    let mut wave = wave.lock().unwrap_or_else(|err| err.into_inner());
    let commit = wave.since.elapsed() >= Duration::from_millis(32);
    wave.bars.push(peak, commit);
    if commit {
        wave.since = Instant::now();
    }
}

#[cfg(feature = "asr")]
fn mono_f32<T>(data: &[T], channels: usize) -> Vec<f32>
where
    T: SampleToF32,
{
    let frames = data.len() / channels;
    let mut mono = Vec::with_capacity(frames);
    for frame in data.chunks(channels) {
        let sum: f32 = frame.iter().map(SampleToF32::to_f32).sum();
        mono.push(sum / channels as f32);
    }
    mono
}

#[cfg(feature = "asr")]
trait SampleToF32 {
    fn to_f32(&self) -> f32;
}

#[cfg(feature = "asr")]
impl SampleToF32 for f32 {
    fn to_f32(&self) -> f32 {
        *self
    }
}

#[cfg(feature = "asr")]
impl SampleToF32 for i16 {
    fn to_f32(&self) -> f32 {
        *self as f32 / i16::MAX as f32
    }
}

#[cfg(feature = "asr")]
impl SampleToF32 for u16 {
    fn to_f32(&self) -> f32 {
        (*self as f32 - 32_768.0) / 32_768.0
    }
}

#[cfg(feature = "asr")]
fn resample(input: &[f32], from: u32, to: u32) -> Vec<f32> {
    if from == 0 || to == 0 || from == to || input.is_empty() {
        return input.to_vec();
    }
    let ratio = from as f32 / to as f32;
    let out_len = ((input.len() as f32) / ratio).floor() as usize;
    let mut out = Vec::with_capacity(out_len);
    for index in 0..out_len {
        let pos = index as f32 * ratio;
        let left = pos.floor() as usize;
        let frac = pos - left as f32;
        let a = input.get(left).copied().unwrap_or(0.0);
        let b = input.get(left + 1).copied().unwrap_or(a);
        out.push(a + (b - a) * frac);
    }
    out
}

#[cfg(feature = "asr")]
fn spawn_worker(
    recognizer: sherpa_onnx::OfflineRecognizer,
    stop: Arc<AtomicBool>,
    samples: Arc<Mutex<Vec<f32>>>,
    volume: Arc<Mutex<f32>>,
    tx: Sender<Heard>,
) -> JoinHandle<()> {
    std::thread::spawn(move || worker_loop(recognizer, stop, samples, volume, tx))
}

#[cfg(feature = "asr")]
fn worker_loop(
    recognizer: sherpa_onnx::OfflineRecognizer,
    stop: Arc<AtomicBool>,
    samples: Arc<Mutex<Vec<f32>>>,
    volume: Arc<Mutex<f32>>,
    tx: Sender<Heard>,
) {
    let mut speech = Vec::<f32>::new();
    let mut quiet = Duration::ZERO;
    let mut speaking = false;
    let mut since_decode = Duration::ZERO;
    let step = Duration::from_millis(50);
    while !stop.load(Ordering::Relaxed) {
        std::thread::sleep(step);
        let chunk = {
            let mut buf = samples.lock().unwrap_or_else(|err| err.into_inner());
            std::mem::take(&mut *buf)
        };
        if chunk.is_empty() && !speaking {
            continue;
        }
        let level = rms(&chunk);
        let threshold = *volume.lock().unwrap_or_else(|err| err.into_inner());
        if chunk.is_empty() || !voice::heard(threshold, level) {
            quiet += step;
            if speaking && quiet >= voice::QUIET_HOLD {
                let text = transcribe(&recognizer, &speech);
                let _ = tx.send(Heard {
                    utterance: text,
                    ended: true,
                    note: String::new(),
                });
                speech.clear();
                speaking = false;
                quiet = Duration::ZERO;
                since_decode = Duration::ZERO;
            }
            continue;
        }
        quiet = Duration::ZERO;
        speaking = true;
        speech.extend(chunk);
        let cap = 16_000 * 8;
        if speech.len() > cap {
            let extra = speech.len() - cap;
            speech.drain(..extra);
        }
        since_decode += step;
        if since_decode >= Duration::from_millis(900) && speech.len() > 16_000 / 2 {
            let text = transcribe(&recognizer, &speech);
            if !text.is_empty() {
                let _ = tx.send(Heard {
                    utterance: text,
                    ended: false,
                    note: String::new(),
                });
            }
            since_decode = Duration::ZERO;
        }
    }
}

#[cfg(feature = "asr")]
fn rms(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let sum: f32 = samples.iter().map(|sample| sample * sample).sum();
    (sum / samples.len() as f32).sqrt()
}

#[cfg(feature = "asr")]
fn model_path(path: &std::path::Path) -> String {
    path.to_string_lossy().into_owned()
}

#[cfg(feature = "asr")]
fn load_recognizer(
    kind: &str,
    threads: u32,
    files: &ModelFiles,
) -> Option<sherpa_onnx::OfflineRecognizer> {
    let mut config = sherpa_onnx::OfflineRecognizerConfig::default();
    config.model_config.tokens = Some(model_path(&files.tokens));
    config.model_config.num_threads = threads.clamp(1, voice::MAX_ASR_THREADS) as i32;
    config.model_config.provider = Some("cpu".to_string());
    let model = model_path(&files.model);
    if kind == "sense_voice" {
        config.model_config.sense_voice = sherpa_onnx::OfflineSenseVoiceModelConfig {
            model: Some(model),
            language: Some("zh".to_string()),
            use_itn: true,
        };
    } else {
        config.model_config.zipformer_ctc =
            sherpa_onnx::OfflineZipformerCtcModelConfig { model: Some(model) };
    }
    sherpa_onnx::OfflineRecognizer::create(&config)
}

#[cfg(feature = "asr")]
fn transcribe(recognizer: &sherpa_onnx::OfflineRecognizer, samples: &[f32]) -> String {
    if samples.len() < 16_000 / 5 {
        return String::new();
    }
    let stream = recognizer.create_stream();
    stream.accept_waveform(16_000, samples);
    recognizer.decode(&stream);
    stream
        .get_result()
        .map(|result| voice::strip_asr_tags(&result.text))
        .unwrap_or_default()
}
