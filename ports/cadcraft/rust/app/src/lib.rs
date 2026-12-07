//! CADCraft on the shared HarmonyOS shell (`ports/shell`): zero patches to `upstream/cadcraft/`.

use cadcraft_engine::Session;
use cadcraft_ui_egui::{CadApp, Services};
use eframe::egui;
use eframe_ohos_host as host;
use openharmony_ability_derive::ability;

fn install_io() {
    cadcraft_engine::cmd::file::set_io(cadcraft_engine::cmd::file::IoHooks {
        read: |b, name| cadcraft_io::read(b, name).map_err(|e| e.to_string()),
        write: |d, name| cadcraft_io::write(d, name).map_err(|e| e.to_string()),
        plot: Some(|d, space, opts| cadcraft_io::plotter::plot(d, space, opts).map_err(|e| e.to_string())),
    });
    cadcraft_engine::cmd::file::set_noted_io(cadcraft_engine::cmd::file::NotedIo {
        write: |d, name| cadcraft_io::write_framed_noted(d, name, None).map_err(|e| e.to_string()),
        plot: |d, space, opts| cadcraft_io::plotter::plot_noted(d, space, opts).map_err(|e| e.to_string()),
    });
    cadcraft_engine::cmd::file::set_image_decoder(|b| cadcraft_io::raster::decode(b).map_err(|e| e.to_string()));
    cadcraft_engine::cmd::file::set_write_as(|d, name, o| {
        cadcraft_io::write_with(d, name, &cadcraft_io::SaveOptions { version: o.version, binary: o.binary })
            .map_err(|e| e.to_string())
    });
    cadcraft_engine::cmd::exchange::set_pdf_import(|bytes, options| {
        cadcraft_io::pdf_read::read_json(bytes, options).map_err(|e| e.to_string())
    });
    cadcraft_engine::cmd::file::set_entity_codec(cadcraft_engine::cmd::file::EntityCodec {
        groups: cadcraft_io::entity_groups,
        entity: cadcraft_io::entity_from_groups,
    });
    cadcraft_engine::cmd::file::set_entity_sub_record(cadcraft_io::entity_sub_record);
    cadcraft_engine::cmd::file::set_object_records(cadcraft_io::object_records);
    cadcraft_engine::cmd::file::set_proxies_lost(cadcraft_io::proxies_lost);
    cadcraft_engine::cmd::file::set_dwg_compat_lost(cadcraft_io::dwg_compat_lost);
    cadcraft_engine::cmd::file::set_dwg_notes(cadcraft_io::dwg_notes);
}

struct CadCraftHost {
    cad: CadApp,
    docs_root: std::path::PathBuf,
    ohos_font_injected: bool,
}

impl host::HostApp for CadCraftHost {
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

impl eframe::App for CadCraftHost {
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        host::feed_dropped_files(raw, &self.docs_root);
        self.cad.raw_input_hook(ctx, raw);
        self.cad.before_input(ctx);
    }

    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.cad.guarded_logic(ctx);
        self.cad.close_path(ctx);
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        cadcraft_ui_egui::framework::before_ui(ui.ctx(), &*frame);
        self.cad.guarded_ui(ui);

        let ctx = ui.ctx();
        let screen = ctx.input(|i| i.content_rect());
        let fill = host::sample_title_bar_fill(ctx, ui.layer_id())
            .unwrap_or_else(|| ui.style().visuals.panel_fill);
        let cover = egui::Rect::from_min_max(
            egui::pos2(screen.right() - 132.0, screen.top()),
            egui::pos2(screen.right(), screen.top() + 38.0),
        );
        ctx.layer_painter(egui::LayerId::new(
            egui::Order::Middle,
            ui.scope_id().with("ohos_cadcraft_caption_cover"),
        ))
        .rect_filled(cover, 0.0, fill);
    }

    fn on_exit(&mut self) {
        self.cad.cancel_screenshots();
        self.cad.shutdown_autosave();
    }

    fn persist_egui_memory(&self) -> bool {
        false
    }
}

#[ability]
pub fn openharmony_app(ability: openharmony_ability::OpenHarmonyApp) {
    cadcraft_ui_egui::set_harbor_update_hook(host::harbor_feed::check_app_update_tuple);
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
        .unwrap_or_else(|| std::env::temp_dir().join("cadcraft-ohos-opened"));
    install_io();

    let result = host::run("CADCraft", ability, move |cc| {
        cadcraft_ui_egui::framework::install_headless(&cc.egui_ctx);
        let mut cad = CadApp::new(Session::empty(), Services::default());
        cad.integrated_titlebar = true;
        cad.system_languages = std::env::var("LANG")
            .ok()
            .filter(|v| !v.is_empty())
            .into_iter()
            .collect();
        if let Some(rs) = cc.wgpu_render_state.as_ref() {
            cad.set_wgpu(rs, None);
        }
        Box::new(CadCraftHost {
            cad,
            docs_root,
            ohos_font_injected: false,
        })
    });
    ohos_hilog_binding::hilog_info!(format!("CADCraft run_native returned {result:?}").as_str());
    host::set_last_result(format!("{result:?}"));
}

host::export_napi_bridge!();
