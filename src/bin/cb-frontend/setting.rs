use std::sync::atomic::{AtomicBool, Ordering};

use eframe::egui;

use command_block::engine::{AddShortcutError, ShortcutKind};

use crate::dialog;

const BACKGROUND: egui::Color32 = egui::Color32::from_rgb(28, 28, 30);
const FAIL: egui::Color32 = egui::Color32::from_rgb(248, 113, 113);
const MUTED: egui::Color32 = egui::Color32::from_rgb(139, 148, 158);
const VALUE: egui::Color32 = egui::Color32::from_rgb(230, 237, 243);
const BORDER: egui::Color32 = egui::Color32::from_rgb(48, 54, 61);
const FIELD: egui::Color32 = egui::Color32::from_rgb(22, 22, 24);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Choice {
    Add(ShortcutKind),
    Action,
}

const CHOICES: &[(Choice, &str)] = &[
    (Choice::Add(ShortcutKind::File), "文件"),
    (Choice::Add(ShortcutKind::Folder), "文件夹"),
    (Choice::Add(ShortcutKind::App), "应用"),
    (Choice::Add(ShortcutKind::Url), "URL"),
    (Choice::Add(ShortcutKind::Text), "文本"),
    (Choice::Action, "动作"),
];

#[derive(Clone, Default)]
struct SettingForm {
    kind: usize,
    target: String,
    alias: String,
    alias_error: String,
    target_error: String,
    focus_alias: bool,
}

pub fn draw(ui: &mut egui::Ui, close: &AtomicBool, placed: &AtomicBool, reset: &AtomicBool) {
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
    let id = egui::Id::unique("command-block-setting-form");
    let mut form = ui
        .ctx()
        .data(|data| data.get_temp::<SettingForm>(id))
        .unwrap_or_default();
    if reset.swap(false, Ordering::Relaxed) {
        form = SettingForm::default();
    }
    egui::Frame::new()
        .fill(BACKGROUND)
        .inner_margin(egui::Margin::symmetric(28, 22))
        .show(ui, |ui| {
            ui.horizontal_top(|ui| {
                ui.vertical(|ui| {
                    caption(ui, "类型");
                    let selected = CHOICES
                        .get(form.kind)
                        .map(|item| item.1)
                        .unwrap_or(CHOICES[0].1);
                    let previous = form.kind;
                    egui::ComboBox::from_id_salt("setting-kind")
                        .selected_text(selected)
                        .width(132.0)
                        .show_ui(ui, |ui| {
                            for (index, (_, label)) in CHOICES.iter().enumerate() {
                                ui.selectable_value(&mut form.kind, index, *label);
                            }
                        });
                    if form.kind != previous {
                        form.target.clear();
                        form.target_error.clear();
                        form.alias_error.clear();
                    }
                    ui.add_space(18.0);
                    let picked = current_choice(form.kind);
                    if let Some(folder) = picks_folder(picked) {
                        caption(ui, "选择");
                        if ui
                            .add_sized([88.0, 28.0], egui::Button::new("选择"))
                            .clicked()
                            && let Some(path) = dialog::pick_path(folder)
                        {
                            form.target = path;
                            form.target_error.clear();
                        }
                    }
                });
                ui.add_space(28.0);
                ui.vertical(|ui| {
                    ui.add_space(18.0);
                    let choice = current_choice(form.kind);
                    target_field(ui, &mut form, choice);
                    ui.add_space(16.0);
                    alias_field(ui, &mut form);
                });
            });
            ui.add_space((ui.available_height() - 36.0).max(0.0));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .add_sized([72.0, 28.0], egui::Button::new("确认"))
                    .clicked()
                {
                    apply_confirm(&mut form);
                }
            });
        });
    if form.focus_alias {
        ui.ctx().request_repaint();
    }
    ui.ctx().data_mut(|data| data.insert_temp(id, form));
}

fn current_choice(kind: usize) -> Choice {
    CHOICES
        .get(kind)
        .map(|item| item.0)
        .unwrap_or(Choice::Add(ShortcutKind::File))
}

fn picks_folder(choice: Choice) -> Option<bool> {
    match choice {
        Choice::Add(ShortcutKind::Folder) => Some(true),
        Choice::Add(ShortcutKind::File | ShortcutKind::App) => Some(false),
        _ => None,
    }
}

fn target_field(ui: &mut egui::Ui, form: &mut SettingForm, choice: Choice) {
    let error = !form.target_error.is_empty();
    field_frame(error).show(ui, |ui| {
        ui.set_min_width(420.0);
        ui.set_min_height(28.0);
        match choice {
            Choice::Action => {
                ui.label(egui::RichText::new("动作以后再加").size(14.0).color(MUTED));
            }
            Choice::Add(ShortcutKind::Url | ShortcutKind::Text) => {
                let hint = if matches!(choice, Choice::Add(ShortcutKind::Url)) {
                    "https://"
                } else {
                    "要复制的文本"
                };
                edit_line(ui, &mut form.target, hint, &form.target_error);
            }
            _ => {
                let shown = if form.target.is_empty() {
                    "尚未选择".to_string()
                } else {
                    command_block::engine::path_suffix(&form.target, 42)
                };
                let color = if form.target.is_empty() { MUTED } else { VALUE };
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new(shown).size(14.0).color(color));
                    if error {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(
                                egui::RichText::new(&form.target_error)
                                    .size(13.0)
                                    .color(FAIL),
                            );
                        });
                    }
                });
            }
        }
    });
}

fn alias_field(ui: &mut egui::Ui, form: &mut SettingForm) {
    let error = !form.alias_error.is_empty();
    field_frame(error).show(ui, |ui| {
        ui.set_min_width(420.0);
        ui.set_min_height(28.0);
        let output = edit_line(ui, &mut form.alias, "别名", &form.alias_error);
        if output.changed() {
            form.alias_error.clear();
        }
        if form.focus_alias {
            output.request_focus();
            form.focus_alias = false;
        }
    });
}

fn edit_line(
    ui: &mut egui::Ui,
    text: &mut String,
    hint: &str,
    error: &str,
) -> egui::WidgetAtomResponse {
    ui.horizontal(|ui| {
        let hint_width = if error.is_empty() {
            0.0
        } else {
            measure(ui, error)
        };
        let width = (ui.available_width() - hint_width - 8.0).max(80.0);
        let response = egui::TextEdit::singleline(text)
            .hint_text(hint)
            .font(egui::FontId::new(14.0, egui::FontFamily::Proportional))
            .desired_width(width)
            .frame(egui::Frame::NONE)
            .show(ui)
            .response;
        if !error.is_empty() {
            ui.label(egui::RichText::new(error).size(13.0).color(FAIL));
        }
        response
    })
    .inner
}

fn apply_confirm(form: &mut SettingForm) {
    form.alias_error.clear();
    form.target_error.clear();
    let Some((choice, _)) = CHOICES.get(form.kind) else {
        return;
    };
    let Choice::Add(kind) = *choice else {
        form.alias_error = "动作以后再加".to_string();
        form.focus_alias = true;
        return;
    };
    match command_block::engine::save_new_shortcut(kind, form.alias.trim(), form.target.trim()) {
        Ok(()) => {
            command_block::journal::note("frontend", "添加快捷方式");
            form.alias.clear();
            form.target.clear();
        }
        Err(err) => show_error(form, err),
    }
}

fn show_error(form: &mut SettingForm, err: AddShortcutError) {
    match err {
        AddShortcutError::Duplicate => mark_alias(form, "别名重复"),
        AddShortcutError::EmptyAlias => mark_alias(form, "需要别名"),
        AddShortcutError::BadAlias => mark_alias(form, "别名无效"),
        AddShortcutError::Save => mark_alias(form, "无法保存"),
        AddShortcutError::EmptyTarget => form.target_error = "需要路径".to_string(),
        AddShortcutError::BadTarget => form.target_error = "需要网址".to_string(),
    }
}

fn mark_alias(form: &mut SettingForm, message: &str) {
    form.alias_error = message.to_string();
    form.focus_alias = true;
}

fn caption(ui: &mut egui::Ui, text: &str) {
    ui.label(egui::RichText::new(text).size(12.0).color(MUTED));
}

fn field_frame(error: bool) -> egui::Frame {
    egui::Frame::new()
        .fill(FIELD)
        .stroke(egui::Stroke::new(1.0, if error { FAIL } else { BORDER }))
        .corner_radius(6)
        .inner_margin(egui::Margin::symmetric(10, 6))
}

fn measure(ui: &egui::Ui, text: &str) -> f32 {
    let font = egui::FontId::new(13.0, egui::FontFamily::Proportional);
    ui.painter()
        .layout_no_wrap(text.to_string(), font, FAIL)
        .size()
        .x
}
