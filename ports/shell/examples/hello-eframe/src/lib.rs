//! Minimal `eframe::App` example running on `eframe-ohos-host` (`ports/shell`).

use eframe::egui;
use eframe_ohos_host as host;
use openharmony_ability_derive::ability;

struct HelloApp {
    text: String,
    dirty: bool,
    confirm_close: bool,
    allow_close: bool,
}

impl Default for HelloApp {
    fn default() -> Self {
        Self {
            text: "Hello HarmonyOS from eframe-ohos-host!".to_owned(),
            dirty: false,
            confirm_close: false,
            allow_close: false,
        }
    }
}

impl eframe::App for HelloApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        if ctx.input(|i| i.viewport().close_requested()) && self.dirty && !self.allow_close {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.confirm_close = true;
        }

        egui::Panel::top("title_bar").show(ui, |ui| {
            ui.horizontal(|ui| {
                if ui.label("Hello eframe (HarmonyOS)").interact(egui::Sense::drag()).drag_started() {
                    ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("×").clicked() {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                    let maximized = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
                    if ui.button(if maximized { "❐" } else { "□" }).clicked() {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!maximized));
                    }
                    if ui.button("—").clicked() {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
                    }
                });
            });
        });

        egui::CentralPanel::default().show(ui, |ui| {
            ui.heading("Shared Shell Smoke App");
            if ui.text_edit_multiline(&mut self.text).changed() {
                self.dirty = true;
            }
            ui.checkbox(&mut self.dirty, "Unsaved changes (tests Alt+F4 / × close guard)");
            egui::ScrollArea::vertical().show(ui, |ui| {
                for i in 1..=40 {
                    ui.label(format!("Scrollable row {i}"));
                }
            });
        });

        if self.confirm_close {
            egui::Window::new("Unsaved Changes").collapsible(false).show(&ctx, |ui| {
                ui.label("Close without saving?");
                ui.horizontal(|ui| {
                    if ui.button("Discard & Close").clicked() {
                        self.allow_close = true;
                        self.confirm_close = false;
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                    if ui.button("Cancel").clicked() {
                        self.confirm_close = false;
                    }
                });
            });
        }
    }
}

impl host::HostApp for HelloApp {
    fn host_tick(&mut self, _ctx: &egui::Context, _state: &host::HostState) {}
    fn save_finished(&mut self, _name: &str) {
        self.dirty = false;
    }
}

#[ability]
fn openharmony_app(app: openharmony_ability::OpenHarmonyApp) {
    host::ENTRY_RAN.store(true, std::sync::atomic::Ordering::Relaxed);
    let result = host::run("HelloEframe", app, |_cc| Box::new(HelloApp::default()));
    host::set_last_result(format!("{result:?}"));
}

host::export_napi_bridge!();
