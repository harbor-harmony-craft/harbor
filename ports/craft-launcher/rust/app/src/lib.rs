#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unimplemented,
    clippy::todo,
    clippy::unreachable
)]

//! Craft Launcher on the OpenHarmony host (`eframe-ohos-host`).
//!
//! All windowing, OpenGL rendering, IME, scaling, theme sync, and URL opening run through the
//! shared `eframe-ohos-host` shell. This crate adapts `artcraft_launcher_ui_egui::LauncherUi`
//! to `eframe::App` + `host::HostApp` and exposes the ArkTS `HostWorker` NAPI bridge alongside
//! `host::export_napi_bridge!()`.

mod backend;
mod feed;
mod host;
mod signer_bridge;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use artcraft_launcher_core::details::{MAX_SCREENSHOT_BYTES, looks_like_jpeg};
use artcraft_launcher_core::protocol::Event;
use artcraft_launcher_ui_egui::{Host, LauncherUi, Settings, TitleBar};
use eframe_ohos_host as shell_host;
use napi_derive_ohos::napi;
use napi_ohos::bindgen_prelude::Uint8Array;
use openharmony_ability_derive::ability;

use backend::{HarmonyBackend, PendingShot, Shared};
use signer_bridge::{OAuthServer, SignRunner};

struct BmRunner {
    running: AtomicBool,
    output: Mutex<Option<String>>,
}

impl BmRunner {
    fn new() -> Self {
        Self {
            running: AtomicBool::new(false),
            output: Mutex::new(None),
        }
    }

    fn start(self: &Arc<Self>, action: i32, argument: String) -> i32 {
        let valid = (1..=4).contains(&action) && (action == 3 || !argument.is_empty());
        if !valid {
            return -1;
        }
        if self
            .running
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return 0;
        }
        if let Ok(mut slot) = self.output.lock() {
            *slot = None;
        }
        let runner = Arc::clone(self);
        std::thread::spawn(move || {
            let mut cmd = std::process::Command::new("/system/bin/bm");
            match action {
                1 => {
                    let canonical = std::fs::canonicalize(&argument)
                        .map(|p| p.display().to_string())
                        .unwrap_or_else(|e| format!("err:{e}"));
                    let size = std::fs::metadata(&argument)
                        .map(|m| m.len().to_string())
                        .unwrap_or_else(|e| format!("err:{e}"));
                    ohos_hilog_binding::hilog_info!(
                        "harbor bm install: arg={} canonical={} size={}",
                        argument,
                        canonical,
                        size
                    );
                    let _ = std::process::Command::new("/system/bin/toybox")
                        .args(["chmod", "644", &argument])
                        .status();
                    cmd.args(["install", "-r", "-p", &argument]);
                }
                2 => {
                    cmd.args(["uninstall", "-n", &argument]);
                }
                3 => {
                    cmd.args(["dump", "-a"]);
                }
                _ => {
                    cmd.args(["dump", "-n", &argument]);
                }
            }
            let message = match cmd.output() {
                Ok(out) => {
                    let code = out.status.code().unwrap_or(-1);
                    let mut combined = String::from_utf8_lossy(&out.stdout).into_owned();
                    let stderr = String::from_utf8_lossy(&out.stderr);
                    if !stderr.is_empty() {
                        combined.push_str(&stderr);
                    }
                    if action == 1 && (code != 0 || combined.to_ascii_lowercase().contains("error:")) {
                        ohos_hilog_binding::hilog_warn!(
                            "harbor bm install finished code={code}: {combined}"
                        );
                    }
                    format!("done:{code}\n{combined}")
                }
                Err(err) => format!("done:-1\n{err}"),
            };
            if let Ok(mut slot) = runner.output.lock() {
                *slot = Some(message);
            }
            runner.running.store(false, Ordering::SeqCst);
            winit::platform::ohos::request_redraw();
        });
        1
    }

    fn poll(&self) -> String {
        if let Ok(mut slot) = self.output.lock() {
            slot.take().unwrap_or_default()
        } else {
            String::new()
        }
    }
}

struct LauncherBridge {
    shared: Arc<Shared>,
    events: Arc<Mutex<Vec<Event>>>,
    fetches: Arc<Mutex<Vec<PendingShot>>>,
    shots: Mutex<Vec<PendingShot>>,
    bm: Arc<BmRunner>,
    signer: Arc<SignRunner>,
    oauth: OAuthServer,
}

static BRIDGE: OnceLock<LauncherBridge> = OnceLock::new();

fn bridge() -> &'static LauncherBridge {
    BRIDGE.get_or_init(|| LauncherBridge {
        shared: Arc::new(Shared::new()),
        events: Arc::new(Mutex::new(Vec::new())),
        fetches: Arc::new(Mutex::new(Vec::new())),
        shots: Mutex::new(Vec::new()),
        bm: Arc::new(BmRunner::new()),
        signer: Arc::new(SignRunner::new()),
        oauth: OAuthServer::new(),
    })
}

#[derive(Default)]
struct HarmonyHost;

impl Host for HarmonyHost {
    fn title_bar(&self) -> TitleBar {
        TitleBar::Custom
    }
}

struct CraftLauncherApp {
    launcher: LauncherUi,
    host: HarmonyHost,
}

impl eframe::App for CraftLauncherApp {
    fn logic(&mut self, ctx: &eframe::egui::Context, _frame: &mut eframe::Frame) {
        self.launcher.logic(ctx, &mut self.host);
    }

    fn ui(&mut self, ui: &mut eframe::egui::Ui, _frame: &mut eframe::Frame) {
        self.launcher.ui(ui, &mut self.host);

        // Cover Craft Launcher's in-canvas Windows caption buttons (`137 x 46.5` pt top-right) so
        // HarmonyOS's native min/max/close buttons sit cleanly over the unified header fill
        // without erasing the 1 pt bottom hairline (`HEADER_H = 48.0`) or vertical Settings rule.
        let ctx = ui.ctx();
        let screen = ctx.input(|i| i.content_rect());
        let fill = shell_host::sample_title_bar_fill(ctx, ui.layer_id())
            .unwrap_or_else(|| ui.style().visuals.panel_fill);
        let cover = eframe::egui::Rect::from_min_max(
            eframe::egui::pos2(screen.right() - 137.0, screen.top()),
            eframe::egui::pos2(screen.right(), screen.top() + 46.5),
        );
        ctx.layer_painter(eframe::egui::LayerId::new(
            eframe::egui::Order::Middle,
            ui.scope_id().with("ohos_launcher_caption_cover"),
        ))
        .rect_filled(cover, 0.0, fill);
    }
}

impl shell_host::HostApp for CraftLauncherApp {
    fn host_tick(&mut self, ctx: &eframe::egui::Context, state: &shell_host::HostState) {
        if let Some(tag) = state.language.as_deref() {
            artcraft_launcher_ui_egui::set_system_locales(&[tag.to_string()]);
        }
        // Poll host events periodically when a background task or check may be active, without
        // forcing a continuous 60fps loop when idle.
        let has_pending = {
            let br = bridge();
            let has_events = !br.events.lock().unwrap_or_else(|e| e.into_inner()).is_empty();
            let has_results = !br.shared.results.lock().unwrap_or_else(|e| e.into_inner()).is_empty();
            let has_progress = !br.shared.progress.lock().unwrap_or_else(|e| e.into_inner()).is_empty();
            has_events || has_results || has_progress
        };
        if has_pending {
            ctx.request_repaint();
        }
    }

    fn save_finished(&mut self, _name: &str) {}
}

#[ability]
fn openharmony_app(app: openharmony_ability::OpenHarmonyApp) {
    ohos_hilog_binding::hilog_info!("Craft Launcher ability entry reached");
    shell_host::ENTRY_RAN.store(true, Ordering::Relaxed);
    shell_host::log_info("Craft Launcher ability entry reached");
    let br = bridge();
    let result = shell_host::run("Craft Launcher", app, move |cc| {
        if let Some(tag) = shell_host::system_language_tag() {
            artcraft_launcher_ui_egui::set_system_locales(&[tag]);
        }
        let backend = HarmonyBackend::new(
            Arc::clone(&br.shared),
            Arc::clone(&br.events),
            Arc::clone(&br.fetches),
        );
        let launcher = LauncherUi::new(&cc.egui_ctx, Box::new(backend), Settings::default());
        Box::new(CraftLauncherApp {
            launcher,
            host: HarmonyHost,
        })
    });
    ohos_hilog_binding::hilog_info!(format!("Craft Launcher run returned {result:?}").as_str());
    shell_host::set_last_result(format!("{result:?}"));
    log::info!("Craft Launcher eframe entry returned: {result:?}");
}

shell_host::export_napi_bridge!();

#[napi]
fn take_fetch_request() -> String {
    let br = bridge();
    let next = {
        let mut fetches = br.fetches.lock().unwrap_or_else(|e| e.into_inner());
        if fetches.is_empty() {
            return String::new();
        }
        fetches.remove(0)
    };
    let mut shots = br.shots.lock().unwrap_or_else(|e| e.into_inner());
    let Ok(id) = u32::try_from(shots.len()) else {
        return String::new();
    };
    let line = format!("{id}\t{}\t{}\t{}", next.app, next.key, next.url);
    shots.push(next);
    line
}

#[napi]
fn screenshot_result(id: u32, data: Uint8Array) {
    let br = bridge();
    let shot = {
        let shots = br.shots.lock().unwrap_or_else(|e| e.into_inner());
        shots.get(id as usize).cloned()
    };
    let Some(shot) = shot else {
        return;
    };
    let bytes = data.to_vec();
    let result = if bytes.is_empty() || bytes.len() > MAX_SCREENSHOT_BYTES {
        Err("couldn't download the picture".to_string())
    } else if !looks_like_jpeg(&bytes) {
        Err("that picture isn't a JPEG".to_string())
    } else {
        Ok(bytes)
    };
    br.events
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push(Event::Screenshot {
            app: shot.app,
            key: shot.key,
            result,
        });
    winit::platform::ohos::request_redraw();
}

#[napi]
fn screenshot_failed(id: u32) {
    let br = bridge();
    let shot = {
        let shots = br.shots.lock().unwrap_or_else(|e| e.into_inner());
        shots.get(id as usize).cloned()
    };
    let Some(shot) = shot else {
        return;
    };
    br.events
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push(Event::Screenshot {
            app: shot.app,
            key: shot.key,
            result: Err("couldn't download the picture".to_string()),
        });
    winit::platform::ohos::request_redraw();
}

#[napi]
fn take_host_request() -> String {
    bridge().shared.take_request().unwrap_or_default()
}

#[napi]
fn host_result(id: u32, status: u32, text: String) {
    bridge().shared.answer(id, status, text);
    winit::platform::ohos::request_redraw();
}

#[napi]
fn host_progress(id: u32, done: f64, total: f64) {
    let done_u64 = if done.is_finite() && done >= 0.0 {
        done as u64
    } else {
        0
    };
    let total_u64 = if total.is_finite() && total >= 0.0 {
        total as u64
    } else {
        0
    };
    bridge().shared.report_progress(id, done_u64, total_u64);
    winit::platform::ohos::request_redraw();
}

#[napi]
fn host_control(id: u32) -> u32 {
    bridge().shared.control_for(id)
}

#[napi]
fn bm_start(action: i32, argument: String) -> i32 {
    bridge().bm.start(action, argument)
}

#[napi]
fn bm_poll() -> String {
    bridge().bm.poll()
}

#[napi]
fn sign_hap_start(
    in_path: String,
    out_path: String,
    key_path: String,
    cert_path: String,
    profile_path: String,
) -> i32 {
    bridge()
        .signer
        .start(in_path, out_path, key_path, cert_path, profile_path)
}

#[napi]
fn sign_hap_poll() -> String {
    bridge().signer.poll()
}

#[napi]
fn sign_generate_key_csr(key_path: String, csr_path: String, subject: String) -> String {
    signer_bridge::generate_key_csr_sync(&key_path, &csr_path, &subject)
}

#[napi]
fn sign_inspect_profile(profile_path: String) -> String {
    signer_bridge::inspect_profile_sync(&profile_path)
}

#[napi]
fn hap_extract_meta(hap_path: String) -> String {
    signer_bridge::extract_hap_meta_sync(&hap_path)
}

#[napi]
fn oauth_listen_start(start_port: i32, expected_state: String) -> i32 {
    bridge().oauth.start(start_port, expected_state)
}

#[napi]
fn oauth_listen_poll() -> String {
    bridge().oauth.poll()
}

#[napi]
fn oauth_listen_stop() {
    bridge().oauth.stop();
}
