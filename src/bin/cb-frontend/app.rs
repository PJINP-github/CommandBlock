use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use eframe::egui;
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};

use crate::client::{self, QueryRequest, WorkerEvent};
use crate::hotkey::{self, HotkeyConfig, Shortcut};

const WINDOW_WIDTH: f32 = 640.0;
const INPUT_HEIGHT: f32 = 56.0;
const QUERY_DEBOUNCE: Duration = Duration::from_millis(30);
const BLUR_HIDE_DELAY: Duration = Duration::from_millis(150);
const HINT_CHARS: usize = 10;
const PANEL_SIZE: egui::Vec2 = egui::vec2(640.0, 360.0);
const PANEL_ROW: f32 = 168.0;
const PANEL_GAP: f32 = 8.0;
const FRONT_LOG: egui::Color32 = egui::Color32::from_rgb(121, 184, 255);
const FAIL_LOG: egui::Color32 = egui::Color32::from_rgb(248, 113, 113);
const BACKGROUND: egui::Color32 = egui::Color32::from_rgb(28, 28, 30);
const STATUS_COLOR: egui::Color32 = egui::Color32::from_rgb(186, 154, 122);
const MUTED: egui::Color32 = egui::Color32::from_rgb(139, 148, 158);
const VALUE: egui::Color32 = egui::Color32::from_rgb(230, 237, 243);
const READY: egui::Color32 = egui::Color32::from_rgb(63, 185, 80);
const BORDER: egui::Color32 = egui::Color32::from_rgb(48, 54, 61);

pub fn run(started: Instant) -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Command Block")
            .with_decorations(false)
            .with_always_on_top()
            .with_resizable(false)
            .with_taskbar(false)
            .with_active(true)
            .with_inner_size([WINDOW_WIDTH, INPUT_HEIGHT])
            .with_min_inner_size([WINDOW_WIDTH, INPUT_HEIGHT])
            .with_icon(std::sync::Arc::new(egui::IconData::default())),
        centered: true,
        renderer: eframe::Renderer::Glow,
        persist_window: false,
        dithering: false,
        ..Default::default()
    };

    eframe::run_native(
        "Command Block",
        options,
        Box::new(move |cc| Ok(Box::new(CommandBlockApp::new(cc, started)))),
    )
}

enum HotkeyCommand {
    Show { at: Instant },
    Hide,
}

struct HotkeyRuntime {
    // Win32 hotkeys are unregistered when the manager is dropped.
    _manager: GlobalHotKeyManager,
    events: mpsc::Receiver<HotkeyCommand>,
}

pub struct CommandBlockApp {
    started: Instant,
    query: String,
    cursor: usize,
    status: String,
    next_id: u64,
    sent_id: u64,
    last_sent: Option<String>,
    debounce_at: Option<Instant>,
    window_height: f32,
    query_tx: mpsc::Sender<QueryRequest>,
    query_rx: mpsc::Receiver<WorkerEvent>,
    visible: bool,
    focus_window: bool,
    seen_focus: bool,
    blur_since: Option<Instant>,
    show_requested_at: Option<Instant>,
    logged_first_frame: bool,
    hotkeys: Option<HotkeyRuntime>,
    panel_open: bool,
    panel_close: Arc<AtomicBool>,
    panel_placed: Arc<AtomicBool>,
    backend_ready: usize,
    backend_version: String,
    backend_threads: u32,
    ghost: Option<String>,
    ghost_query: String,
}

impl CommandBlockApp {
    fn new(cc: &eframe::CreationContext<'_>, started: Instant) -> Self {
        style_ui(&cc.egui_ctx);
        let hotkeys = install_hotkeys(&cc.egui_ctx);
        let (query_tx, query_rx) = client::start(cc.egui_ctx.clone());
        tracing::info!(
            role = "frontend",
            "show {}, hide {}, Esc hides, blur hides after {}ms",
            hotkey::format_shortcut(HotkeyConfig::default().show),
            hotkey::format_shortcut(HotkeyConfig::default().hide),
            BLUR_HIDE_DELAY.as_millis()
        );

        Self {
            started,
            query: String::new(),
            cursor: 0,
            status: client::CONNECTING.to_string(),
            next_id: 0,
            sent_id: 0,
            last_sent: None,
            debounce_at: Some(Instant::now()),
            window_height: INPUT_HEIGHT,
            query_tx,
            query_rx,
            visible: true,
            focus_window: true,
            seen_focus: false,
            blur_since: None,
            show_requested_at: None,
            logged_first_frame: false,
            hotkeys,
            panel_open: false,
            panel_close: Arc::new(AtomicBool::new(false)),
            panel_placed: Arc::new(AtomicBool::new(false)),
            backend_ready: 0,
            backend_version: String::new(),
            backend_threads: 0,
            ghost: None,
            ghost_query: String::new(),
        }
    }

    fn show(&mut self, ctx: &egui::Context, at: Instant) {
        let was_hidden = !self.visible;
        self.visible = true;
        self.focus_window = true;
        self.seen_focus = false;
        self.blur_since = None;
        if was_hidden {
            self.show_requested_at = Some(at);
            self.query.clear();
            self.cursor = 0;
            self.last_sent = None;
            self.debounce_at = None;
        }
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
        if let Some(center) = egui::ViewportCommand::center_on_screen(ctx) {
            ctx.send_viewport_cmd(center);
        }
        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
    }

    fn hide(&mut self, ctx: &egui::Context) {
        self.visible = false;
        self.focus_window = false;
        self.seen_focus = false;
        self.blur_since = None;
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
    }

    fn poll_hotkeys(&mut self, ctx: &egui::Context) {
        let pending: Vec<HotkeyCommand> = {
            let Some(hotkeys) = &self.hotkeys else {
                return;
            };
            hotkeys.events.try_iter().collect()
        };
        for command in pending {
            match command {
                HotkeyCommand::Show { at } => self.show(ctx, at),
                HotkeyCommand::Hide => self.hide(ctx),
            }
        }
    }

    fn hide_if_blur_elapsed(&mut self, ctx: &egui::Context) {
        let Some(since) = self.blur_since else {
            return;
        };
        if since.elapsed() >= BLUR_HIDE_DELAY {
            self.hide(ctx);
        } else {
            ctx.request_repaint_after(BLUR_HIDE_DELAY.saturating_sub(since.elapsed()));
        }
    }

    fn poll_backend(&mut self, ctx: &egui::Context) {
        let events: Vec<WorkerEvent> = self.query_rx.try_iter().collect();
        for event in events {
            match event {
                WorkerEvent::Status(status) => {
                    if status.is_empty() {
                        if link_status(&self.status) {
                            self.status.clear();
                        }
                    } else {
                        self.status = status;
                        if link_status(&self.status) {
                            self.last_sent = None;
                            self.debounce_at = Some(Instant::now() + Duration::from_millis(400));
                        }
                    }
                }
                WorkerEvent::Results { id, hint, .. } => {
                    if id != self.sent_id {
                        continue;
                    }
                    if hint.as_deref() == Some(command_block::runtime::TIMED_OUT) {
                        self.status = command_block::runtime::TIMED_OUT.to_string();
                    } else {
                        self.status.clear();
                    }
                }
                WorkerEvent::Done { id } => {
                    if id == self.sent_id {
                        self.status.clear();
                        self.hide(ctx);
                    }
                }
                WorkerEvent::Failed { id, message } => {
                    if id == self.sent_id {
                        self.status = message;
                        self.blur_since = None;
                        self.focus_window = true;
                    }
                }
                WorkerEvent::Stats {
                    ready,
                    version,
                    threads,
                } => {
                    self.backend_ready = ready;
                    self.backend_version = version;
                    self.backend_threads = threads;
                }
            }
        }
    }

    fn send_query_if_due(&mut self, ctx: &egui::Context) {
        let Some(at) = self.debounce_at else {
            return;
        };
        if Instant::now() < at {
            ctx.request_repaint_after(at.saturating_duration_since(Instant::now()));
            return;
        }
        self.debounce_at = None;
        if is_panel_command(&self.query) {
            self.open_panel();
            return;
        }
        if self.last_sent.as_deref() == Some(self.query.as_str()) {
            return;
        }
        self.next_id = self.next_id.wrapping_add(1);
        self.sent_id = self.next_id;
        self.last_sent = Some(self.query.clone());
        let request = QueryRequest {
            id: self.sent_id,
            raw: self.query.clone(),
            cursor: self.cursor,
            execute: false,
        };
        if self.query_tx.send(request).is_err() {
            self.status = "后端线程已退出".to_string();
        }
    }

    fn sync_window_size(&mut self, ctx: &egui::Context) {
        let height = INPUT_HEIGHT;
        if (height - self.window_height).abs() < 0.5 {
            return;
        }
        self.window_height = height;
        ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(egui::vec2(
            WINDOW_WIDTH,
            height,
        )));
        if let Some(center) = egui::ViewportCommand::center_on_screen(ctx) {
            ctx.send_viewport_cmd(center);
        }
    }

    fn visible_error(&self) -> Option<&str> {
        let status = self.status.as_str();
        if status.is_empty() || status == client::CONNECTING {
            None
        } else {
            Some(status)
        }
    }

    fn submit_execute(&mut self) {
        tracing::info!(
            role = "frontend",
            chars = self.query.chars().count(),
            "execute"
        );
        self.debounce_at = None;
        self.next_id = self.next_id.wrapping_add(1);
        self.sent_id = self.next_id;
        self.last_sent = Some(self.query.clone());
        let request = QueryRequest {
            id: self.sent_id,
            raw: self.query.clone(),
            cursor: self.cursor,
            execute: true,
        };
        if self.query_tx.send(request).is_err() {
            self.status = "后端线程已退出".to_string();
        }
    }

    fn open_panel(&mut self) {
        if !self.panel_open {
            self.panel_placed.store(false, Ordering::Relaxed);
            self.panel_close.store(false, Ordering::Relaxed);
        }
        self.panel_open = true;
    }

    fn sync_panel(&mut self, ctx: &egui::Context) {
        if self.panel_close.swap(false, Ordering::Relaxed) {
            self.panel_open = false;
        }
        if !self.panel_open {
            return;
        }
        let ready = self.backend_ready;
        let version = self.backend_version.clone();
        let threads = self.backend_threads;
        let close = Arc::clone(&self.panel_close);
        let placed = Arc::clone(&self.panel_placed);
        ctx.show_viewport_deferred(
            egui::ViewportId::from_hash_of("command-block-panel"),
            egui::ViewportBuilder::default()
                .with_title("Panel")
                .with_icon(blank_icon())
                .with_decorations(true)
                .with_resizable(false)
                .with_close_button(true)
                .with_minimize_button(false)
                .with_maximize_button(false)
                .with_taskbar(true)
                .with_inner_size(PANEL_SIZE)
                .with_min_inner_size(PANEL_SIZE),
            move |ui, _class| draw_panel(ui, ready, &version, threads, &close, &placed),
        );
    }

    fn refresh_ghost(&mut self) {
        if self.ghost_query == self.query {
            return;
        }
        self.ghost_query.clone_from(&self.query);
        self.ghost = command_block::engine::completion_suffix(
            &command_block::engine::load_shortcuts(),
            &command_block::journal::open_counts(),
            &self.query,
        );
    }
}

fn is_panel_command(query: &str) -> bool {
    query.trim() == "/panel"
}

fn blank_icon() -> Arc<egui::IconData> {
    Arc::new(egui::IconData {
        rgba: vec![0; 16 * 16 * 4],
        width: 16,
        height: 16,
    })
}

fn draw_panel(
    ui: &mut egui::Ui,
    ready: usize,
    version: &str,
    threads: u32,
    close: &AtomicBool,
    placed: &AtomicBool,
) {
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
    ui.ctx().request_repaint_after(Duration::from_millis(500));
    let lines = command_block::journal::tail(6);
    let (frequent, latest) = command_block::journal::open_stats();
    let version = if version.is_empty() {
        "—".to_string()
    } else {
        version.to_string()
    };
    let count_color = if ready == 0 { STATUS_COLOR } else { READY };
    let state = backend_state(&lines);
    egui::Frame::new()
        .fill(BACKGROUND)
        .inner_margin(egui::Margin::symmetric(10, 8))
        .show(ui, |ui| {
            card_row(
                ui,
                "前端",
                "后端",
                |ui| {
                    metric(ui, "前端", env!("CARGO_PKG_VERSION"), VALUE);
                    metric(ui, "后端", &version, VALUE);
                    metric(ui, "个数", &ready.to_string(), count_color);
                },
                |ui| {
                    metric(ui, "版本", &version, VALUE);
                    metric(ui, "就绪", &ready.to_string(), count_color);
                    metric(ui, "线程", &threads.to_string(), VALUE);
                    metric(ui, "状态", &state, log_color(&format!("backend {state}")));
                },
            );
            ui.add_space(PANEL_GAP);
            card_row(
                ui,
                "日志",
                "统计",
                |ui| {
                    if lines.is_empty() {
                        faint(ui, "无日志");
                    } else {
                        for line in lines.iter().take(6) {
                            let color = log_color(line);
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(line)
                                        .size(11.0)
                                        .monospace()
                                        .color(color),
                                )
                                .truncate(),
                            );
                        }
                    }
                },
                |ui| {
                    if frequent.is_empty() && latest.is_empty() {
                        faint(ui, "无记录");
                        return;
                    }
                    faint(ui, "最多");
                    for hit in frequent.iter().take(3) {
                        stat_line(
                            ui,
                            &format!("{} {}", hit.kind, hit.name),
                            &hit.count.to_string(),
                        );
                    }
                    faint(ui, "最近");
                    for hit in latest.iter().take(2) {
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(format!("{} {}", hit.kind, hit.name))
                                    .size(11.0)
                                    .color(VALUE),
                            )
                            .truncate(),
                        );
                    }
                },
            );
        });
}

fn card_row(
    ui: &mut egui::Ui,
    left_title: &str,
    right_title: &str,
    left: impl FnOnce(&mut egui::Ui),
    right: impl FnOnce(&mut egui::Ui),
) {
    let gap = PANEL_GAP;
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, PANEL_ROW), egui::Sense::hover());
    let card_width = ((width - gap) / 2.0).max(0.0);
    let left_rect = egui::Rect::from_min_size(rect.min, egui::vec2(card_width, PANEL_ROW));
    let right_rect = egui::Rect::from_min_size(
        egui::pos2(rect.left() + card_width + gap, rect.top()),
        egui::vec2(card_width, PANEL_ROW),
    );
    ui.scope_builder(egui::UiBuilder::new().max_rect(left_rect), |ui| {
        region(ui, left_title, left);
    });
    ui.scope_builder(egui::UiBuilder::new().max_rect(right_rect), |ui| {
        region(ui, right_title, right);
    });
}

fn region(ui: &mut egui::Ui, title: &str, body: impl FnOnce(&mut egui::Ui)) {
    let outer = ui.available_size();
    let frame = egui::Frame::new()
        .fill(egui::Color32::from_rgb(22, 22, 24))
        .stroke(egui::Stroke::new(1.0, BORDER))
        .corner_radius(6)
        .inner_margin(egui::Margin::symmetric(10, 8));
    let inner = egui::vec2((outer.x - 22.0).max(0.0), (outer.y - 18.0).max(0.0));
    frame.show(ui, |ui| {
        ui.set_min_size(inner);
        ui.set_max_size(inner);
        ui.set_clip_rect(ui.max_rect());
        ui.spacing_mut().item_spacing.y = 3.0;
        ui.label(egui::RichText::new(title).size(11.0).color(MUTED));
        body(ui);
    });
}

fn faint(ui: &mut egui::Ui, text: &str) {
    ui.label(egui::RichText::new(text).size(11.0).color(MUTED));
}

fn stat_line(ui: &mut egui::Ui, label: &str, count: &str) {
    ui.horizontal(|ui| {
        let count_width = 28.0;
        let name_width = (ui.available_width() - count_width).max(0.0);
        ui.add_sized(
            [name_width, 16.0],
            egui::Label::new(egui::RichText::new(label).size(11.0).color(VALUE)).truncate(),
        );
        ui.label(egui::RichText::new(count).size(11.0).color(READY));
    });
}

fn backend_state(lines: &[String]) -> String {
    for line in lines.iter().rev() {
        let Some(text) = line.strip_prefix("backend ") else {
            continue;
        };
        if text.starts_with("线程") {
            continue;
        }
        return text.chars().take(8).collect();
    }
    "—".to_string()
}

fn log_color(line: &str) -> egui::Color32 {
    if line.contains("失败") || line.contains("退出") {
        FAIL_LOG
    } else if line.starts_with("backend") {
        READY
    } else if line.starts_with("frontend") {
        FRONT_LOG
    } else {
        MUTED
    }
}

fn metric(ui: &mut egui::Ui, label: &str, value: &str, color: egui::Color32) {
    ui.horizontal(|ui| {
        ui.add_sized(
            [36.0, 16.0],
            egui::Label::new(egui::RichText::new(label).size(11.0).color(MUTED)),
        );
        ui.label(egui::RichText::new(value).size(12.0).color(color));
    });
}

fn link_status(status: &str) -> bool {
    status == client::CONNECTING || status.starts_with("后端") || status.starts_with("连接")
}

impl eframe::App for CommandBlockApp {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        color_to_gamma(BACKGROUND)
    }

    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_hotkeys(ctx);
        self.hide_if_blur_elapsed(ctx);
        self.poll_backend(ctx);
        self.send_query_if_due(ctx);
        self.sync_window_size(ctx);
        self.sync_panel(ctx);
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        if !self.logged_first_frame {
            self.logged_first_frame = true;
            tracing::info!(
                role = "frontend",
                "first frame in {:?}",
                self.started.elapsed()
            );
        }
        if let Some(at) = self.show_requested_at.take() {
            tracing::info!(role = "frontend", "ui shown in {:?}", at.elapsed());
        }

        if ctx.input(|input| input.viewport().close_requested()) {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.hide(&ctx);
            return;
        }
        if ui.input(|input| input.key_pressed(egui::Key::Escape)) {
            self.hide(&ctx);
            return;
        }

        let focused = ui.input(|input| input.viewport().focused.unwrap_or(false));
        if focused {
            self.seen_focus = true;
            self.blur_since = None;
        } else if self.seen_focus && self.blur_since.is_none() {
            self.blur_since = Some(Instant::now());
            ctx.request_repaint_after(BLUR_HIDE_DELAY);
        }

        let tab = ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Tab));
        if tab && let Some(suffix) = self.ghost.clone() {
            self.query.push_str(&suffix);
            self.ghost = None;
            self.ghost_query.clear();
            self.debounce_at = Some(Instant::now() + QUERY_DEBOUNCE);
            ctx.request_repaint_after(QUERY_DEBOUNCE);
        }
        let hint = self
            .visible_error()
            .map(clip_hint)
            .filter(|text| !text.is_empty());
        egui::Frame::new()
            .fill(BACKGROUND)
            .inner_margin(egui::Margin::symmetric(16, 12))
            .show(ui, |ui| {
                let output = ui
                    .horizontal_centered(|ui| {
                        ui.spacing_mut().item_spacing.x = 12.0;
                        let hint_width = hint.as_deref().map(|text| measure_hint(ui, text));
                        let editor_width = match hint_width {
                            Some(width) => (ui.available_width() - width - 12.0).max(80.0),
                            None => ui.available_width(),
                        };
                        let output = egui::TextEdit::singleline(&mut self.query)
                            .hint_text("输入命令")
                            .font(egui::TextStyle::Body)
                            .desired_width(editor_width)
                            .return_key(None)
                            .frame(egui::Frame::NONE)
                            .show(ui);
                        if let Some(text) = &hint {
                            ui.label(egui::RichText::new(text).size(13.0).color(STATUS_COLOR));
                        }
                        output
                    })
                    .inner;
                if tab {
                    let mut state = output.state.clone();
                    let cursor = egui::text::CCursor::end_of_str(&self.query);
                    state
                        .cursor
                        .set_char_range(Some(egui::text::CCursorRange::one(cursor)));
                    state.store(ui.ctx(), output.response.id);
                }
                if output.response.changed() {
                    if is_panel_command(&self.query) {
                        self.open_panel();
                    }
                    self.debounce_at = Some(Instant::now() + QUERY_DEBOUNCE);
                    ctx.request_repaint_after(QUERY_DEBOUNCE);
                    self.ghost_query.clear();
                }
                self.refresh_ghost();
                paint_ghost(ui, &output, self.ghost.as_deref(), &self.query);
                let response = output.response;
                self.cursor = self.query.chars().count();
                if self.focus_window || hint.is_some() {
                    response.request_focus();
                }
                if self.focus_window {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                    if focused {
                        self.focus_window = false;
                    }
                }
                let submitted =
                    response.has_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
                if submitted && is_panel_command(&self.query) {
                    self.open_panel();
                    self.debounce_at = None;
                    self.hide(&ctx);
                } else if submitted {
                    self.submit_execute();
                }
            });
    }
}

fn ghost_color() -> egui::Color32 {
    const STRENGTH: f32 = 0.6;
    let mix = |ink: u8, paper: u8| -> u8 {
        (f32::from(ink) * STRENGTH + f32::from(paper) * (1.0 - STRENGTH)).round() as u8
    };
    egui::Color32::from_rgb(
        mix(VALUE.r(), BACKGROUND.r()),
        mix(VALUE.g(), BACKGROUND.g()),
        mix(VALUE.b(), BACKGROUND.b()),
    )
}

fn paint_ghost(
    ui: &egui::Ui,
    output: &egui::text_edit::TextEditOutput,
    ghost: Option<&str>,
    query: &str,
) {
    let Some(suffix) = ghost.filter(|suffix| !suffix.is_empty()) else {
        return;
    };
    let selecting = output.cursor_range.is_some_and(|range| !range.is_empty());
    let at_end = output
        .cursor_range
        .is_none_or(|range| range.primary.index == egui::text::CCursor::end_of_str(query).index);
    if selecting || !at_end {
        return;
    }
    // `text_clip_rect` stops at the last typed glyph. The ghost has to use the
    // whole field, or the suffix is clipped away at the caret.
    let clip = output.response.rect;
    if !clip.is_positive() {
        return;
    }
    // TextEdit paints the galley at galley_pos minus the galley's own left edge.
    // The caret uses that same origin.
    let origin = output.galley_pos - egui::vec2(output.galley.rect.left(), 0.0);
    let cursor = output
        .galley
        .pos_from_cursor(egui::text::CCursor::end_of_str(query));
    let pos = origin + cursor.min.to_vec2();
    let mut format = output
        .galley
        .job
        .sections
        .first()
        .map(|section| section.format.clone())
        .unwrap_or_else(|| egui::TextFormat {
            font_id: egui::FontId::new(20.0, egui::FontFamily::Proportional),
            ..Default::default()
        });
    format.color = ghost_color();
    let mut job = egui::text::LayoutJob::default();
    job.append(suffix, 0.0, format);
    let galley = ui.painter().layout_job(job);
    ui.painter()
        .with_clip_rect(clip.expand(1.0))
        .galley(pos, galley, ghost_color());
}

fn clip_hint(message: &str) -> String {
    let message = message
        .strip_suffix("，按 Tab 查看可用域")
        .unwrap_or(message);
    message
        .chars()
        .take(HINT_CHARS)
        .collect::<String>()
        .trim_end()
        .to_string()
}

fn measure_hint(ui: &egui::Ui, text: &str) -> f32 {
    let font = egui::FontId::new(13.0, egui::FontFamily::Proportional);
    ui.painter()
        .layout_no_wrap(text.to_string(), font, STATUS_COLOR)
        .size()
        .x
}

fn style_ui(ctx: &egui::Context) {
    let mut visuals = egui::Visuals::dark();
    visuals.panel_fill = BACKGROUND;
    visuals.window_fill = BACKGROUND;
    visuals.extreme_bg_color = BACKGROUND;
    ctx.set_visuals(visuals);
    ctx.all_styles_mut(|style| {
        style.text_styles.insert(
            egui::TextStyle::Body,
            egui::FontId::new(20.0, egui::FontFamily::Proportional),
        );
    });
}

fn install_hotkeys(ctx: &egui::Context) -> Option<HotkeyRuntime> {
    let manager = match GlobalHotKeyManager::new() {
        Ok(manager) => manager,
        Err(err) => {
            tracing::error!(role = "frontend", error = %err, "hotkey manager unavailable");
            return None;
        }
    };

    let config = HotkeyConfig::default();
    let show_id = register(&manager, config.show, "show");
    let hide_id = register(&manager, config.hide, "hide");
    let (sender, events) = mpsc::channel();
    let ctx = ctx.clone();

    std::thread::spawn(move || {
        let receiver = GlobalHotKeyEvent::receiver();
        while let Ok(event) = receiver.recv() {
            if event.state != HotKeyState::Pressed {
                continue;
            }
            let command = if Some(event.id) == show_id {
                Some(HotkeyCommand::Show { at: Instant::now() })
            } else if Some(event.id) == hide_id {
                Some(HotkeyCommand::Hide)
            } else {
                None
            };
            if let Some(command) = command {
                if sender.send(command).is_err() {
                    break;
                }
                ctx.request_repaint();
            }
        }
    });

    Some(HotkeyRuntime {
        _manager: manager,
        events,
    })
}

fn register(manager: &GlobalHotKeyManager, shortcut: Shortcut, label: &str) -> Option<u32> {
    let hotkey = hotkey::to_hotkey(shortcut);
    let id = hotkey.id();
    match manager.register(hotkey) {
        Ok(()) => {
            tracing::info!(
                role = "frontend",
                "registered {label}: {}",
                hotkey::format_shortcut(shortcut)
            );
            Some(id)
        }
        Err(err) => {
            tracing::error!(
                role = "frontend",
                error = %err,
                "failed to register {label} ({})",
                hotkey::format_shortcut(shortcut)
            );
            None
        }
    }
}

fn color_to_gamma(color: egui::Color32) -> [f32; 4] {
    color.to_normalized_gamma_f32()
}

#[cfg(test)]
mod tests {
    use super::{clip_hint, paint_ghost, style_ui};
    use eframe::egui;

    #[test]
    fn hint_stays_within_ten_chars() {
        assert_eq!(
            clip_hint("未找到别名 sdfg，按 Tab 查看可用域"),
            "未找到别名 sdfg"
        );
        assert_eq!(clip_hint("未知域 foo，按 Tab 查看可用域"), "未知域 foo");
        assert_eq!(clip_hint("预留模式，尚未实现"), "预留模式，尚未实现");
        assert_eq!(clip_hint("查询超时"), "查询超时");
        let missing = clip_hint("路径不存在：C:\\一个不存在的路径");
        assert_eq!(missing, "路径不存在：C:\\一");
        assert!(missing.chars().count() <= 10);
    }

    #[test]
    fn ghost_suffix_is_painted_on_the_text_line() {
        let ctx = egui::Context::default();
        style_ui(&ctx);
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(640.0, 56.0),
            )),
            ..Default::default()
        };
        let mut query = "d:m".to_string();
        let mut cursor = None;
        for frame in 0..2 {
            let painted = ctx.run_ui(raw.clone(), |ui| {
                egui::Frame::new()
                    .inner_margin(egui::Margin::symmetric(16, 12))
                    .show(ui, |ui| {
                        let output = ui
                            .horizontal_centered(|ui| {
                                let output = egui::TextEdit::singleline(&mut query)
                                    .font(egui::TextStyle::Body)
                                    .desired_width(ui.available_width())
                                    .frame(egui::Frame::NONE)
                                    .show(ui);
                                output.response.request_focus();
                                output
                            })
                            .inner;
                        cursor = output.cursor_range.map(|range| range.primary.index.0);
                        paint_ghost(ui, &output, Some("ihomo"), &query);
                    });
            });
            let texts = painted_texts(&painted);
            painted.drop_without_applying_deltas();
            if frame == 0 {
                continue;
            }
            let ghost = texts.iter().find(|item| item.text == "ihomo");
            let typed = texts.iter().find(|item| item.text == "d:m");
            assert!(
                ghost.is_some() && typed.is_some(),
                "frame {frame} cursor={cursor:?} texts={texts:?}"
            );
            let ghost = ghost.expect("ghost");
            let typed = typed.expect("typed");
            let visible = ghost.clip.intersect(ghost.bounds);
            assert!(
                visible.width() > 1.0 && visible.height() > 1.0,
                "ghost clipped away: {ghost:?}"
            );
            assert!(
                ghost.bounds.min.x + 1.0 >= typed.bounds.min.x
                    && ghost.bounds.min.x <= typed.bounds.max.x + 8.0,
                "ghost is not after d:m: ghost={:?} typed={:?}",
                ghost.bounds,
                typed.bounds
            );
            assert!(
                (ghost.bounds.center().y - typed.bounds.center().y).abs() < typed.bounds.height(),
                "ghost is off the text line: ghost={:?} typed={:?}",
                ghost.bounds,
                typed.bounds
            );
        }
    }

    #[derive(Debug)]
    struct PaintedText {
        text: String,
        bounds: egui::Rect,
        clip: egui::Rect,
    }

    fn painted_texts(output: &egui::FullOutput) -> Vec<PaintedText> {
        let mut found = Vec::new();
        for clipped in &output.shapes {
            collect_text(&clipped.shape, clipped.clip_rect, &mut found);
        }
        found
    }

    fn collect_text(shape: &egui::Shape, clip: egui::Rect, found: &mut Vec<PaintedText>) {
        match shape {
            egui::Shape::Text(text) => found.push(PaintedText {
                text: text.galley.job.text.clone(),
                bounds: text.visual_bounding_rect(),
                clip,
            }),
            egui::Shape::Vec(shapes) => {
                for shape in shapes {
                    collect_text(shape, clip, found);
                }
            }
            _ => {}
        }
    }
}
