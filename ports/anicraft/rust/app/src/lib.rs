//! AniCraft on the shared HarmonyOS shell (`ports/shell`): temporary Cargo lib exposure reversed cleanly in `build.ps1`.

use anicraft_app::app::App;
use anicraft_engine::Session;
use eframe::egui;
use eframe_ohos_host as host;
use openharmony_ability_derive::ability;

struct AniCraftHost {
    app: App,
    docs_root: std::path::PathBuf,
    ohos_font_injected: bool,
}

impl host::HostApp for AniCraftHost {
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
                            priority: egui::FontPriority::Lowest,
                        },
                    ],
                ));
                self.ohos_font_injected = true;
            }
        }
    }

    fn save_finished(&mut self, _name: &str) {}
}

impl eframe::App for AniCraftHost {
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        host::feed_dropped_files(raw, &self.docs_root);
        self.app.raw_input_hook(ctx, raw);
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        self.app.ui(ui, frame);
    }

    fn on_exit(&mut self, gl: Option<&eframe::glow::Context>) {
        self.app.on_exit(gl);
    }
}

#[ability]
pub fn openharmony_app(ability: openharmony_ability::OpenHarmonyApp) {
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
        .unwrap_or_else(|| std::env::temp_dir().join("anicraft-ohos-opened"));
    anicraft_app::app::set_system_opener(host::local_web::open_local_path);
    anicraft_app::updates::set_harbor_update_hook(host::harbor_feed::check_app_update_tuple);
    let result = host::run("AniCraft", ability, move |cc| {
        let session = Session::new(anicraft_engine::doc::sample::demo());
        let app = App::new(cc, session, None);
        Box::new(AniCraftHost {
            app,
            docs_root,
            ohos_font_injected: false,
        })
    });
    ohos_hilog_binding::hilog_info!(format!("AniCraft run_native returned {result:?}").as_str());
    host::set_last_result(format!("{result:?}"));
}

host::export_napi_bridge!();
