//! LightCraft on the shared HarmonyOS shell (`ports/shell`): zero patches to `upstream/lightcraft/`.

use std::path::Path;

use eframe::egui;
use eframe_ohos_host as host;
use lightcraft_engine::Session;
use lightcraft_ui_egui::{LightcraftApp, Services};
use openharmony_ability_derive::ability;

struct LightCraftHost {
    app: LightcraftApp,
    docs_root: std::path::PathBuf,
    ohos_font_injected: bool,
}

impl host::HostApp for LightCraftHost {
    fn host_tick(&mut self, ctx: &egui::Context, _state: &host::HostState) {
        if !self.ohos_font_injected {
            let font_path = ["/system/fonts/HarmonyOS_Sans_SC.ttf", "/system/fonts/HarmonyOS_Sans_SC_Regular.ttf"]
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

impl eframe::App for LightCraftHost {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        egui::Color32::from_rgb(12, 12, 12).to_normalized_gamma_f32()
    }

    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.app.drain_ui_completions(ctx);
        self.app.logic(ctx);
    }

    fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        host::feed_dropped_files(raw, &self.docs_root);
        self.app.drain_ui_completions(ctx);
        self.app.raw_input_hook(ctx, raw);
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.app.ui(ui);
    }
}

#[ability]
pub fn openharmony_app(ability: openharmony_ability::OpenHarmonyApp) {
    lightcraft_ui_egui::set_harbor_update_hook(host::harbor_feed::check_app_update_tuple);
    let docs_root = host::app_data_dir(&ability)
        .map(|d| d.join("opened"))
        .unwrap_or_else(|| std::env::temp_dir().join("lightcraft-ohos-opened"));
    lightcraft_engine::gpu::set_enabled(false);
    if let Some(tag) = host::system_language_tag()
        && let Some(locale) = lightcraft_ui_egui::i18n::locale_from_tags(&[tag])
    {
        lightcraft_ui_egui::i18n::set_default_language(locale);
        lightcraft_ui_egui::i18n::set_language(locale);
    }

    let result = host::run("LightCraft", ability, move |cc| {
        let services = Services {
            write: Some(Box::new(|p: &str, bytes: &[u8]| {
                host::write_path(Path::new(p), bytes).map_err(|e| e.to_string())
            })),
            write_new: Some(Box::new(|p: &str, bytes: &[u8]| {
                host::write_path(Path::new(p), bytes).map_err(|e| e.to_string())
            })),
            open_url: Some(Box::new(|url: &str| {
                host::request_url(url);
                Ok(())
            })),
            system_theme: Some(Box::new(|_| {
                host::system_dark().map(|dark| {
                    if dark {
                        egui::Theme::Dark
                    } else {
                        egui::Theme::Light
                    }
                })
            })),
            ..Services::default()
        };

        let mut app = LightcraftApp::new(Session::new(), services);
        if let Err(err) = app.try_install_framework(&cc.egui_ctx) {
            host::log_info(&format!("lightcraft try_install_framework failed: {err}"));
        }
        app.set_startup_update_check(false);
        app.integrated_titlebar = false;
        lightcraft_ui_egui::panels::empty_library::open_on_empty_library(&mut app);

        Box::new(LightCraftHost {
            app,
            docs_root,
            ohos_font_injected: false,
        })
    });
    ohos_hilog_binding::hilog_info!(format!("LightCraft run_native returned {result:?}").as_str());
    host::set_last_result(format!("{result:?}"));
}

host::export_napi_bridge!();
