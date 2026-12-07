//! TextureCraft on the shared HarmonyOS shell (`ports/shell`): zero patches to `upstream/texturecraft/`.

use eframe::egui;
use eframe_ohos_host as host;
use openharmony_ability_derive::ability;
use texturecraft_engine::Session;
use texturecraft_ui_egui::TextureCraftApp;
use texturecraft_ui_egui::titlebar::TitleBar;

struct TextureCraftHost {
    app: TextureCraftApp,
    ohos_font_injected: bool,
}

impl host::HostApp for TextureCraftHost {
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

impl eframe::App for TextureCraftHost {
    fn auto_save_interval(&self) -> std::time::Duration {
        self.app.auto_save_interval()
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        self.app.save(storage);
    }

    fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        self.app.raw_input_hook(ctx, raw);
    }

    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        self.app.logic(ctx, frame);
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        texturecraft_ui_egui::framework::before_ui(ui.ctx(), &*frame);
        self.app.ui(ui, frame);
    }

    fn on_exit(&mut self) {
        texturecraft_engine::link_cmds::stop_running_cooks();
        self.app.save_shader_cache();
        self.app.on_exit();
    }
}

#[ability]
pub fn openharmony_app(ability: openharmony_ability::OpenHarmonyApp) {
    texturecraft_ui_egui::set_harbor_update_hook(host::harbor_feed::check_app_update_tuple);
    if let Some(dir) = host::app_data_dir(&ability) {
        #[cfg(unix)]
        {
            let fonts_link = dir.join(".fonts");
            if !fonts_link.exists() {
                let _ = std::os::unix::fs::symlink("/system/fonts", &fonts_link);
            }
            unsafe {
                std::env::set_var("HOME", &dir);
            }
        }
    }
    texturecraft_ui_egui::i18n::set_language(texturecraft_ui_egui::i18n::os_language());

    let result = host::run("TextureCraft", ability, |cc| {
        texturecraft_ui_egui::framework::install_headless(&cc.egui_ctx);
        let session = Session::closed().unwrap_or_else(|e| {
            ohos_hilog_binding::hilog_warn!(
                format!("TextureCraft Session::closed failed: {e}").as_str()
            );
            panic!("TextureCraft Session::closed failed: {e}")
        });
        let mut app = TextureCraftApp::new(cc, session);
        app.title_bar = TitleBar::System;
        Box::new(TextureCraftHost {
            app,
            ohos_font_injected: false,
        })
    });
    ohos_hilog_binding::hilog_info!(format!("TextureCraft run_native returned {result:?}").as_str());
    host::set_last_result(format!("{result:?}"));
}

host::export_napi_bridge!();
