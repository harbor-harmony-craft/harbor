//! EffectCraft on the shared HarmonyOS shell (`ports/shell`): zero patches to `upstream/effectcraft/`.

use effectcraft_engine::Session;
use effectcraft_ui_egui::EffectcraftApp;
use eframe::egui;
use eframe_ohos_host as host;
use openharmony_ability_derive::ability;

struct EffectCraftHost {
    app: EffectcraftApp,
    docs_root: std::path::PathBuf,
    ohos_font_injected: bool,
}

impl host::HostApp for EffectCraftHost {
    fn host_tick(&mut self, ctx: &egui::Context, _state: &host::HostState) {
        if !self.ohos_font_injected {
            let font_path = [
                "/system/fonts/HarmonyOS_Sans_SC.ttf",
                "/system/fonts/HarmonyOS_Sans_SC_Regular.ttf",
            ]
            .into_iter()
            .find(|p| std::path::Path::new(p).is_file());
            if let Some(path) = font_path
                && let Ok(bytes) = std::fs::read(path)
            {
                ctx.add_font(egui::epaint::text::FontInsert::new(
                    "HarmonyOS_Sans_SC",
                    egui::FontData::from_owned(bytes),
                    vec![
                        egui::epaint::text::InsertFontFamily {
                            family: egui::FontFamily::Proportional,
                            priority: egui::epaint::text::FontPriority::Lowest,
                        },
                        egui::epaint::text::InsertFontFamily {
                            family: egui::FontFamily::Monospace,
                            priority: egui::epaint::text::FontPriority::Lowest,
                        },
                    ],
                ));
                self.ohos_font_injected = true;
            }
        }
    }

    fn save_finished(&mut self, _name: &str) {}
}

impl eframe::App for EffectCraftHost {
    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        self.app.tick(ctx, frame);
        self.app.finish_ime_logic(ctx);
        self.app.close_path(ctx);
    }

    fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        host::feed_dropped_files(raw, &self.docs_root);
        self.app.raw_input_hook(ctx, raw);
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        self.app.ui(ui, frame);
    }

    fn on_exit(&mut self) {
        self.app.on_exit();
    }
}

#[ability]
pub fn openharmony_app(ability: openharmony_ability::OpenHarmonyApp) {
    effectcraft_ui_egui::set_harbor_update_hook(host::harbor_feed::check_app_update_tuple);
    let docs_root = host::app_data_dir(&ability)
        .map(|d| d.join("opened"))
        .unwrap_or_else(|| std::env::temp_dir().join("effectcraft-ohos-opened"));
    let result = host::run("EffectCraft", ability, move |cc| {
        effectcraft_ui_egui::framework::install_headless(&cc.egui_ctx);

        let session = Session::default();
        let mut app = EffectcraftApp::new(session);
        app.set_startup_update_check(false);
        app.ui.start_screen = true;
        app.hooks.system_theme = Some(Box::new(|_| {
            host::system_dark().map(|dark| {
                if dark {
                    egui::Theme::Dark
                } else {
                    egui::Theme::Light
                }
            })
        }));

        Box::new(EffectCraftHost {
            app,
            docs_root,
            ohos_font_injected: false,
        })
    });
    ohos_hilog_binding::hilog_info!(format!("EffectCraft run_native returned {result:?}").as_str());
    host::set_last_result(format!("{result:?}"));
}

host::export_napi_bridge!();
