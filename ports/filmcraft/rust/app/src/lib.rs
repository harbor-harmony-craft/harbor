//! FilmCraft on the shared HarmonyOS shell (`ports/shell`): zero patches to `upstream/filmcraft/`.

use eframe::egui;
use eframe_ohos_host as host;
use filmcraft_engine::Session;
use filmcraft_ui_egui::FilmcraftApp;
use openharmony_ability_derive::ability;

struct FilmCraftHost {
    app: FilmcraftApp,
    docs_root: std::path::PathBuf,
    ohos_font_injected: bool,
}

impl host::HostApp for FilmCraftHost {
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

impl eframe::App for FilmCraftHost {
    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        self.app.logic(ctx, frame);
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
    filmcraft_ui_egui::set_harbor_update_hook(host::harbor_feed::check_app_update_tuple);
    let data_dir = host::app_data_dir(&ability);
    if let Some(dir) = &data_dir {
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
    let docs_root = data_dir
        .map(|d| d.join("opened"))
        .unwrap_or_else(|| std::env::temp_dir().join("filmcraft-ohos-opened"));
    let result = host::run("FilmCraft", ability, move |cc| {
        filmcraft_ui_egui::framework::install_headless(&cc.egui_ctx);
        filmcraft_ui_egui::install_ime_reset_callbacks(&cc.egui_ctx);

        let session = Session::default();
        let mut app = FilmcraftApp::new(session);
        app.set_startup_update_check(false);
        app.integrated_titlebar = false;
        if let Some(rs) = cc.wgpu_render_state.clone() {
            app.set_wgpu(rs);
        }
        app.hooks.open_url = Some(Box::new(|url: &str| {
            host::request_url(url);
            Ok(())
        }));
        app.hooks.clipboard_text = Some(Box::new(host::clipboard::get_text));
        app.hooks.system_languages = Some(Box::new(|| {
            host::system_language_tag().into_iter().collect()
        }));
        app.hooks.system_theme = Some(Box::new(|_| {
            host::system_dark().map(|dark| {
                if dark {
                    egui::Theme::Dark
                } else {
                    egui::Theme::Light
                }
            })
        }));

        Box::new(FilmCraftHost {
            app,
            docs_root,
            ohos_font_injected: false,
        })
    });
    ohos_hilog_binding::hilog_info!(format!("FilmCraft run_native returned {result:?}").as_str());
    host::set_last_result(format!("{result:?}"));
}

host::export_napi_bridge!();
