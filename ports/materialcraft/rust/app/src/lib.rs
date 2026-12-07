//! MaterialCraft on the shared HarmonyOS shell (`ports/shell`): zero patches to `upstream/materialcraft/`.

use craft_settings::Location;
use eframe::egui;
use eframe_ohos_host as host;
use materialcraft_ui_egui::{MaterialCraftApp, StartOptions};
use openharmony_ability_derive::ability;

struct MaterialCraftHost {
    app: MaterialCraftApp,
    docs_root: std::path::PathBuf,
    ohos_font_injected: bool,
}

impl host::HostApp for MaterialCraftHost {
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

impl eframe::App for MaterialCraftHost {
    fn auto_save_interval(&self) -> std::time::Duration {
        self.app.auto_save_interval()
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        self.app.save(storage);
    }

    fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        host::feed_dropped_files(raw, &self.docs_root);
        self.app.raw_input_hook(ctx, raw);
    }

    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        self.app.logic(ctx, frame);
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
    materialcraft_ui_egui::set_harbor_update_hook(host::harbor_feed::check_app_update_tuple);
    let data_dir = host::app_data_dir(&ability);
    if let Some(dir) = &data_dir {
        #[cfg(unix)]
        {
            let fonts_link = dir.join(".fonts");
            if !fonts_link.exists() {
                let _ = std::os::unix::fs::symlink("/system/fonts", &fonts_link);
            }
            unsafe {
                std::env::set_var("HOME", dir);
            }
        }
    }
    let settings = data_dir
        .as_ref()
        .map(|dir| Location::Dir(dir.join("settings")))
        .unwrap_or(Location::Memory);
    let docs_root = data_dir
        .map(|dir| dir.join("opened"))
        .unwrap_or_else(|| std::env::temp_dir().join("materialcraft-ohos-opened"));

    let result = host::run("MaterialCraft", ability, move |cc| {
        let session = materialcraft_engine::new_session();
        let start = StartOptions {
            frame: None,
            settings,
            legacy_settings: None,
        };
        let app = MaterialCraftApp::new(cc, session, start);
        Box::new(MaterialCraftHost {
            app,
            docs_root,
            ohos_font_injected: false,
        })
    });
    ohos_hilog_binding::hilog_info!(format!("MaterialCraft run_native returned {result:?}").as_str());
    host::set_last_result(format!("{result:?}"));
}

host::export_napi_bridge!();
