//! The OpenHarmony host for an eframe application: the ability entry, the platform's window, the
//! bridge ArkTS drains, and the input/close/theme plumbing every app on this platform needs.
//!
//! The application only supplies an [`eframe::App`] and a [`HostApp`] implementation; nothing here
//! is app-specific. See `ports/shell/examples/hello-eframe/src/lib.rs` for a minimal template.

use std::collections::{HashMap, VecDeque};
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock, mpsc};
use std::time::Duration;

use ohos_hilog_binding as _;
use winit::platform::ohos::{
    EventLoopBuilderExtOpenHarmony as _, EventLoopExtOpenHarmony as _, WindowCommand,
};

pub mod caption_guard;
pub mod clipboard;
pub mod doc_store;
pub mod harbor_feed;
pub mod image_util;
pub mod local_web;

/// What the host learned about the system, handed to the app each frame.
#[derive(Clone, Default)]
pub struct HostState {
    /// The system language tag (`zh-Hans`, `en-US`), when ArkTS reported one.
    pub language: Option<String>,
    /// Whether the system is in dark mode, when ArkTS reported it.
    pub dark: Option<bool>,
    /// Live display density (`display.densityPixels`) reported by ArkTS, when available.
    pub density: Option<f32>,
    /// System font size scale (`Configuration.fontSizeScale`, default `1.0`).
    pub font_size_scale: f32,
    /// System font weight scale (`Configuration.fontWeightScale`, default `1.0`).
    pub font_weight_scale: f32,
}

/// The application side of the host: what the host needs from the app beyond [`eframe::App`].
pub trait HostApp: eframe::App {
    /// Called once per logic pass, before the app's own `logic`.
    fn host_tick(&mut self, ctx: &eframe::egui::Context, state: &HostState);
    /// The host finished writing a file the app produced (the save dialog returned). `name` is
    /// the suggested filename passed to `queue_save`, so apps can check whether it was a full
    /// save (e.g. `.xlsx`) or a lossy export copy (e.g. `.csv`).
    fn save_finished(&mut self, name: &str);
}

/// Writes to hilog (the only diagnostic channel that works from native code on every target:
/// files under the sandbox are not reliably writable, as the trace attempts showed).
pub fn log_info(message: &str) {
    use std::ffi::CString;
    #[link(name = "hilog_ndk.z")]
    unsafe extern "C" {
        fn OH_LOG_Print(
            log_type: u32,
            level: u32,
            domain: u32,
            tag: *const std::ffi::c_char,
            format: *const std::ffi::c_char,
            ...
        ) -> i32;
    }
    if let (Ok(tag), Ok(text)) = (CString::new("eframe-ohos"), CString::new("%{public}s")) {
        if let Ok(message) = CString::new(message) {
            // Safety: the strings live for the call and OH_LOG_Print only reads them.
            // LOG_APP = 0, LOG_INFO = 4.
            unsafe {
                OH_LOG_Print(
                    0,
                    4,
                    0x0d002,
                    tag.as_ptr() as *const std::ffi::c_char,
                    text.as_ptr() as *const std::ffi::c_char,
                    message.as_ptr() as *const std::ffi::c_char,
                );
            }
        }
    }
}

/// Where the app can write diagnostics (the ability's preference directory).
static TRACE_PATH: Mutex<Option<String>> = Mutex::new(None);

pub fn trace(message: &str) {
    if let Ok(path) = TRACE_PATH.lock() {
        if let Some(dir) = path.as_deref() {
            use std::io::Write;
            if let Ok(mut file) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(format!("{dir}/eframe-trace.log"))
            {
                let _ = writeln!(file, "{message}");
            }
        }
    }
}

pub fn set_trace_path(path: String) {
    if let Ok(mut slot) = TRACE_PATH.lock() {
        *slot = Some(path);
    }
}

/// Returns the ability's private writable data directory (`pref_path` when supplied by
/// `openharmony-ability`, otherwise `context.filesDir` reported synchronously via
/// `set_trace_path` during `ShellAbility.onCreate`).
pub fn app_data_dir(app: &openharmony_ability::OpenHarmonyApp) -> Option<std::path::PathBuf> {
    if let Some(p) = app.pref_path().filter(|p| !p.is_empty()) {
        return Some(std::path::PathBuf::from(p));
    }
    TRACE_PATH
        .lock()
        .ok()
        .and_then(|g| g.clone())
        .filter(|p| !p.is_empty())
        .map(std::path::PathBuf::from)
}

/// The interface language the ability reports (`zh-Hans`, `en-US`); apps pick their UI strings
/// and fonts from it.
static SYSTEM_LANGUAGE: Mutex<Option<String>> = Mutex::new(None);

/// Whether the system is in dark mode, as ArkTS reports it (`Configuration.colorMode`).
static SYSTEM_DARK: Mutex<Option<bool>> = Mutex::new(None);

/// Live HarmonyOS display density, system font size scale, and system font weight scale reported
/// by `ShellAbility.reportConfiguration` and `display.on("change")`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DisplayMetrics {
    pub density: Option<f32>,
    pub font_size_scale: f32,
    pub font_weight_scale: f32,
}

impl Default for DisplayMetrics {
    fn default() -> Self {
        Self {
            density: None,
            font_size_scale: 1.0,
            font_weight_scale: 1.0,
        }
    }
}

static SYSTEM_DISPLAY_METRICS: Mutex<DisplayMetrics> = Mutex::new(DisplayMetrics {
    density: None,
    font_size_scale: 1.0,
    font_weight_scale: 1.0,
});

/// Hardware display density from `OpenHarmonyApp::scale()` at startup, used as a fallback before
/// ArkTS reports `display.densityPixels`.
static BASE_ABILITY_SCALE: Mutex<Option<f32>> = Mutex::new(None);

/// Baseline UI scale on HarmonyOS PC (`125%`), bridging upstream Craft's compact 12–13 pt desktop
/// typography to HarmonyOS PC's native 14 fp visual baseline before applying `fontSizeScale`.
pub const DEFAULT_OHOS_UI_SCALE: f32 = 1.25;

/// Per-process base UI scale reported by `ShellAbility.baseUiScale` (`1.25` for Compact-density
/// apps such as WordCraft/GridCraft/PhotoCraft/MailCraft; `1.0` for Comfortable/larger-type apps
/// such as DeckCraft/PdfCraft).
static BASE_UI_SCALE: Mutex<f32> = Mutex::new(DEFAULT_OHOS_UI_SCALE);

pub fn set_base_ui_scale(scale: f64) {
    if !scale.is_finite() || scale <= 0.25 {
        return;
    }
    let next = (scale as f32).clamp(0.5, 2.5);
    if let Ok(mut slot) = BASE_UI_SCALE.lock()
        && (*slot - next).abs() > f32::EPSILON
    {
        *slot = next;
        drop(slot);
        log_info(&format!("base UI scale updated: {next:.2}"));
        push_effective_scale_to_winit();
        winit::platform::ohos::request_redraw();
    }
}

fn current_base_ui_scale() -> f32 {
    BASE_UI_SCALE
        .lock()
        .map(|g| *g)
        .unwrap_or(DEFAULT_OHOS_UI_SCALE)
}

fn push_effective_scale_to_winit() {
    let metrics = system_display_metrics();
    let base_scale = current_base_ui_scale();
    let base_density = metrics
        .density
        .or_else(|| BASE_ABILITY_SCALE.lock().ok().and_then(|g| *g))
        .filter(|&d| d.is_finite() && d > 0.25);
    if let Some(density) = base_density {
        let effective = (density * base_scale * metrics.font_size_scale).clamp(0.5, 8.0);
        winit::platform::ohos::set_scale_factor(effective);
        log_info(&format!(
            "winit scale_factor set to {effective:.3} (density={density:.3} base={base_scale:.2} font_size_scale={:.3})",
            metrics.font_size_scale
        ));
    }
}

pub fn set_system_display_metrics(density: f64, font_size_scale: f64, font_weight_scale: f64) {
    let next = DisplayMetrics {
        density: (density.is_finite() && density > 0.25 && density < 10.0).then_some(density as f32),
        font_size_scale: if font_size_scale.is_finite() && font_size_scale > 0.0 {
            (font_size_scale as f32).clamp(0.75, 2.0)
        } else {
            1.0
        },
        font_weight_scale: if font_weight_scale.is_finite() && font_weight_scale > 0.0 {
            (font_weight_scale as f32).clamp(0.5, 2.0)
        } else {
            1.0
        },
    };
    if let Ok(mut slot) = SYSTEM_DISPLAY_METRICS.lock()
        && *slot != next
    {
        *slot = next;
        log_info(&format!(
            "system display metrics updated: density={:?} font_size_scale={:.3} font_weight_scale={:.3}",
            next.density, next.font_size_scale, next.font_weight_scale
        ));
        drop(slot);
        push_effective_scale_to_winit();
        winit::platform::ohos::request_redraw();
    }
}

pub fn system_display_metrics() -> DisplayMetrics {
    SYSTEM_DISPLAY_METRICS
        .lock()
        .map(|g| *g)
        .unwrap_or_default()
}

/// Cached immutable HarmonyOS system font blobs (`HarmonyOS_Sans.ttf` for Latin/digits and
/// `HarmonyOS_Sans_SC.ttf` for Simplified Chinese) so switching variable `wght` coordinates is
/// zero-copy and never re-reads `/system/fonts` from disk.
struct SystemFontBlobs {
    latin: Option<eframe::egui::epaint::text::Blob>,
    cjk: Option<eframe::egui::epaint::text::Blob>,
}

fn load_system_font_blobs() -> &'static SystemFontBlobs {
    static BLOBS: OnceLock<SystemFontBlobs> = OnceLock::new();
    BLOBS.get_or_init(|| {
        let load_first = |paths: &[&str]| -> Option<(String, eframe::egui::epaint::text::Blob)> {
            for path in paths {
                if let Ok(bytes) = std::fs::read(path)
                    && !bytes.is_empty()
                {
                    let blob: eframe::egui::epaint::text::Blob = Arc::new(bytes);
                    let probe = eframe::egui::FontData::from_blob(Arc::clone(&blob), 0);
                    let axes: Vec<String> = probe
                        .variation_axes()
                        .into_iter()
                        .map(|a| format!("{}({}..={},def={})", a.tag, a.range.min, a.range.max, a.default))
                        .collect();
                    log_info(&format!("loaded system UI font {path} axes={axes:?}"));
                    return Some(((*path).to_owned(), blob));
                }
            }
            None
        };
        let latin = load_first(&["/system/fonts/HarmonyOS_Sans.ttf"]).map(|(_, b)| b);
        let cjk = load_first(&[
            "/system/fonts/HarmonyOS_Sans_SC.ttf",
            "/system/fonts/HarmonyOS_Sans_SC_Regular.ttf",
            "/system/fonts/NotoSansCJK-Regular.ttc",
        ])
        .map(|(_, b)| b);
        SystemFontBlobs { latin, cjk }
    })
}

/// Ensures HarmonyOS's native `HarmonyOS_Sans` + `HarmonyOS_Sans_SC` variable fonts are prepended
/// to every UI font family with `wght` coordinates scaled by `Configuration.fontWeightScale`.
///
/// Fast O(1) no-op on subsequent frames until `fontWeightScale` changes or the app replaces its
/// `FontDefinitions` (e.g. on a language change). Existing app/icon/emoji/fallback fonts remain
/// immediately behind HarmonyOS Sans in each family chain.
pub fn sync_system_ui_fonts(ctx: &eframe::egui::Context) {
    let blobs = load_system_font_blobs();
    if blobs.latin.is_none() && blobs.cjk.is_none() {
        return;
    }
    let weight_scale = system_display_metrics().font_weight_scale;
    let weight_pct = (weight_scale * 100.0).round() as u32;
    let marker = format!("ohos-sys-marker-w{weight_pct}");
    let already_applied = ctx.fonts(|f| f.definitions().font_data.contains_key(&marker));
    if already_applied {
        return;
    }

    let mut defs = ctx.fonts(|f| f.definitions().clone());
    // Strip any prior weight-stamped HarmonyOS system font entries so live updates stay clean.
    defs.font_data.retain(|k, _| !k.starts_with("ohos-sys-"));
    for chain in defs.families.values_mut() {
        chain.retain(|name| !name.starts_with("ohos-sys-"));
    }

    let make_data = |blob: &eframe::egui::epaint::text::Blob, wght: f32| {
        let mut data = eframe::egui::FontData::from_blob(Arc::clone(blob), 0);
        data.tweak.coords =
            eframe::egui::epaint::text::VariationCoords::new([(b"wght", wght.clamp(100.0, 900.0))]);
        Arc::new(data)
    };

    const TIERS: [(&str, f32, &[Option<&str>]); 4] = [
        ("reg", 400.0, &[None, Some("ui")]),
        ("med", 500.0, &[Some("medium")]),
        ("semi", 600.0, &[Some("semibold")]),
        ("bold", 700.0, &[Some("bold"), Some("ui-bold")]),
    ];

    for (suffix, base_wght, family_specs) in TIERS {
        let active_families: Vec<eframe::egui::FontFamily> = family_specs
            .iter()
            .map(|spec| match spec {
                None => eframe::egui::FontFamily::Proportional,
                Some(name) => eframe::egui::FontFamily::Name((*name).into()),
            })
            .filter(|fam| defs.families.contains_key(fam))
            .collect();
        if active_families.is_empty() {
            continue;
        }
        let wght = (base_wght * weight_scale).clamp(100.0, 900.0);
        let mut prepend: Vec<String> = Vec::with_capacity(2);
        if let Some(latin) = &blobs.latin {
            let key = format!("ohos-sys-latin-{suffix}-w{weight_pct}");
            defs.font_data.insert(key.clone(), make_data(latin, wght));
            prepend.push(key);
        }
        if let Some(cjk) = &blobs.cjk {
            let key = format!("ohos-sys-sc-{suffix}-w{weight_pct}");
            defs.font_data.insert(key.clone(), make_data(cjk, wght));
            prepend.push(key);
        }
        for fam in active_families {
            if let Some(chain) = defs.families.get_mut(&fam) {
                for (idx, name) in prepend.iter().enumerate() {
                    chain.insert(idx, name.clone());
                }
            }
        }
    }

    // Record the marker key inside `font_data` (reusing the smallest blob) so the O(1) check
    // matches immediately even if only one of latin/cjk was present.
    if let Some(anchor) = blobs.latin.as_ref().or(blobs.cjk.as_ref()) {
        defs.font_data.insert(
            marker,
            Arc::new(eframe::egui::FontData::from_blob(Arc::clone(anchor), 0)),
        );
    }
    ctx.set_fonts(defs);
    log_info(&format!(
        "applied HarmonyOS system UI fonts (weight_scale={weight_scale:.2})"
    ));
}

pub fn set_system_dark(dark: bool) {
    if let Ok(mut value) = SYSTEM_DARK.lock()
        && *value != Some(dark)
    {
        *value = Some(dark);
        winit::platform::ohos::request_redraw();
    }
}

pub fn system_dark() -> Option<bool> {
    SYSTEM_DARK.lock().ok().and_then(|value| *value)
}

/// What ArkTS has to do for the app: filled by the app (window commands, printing) and
/// drained by the page's timer. One queue, so the page polls a single thing.
#[derive(Default)]
struct Bridge {
    /// Window operations: 1 minimize, 2 maximize, 3 restore, 11 start drag.
    window_ops: Vec<i32>,
    /// Print-ready PDFs, waiting to be handed to `@ohos.print`.
    prints: Vec<Vec<u8>>,
    /// Pending open-file requests: `(semicolon_separated_filters, allow_multiple)`.
    opens: Vec<(String, bool)>,
    /// Files the app produced that the page has to write through the system save dialog.
    saves: Vec<(String, Vec<u8>)>,
    /// How many times the app asked for a picture (Insert > Picture shows the picker).
    pictures: usize,
    /// Links the page has to open in the browser.
    urls: Vec<String>,
    /// Pending window title update (`mainWindow.setWindowTitle`).
    title: Option<String>,
    /// Pending OS pointer style update (`@ohos.multimodalInput.pointer.PointerStyle`).
    cursor_style: Option<u32>,
    /// Desktop Save / Save As target picker requests: `(suggested_name, comma_separated_exts)`.
    save_picks: Vec<(String, String)>,
    /// Silent in-place overwrites to an already-authorized ArkTS URI handle: `(handle, bytes)`.
    writes: Vec<(u32, Vec<u8>)>,
    /// Actual rendered UI darkness (`true` = dark title bar / chrome, `false` = light), so native
    /// top-right caption icons contrast with the app even when it overrides the system theme.
    ui_dark: Option<bool>,
}

impl Bridge {
    const fn new() -> Self {
        Self {
            window_ops: Vec::new(),
            prints: Vec::new(),
            opens: Vec::new(),
            saves: Vec::new(),
            pictures: 0,
            urls: Vec::new(),
            title: None,
            cursor_style: None,
            save_picks: Vec::new(),
            writes: Vec::new(),
            ui_dark: None,
        }
    }
}

static BRIDGE: Mutex<Bridge> = Mutex::new(Bridge::new());

/// Event-driven wakeup callback registered by ArkTS (`setRequestHandler`) via NAPI
/// `ThreadsafeFunction`, replacing periodic polling when idle.
static REQUEST_NOTIFIER: Mutex<Option<Box<dyn Fn() + Send + Sync>>> = Mutex::new(None);

pub fn set_request_notifier(notifier: Option<Box<dyn Fn() + Send + Sync>>) {
    if let Ok(mut slot) = REQUEST_NOTIFIER.lock() {
        *slot = notifier;
    }
}

fn notify_bridge() {
    if let Ok(slot) = REQUEST_NOTIFIER.lock()
        && let Some(notify) = slot.as_ref()
    {
        notify();
    }
}

fn with_bridge(f: impl FnOnce(&mut Bridge)) {
    if let Ok(mut bridge) = BRIDGE.lock() {
        f(&mut bridge);
    }
}

/// Mutates the ArkTS request queue and wakes ArkTS immediately after releasing the queue lock.
fn push_bridge(f: impl FnOnce(&mut Bridge)) {
    with_bridge(f);
    notify_bridge();
}

/// Diagnostics: has the app been created, and how many frames has the loop run?
static STARTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static FRAMES: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Diagnostics: what `run_native` returned (empty while it is still running).
static LAST_RESULT: Mutex<String> = Mutex::new(String::new());

pub fn last_result() -> String {
    LAST_RESULT.lock().map(|value| value.clone()).unwrap_or_default()
}

/// Whether the ability entry (#[ability]) has run at all.
pub static ENTRY_RAN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn entry_ran() -> bool {
    ENTRY_RAN.load(std::sync::atomic::Ordering::Relaxed)
}

pub fn started() -> bool {
    STARTED.load(std::sync::atomic::Ordering::Relaxed)
}

pub fn frames() -> u32 {
    u32::try_from(FRAMES.load(std::sync::atomic::Ordering::Relaxed)).unwrap_or(u32::MAX)
}

pub fn set_system_language(tag: String) {
    let next = (!tag.is_empty()).then_some(tag);
    if let Ok(mut language) = SYSTEM_LANGUAGE.lock()
        && *language != next
    {
        *language = next;
        winit::platform::ohos::request_redraw();
    }
}

/// Pending ArkTS HTTP text fetch state (`fetch_url_blocking` <-> `take_fetch_request` /
/// `deliver_fetch_result`).
struct FetchState {
    next_id: u32,
    queue: VecDeque<(u32, String)>,
    waiters: HashMap<u32, mpsc::SyncSender<Result<String, String>>>,
}

impl FetchState {
    fn new() -> Self {
        Self {
            next_id: 1,
            queue: VecDeque::new(),
            waiters: HashMap::new(),
        }
    }
}

static FETCH_STATE: OnceLock<Mutex<FetchState>> = OnceLock::new();

fn fetch_state() -> &'static Mutex<FetchState> {
    FETCH_STATE.get_or_init(|| Mutex::new(FetchState::new()))
}

fn has_pending_fetch() -> bool {
    fetch_state()
        .lock()
        .map(|st| !st.queue.is_empty())
        .unwrap_or(false)
}

/// Performs a blocking HTTPS (or loopback HTTP) GET through ArkTS `@kit.NetworkKit` so every
/// sandboxed Craft app inherits HarmonyOS system TLS trust, redirects, and proxy settings.
pub fn fetch_url_blocking(url: &str, timeout: Duration) -> Result<String, String> {
    let (tx, rx) = mpsc::sync_channel::<Result<String, String>>(1);
    let id = {
        let mut st = fetch_state()
            .lock()
            .map_err(|_| "HTTP fetch state lock poisoned".to_owned())?;
        let id = st.next_id;
        st.next_id = st.next_id.wrapping_add(1).max(1);
        st.waiters.insert(id, tx);
        st.queue.push_back((id, url.to_owned()));
        id
    };
    notify_bridge();
    match rx.recv_timeout(timeout) {
        Ok(res) => res,
        Err(mpsc::RecvTimeoutError::Timeout) => {
            if let Ok(mut st) = fetch_state().lock() {
                st.waiters.remove(&id);
                st.queue.retain(|(queued_id, _)| *queued_id != id);
            }
            Err("HTTP request timed out".to_owned())
        }
        Err(mpsc::RecvTimeoutError::Disconnected) => {
            if let Ok(mut st) = fetch_state().lock() {
                st.waiters.remove(&id);
            }
            Err("HTTP request channel disconnected".to_owned())
        }
    }
}

/// Drains the next `<id>\t<url>` fetch request for ArkTS `@kit.NetworkKit`.
pub fn take_host_fetch_request() -> String {
    if let Ok(mut st) = fetch_state().lock()
        && let Some((id, url)) = st.queue.pop_front()
    {
        return format!("{id}\t{url}");
    }
    String::new()
}

/// Completes a pending `fetch_url_blocking` request with the UTF-8 response body or error text.
pub fn deliver_host_fetch_result(id: u32, ok: bool, body_or_error: String) {
    let waiter = fetch_state()
        .lock()
        .ok()
        .and_then(|mut st| st.waiters.remove(&id));
    if let Some(tx) = waiter {
        let payload = if ok {
            Ok(body_or_error)
        } else if body_or_error.is_empty() {
            Err("HTTP request failed".to_owned())
        } else {
            Err(body_or_error)
        };
        let _ = tx.send(payload);
    }
}

/// The next thing the page has to do: 0 nothing, 1 minimize, 2 maximize, 3 restore,
/// 5 print, 7 open, 8 save, 9 picture, 10 open url, 11 start drag, 12 set title,
/// 13 set cursor style, 14 pick save target, 15 write existing URI handle,
/// 16 unminimize, 17 sync native title-bar button color to rendered UI darkness,
/// 18 fetch HTTPS text via `@kit.NetworkKit`.
pub fn take_request() -> i32 {
    let mut request = 0;
    with_bridge(|bridge| {
        if let Some(op) = bridge.window_ops.first().copied() {
            bridge.window_ops.remove(0);
            request = op;
        } else if bridge.ui_dark.is_some() {
            request = 17;
        } else if bridge.cursor_style.is_some() {
            request = 13;
        } else if !bridge.writes.is_empty() {
            request = 15;
        } else if !bridge.save_picks.is_empty() {
            request = 14;
        } else if !bridge.prints.is_empty() {
            request = 5;
        } else if !bridge.opens.is_empty() {
            request = 7;
        } else if !bridge.saves.is_empty() {
            request = 8;
        } else if bridge.pictures > 0 {
            bridge.pictures -= 1;
            request = 9;
        } else if !bridge.urls.is_empty() {
            request = 10;
        } else if bridge.title.is_some() {
            request = 12;
        }
    });
    if request == 0 && has_pending_fetch() {
        return 18;
    }
    request
}

/// Pending rendered UI darkness flag (`true` = dark title bar, `false` = light), drained.
pub fn take_ui_dark() -> bool {
    let mut dark = false;
    with_bridge(|bridge| {
        if let Some(next) = bridge.ui_dark.take() {
            dark = next;
        }
    });
    dark
}

/// The pending pointer cursor style update, drained.
pub fn take_cursor_style() -> u32 {
    let mut style = 0;
    with_bridge(|bridge| {
        if let Some(next) = bridge.cursor_style.take() {
            style = next;
        }
    });
    style
}

/// Semicolon-separated ArkTS `fileSuffixFilters` for the pending open-file picker (paired with
/// `take_open_multiple`, which pops the entry). Empty string falls back to the page default; `"*"`
/// disables suffix filtering.
pub fn take_open_filters() -> String {
    let mut filters = String::new();
    with_bridge(|bridge| {
        if let Some((f, _)) = bridge.opens.first() {
            filters = f.clone();
        }
    });
    filters
}

/// Whether the pending open-file picker allows selecting multiple files; pops the queued entry.
pub fn take_open_multiple() -> bool {
    let mut multiple = false;
    with_bridge(|bridge| {
        if !bridge.opens.is_empty() {
            let (_, multi) = bridge.opens.remove(0);
            multiple = multi;
        }
    });
    multiple
}

/// Suggested filename for the pending desktop save-target picker (paired with
/// `take_save_pick_extensions`, which drops the entry).
pub fn take_save_pick_name() -> String {
    let mut name = String::new();
    with_bridge(|bridge| {
        if let Some((file_name, _)) = bridge.save_picks.first() {
            name = file_name.clone();
        }
    });
    name
}

/// Comma-separated dotted extensions (e.g. `".docx,.pdf"`) for the pending save-target picker;
/// drops the queued entry.
pub fn take_save_pick_extensions() -> String {
    let mut exts = String::new();
    with_bridge(|bridge| {
        if !bridge.save_picks.is_empty() {
            let (_, ext_list) = bridge.save_picks.remove(0);
            exts = ext_list;
        }
    });
    exts
}

/// ArkTS URI handle for the pending in-place overwrite (paired with `take_write_base64`, which
/// drops the entry).
pub fn take_write_handle() -> u32 {
    let mut handle = 0;
    with_bridge(|bridge| {
        if let Some((h, _)) = bridge.writes.first() {
            handle = *h;
        }
    });
    handle
}

/// Base64 payload for the pending in-place overwrite; drops the queued entry.
pub fn take_write_base64() -> String {
    let mut base64 = String::new();
    with_bridge(|bridge| {
        if !bridge.writes.is_empty() {
            let (_, bytes) = bridge.writes.remove(0);
            base64 = base64_encode(&bytes);
        }
    });
    base64
}

/// Reports the HarmonyOS window ID and screen-space origin (physical px) so IME cursor rects are
/// translated into absolute physical screen coordinates.
pub fn set_window_geometry(window_id: i32, left: i32, top: i32) {
    winit::platform::ohos::set_window_geometry(window_id, left, top);
}

static TITLE_BUTTON_RECT: Mutex<(f32, f32, f32, f32)> = Mutex::new((0.0, 0.0, 0.0, 0.0));

/// Records the ArkUI `window.TitleButtonRect` (`right`, `top`, `width`, `height` in vp) so the
/// host can prevent overlaid native caption clicks from passing through to in-canvas buttons.
pub fn set_title_button_rect(right: f64, top: f64, width: f64, height: f64) {
    let clean = |v: f64| if v.is_finite() && v > 0.0 { v as f32 } else { 0.0 };
    if let Ok(mut rect) = TITLE_BUTTON_RECT.lock() {
        *rect = (clean(right), clean(top), clean(width), clean(height));
    }
}

/// Filters pointer events targeting HarmonyOS's overlaid top-right native caption buttons
/// (`min` / `max` / `close`) so an underlying app control cannot also fire on the same click.
pub fn filter_caption_pointer_events(
    events: &mut Vec<eframe::egui::Event>,
    exclusion: caption_guard::CaptionRect,
    guard: &mut caption_guard::CaptionPointerGuard,
) {
    let mut i = 0;
    while i < events.len() {
        let decision = match &events[i] {
            eframe::egui::Event::PointerButton { pos, pressed, .. } => {
                guard.on_button(exclusion, pos.x, pos.y, *pressed)
            }
            eframe::egui::Event::PointerMoved(pos) => guard.on_move(exclusion, pos.x, pos.y),
            eframe::egui::Event::PointerGone => {
                guard.on_pointer_gone();
                caption_guard::PointerDecision::Keep
            }
            _ => caption_guard::PointerDecision::Keep,
        };
        match decision {
            caption_guard::PointerDecision::Keep => i += 1,
            caption_guard::PointerDecision::Drop => {
                events.remove(i);
            }
            caption_guard::PointerDecision::ReplaceWithPointerGone => {
                events[i] = eframe::egui::Event::PointerGone;
                i += 1;
            }
        }
    }
}

/// The pending window title update, drained.
pub fn take_title() -> String {
    let mut title = String::new();
    with_bridge(|bridge| {
        if let Some(next) = bridge.title.take() {
            title = next;
        }
    });
    title
}

/// The waiting print job's length, or 0.
pub fn take_print_length() -> u32 {
    let mut length = 0;
    with_bridge(|bridge| {
        if let Some(pdf) = bridge.prints.first() {
            length = u32::try_from(pdf.len()).unwrap_or(0);
        }
    });
    length
}

/// The waiting print job's base64 (ArkTS decodes it into an ArrayBuffer for `@ohos.print`) and
/// drops the job, or an empty string.
pub fn take_print_base64() -> String {
    let mut base64 = String::new();
    with_bridge(|bridge| {
        if !bridge.prints.is_empty() {
            let pdf = bridge.prints.remove(0);
            base64 = base64_encode(&pdf);
        }
    });
    base64
}

/// The name of the file waiting to be saved (paired with `take_save_base64`, which drops it).
pub fn take_save_name() -> String {
    let mut name = String::new();
    with_bridge(|bridge| {
        if let Some((file_name, _)) = bridge.saves.first() {
            name = file_name.clone();
        }
    });
    if !name.is_empty()
        && let Ok(mut last) = LAST_SAVE_NAME.lock()
    {
        *last = Some(name.clone());
    }
    name
}

/// The file waiting to be saved, as base64; drops the job or returns an empty string.
pub fn take_save_base64() -> String {
    let mut base64 = String::new();
    with_bridge(|bridge| {
        if !bridge.saves.is_empty() {
            let (_, bytes) = bridge.saves.remove(0);
            base64 = base64_encode(&bytes);
        }
    });
    base64
}

/// Result of a `DocumentViewPicker.select` open-file request.
pub enum OpenDelivery {
    File {
        handle: u32,
        name: String,
        bytes: Vec<u8>,
    },
    Cancelled,
}

/// Result of a desktop `DocumentViewPicker.save` destination pick (`request_save_pick`).
pub enum SavePickDelivery {
    Saved { handle: u32, name: String },
    Cancelled,
}

/// Result of a `DocumentViewPicker.select` picture pick (`request_picture`).
pub enum PictureDelivery {
    Image { name: String, bytes: Vec<u8> },
    Cancelled,
}

static OPEN_DELIVERIES: Mutex<Vec<OpenDelivery>> = Mutex::new(Vec::new());
static SAVE_PICK_DELIVERIES: Mutex<Vec<SavePickDelivery>> = Mutex::new(Vec::new());
static PICTURE_DELIVERIES: Mutex<Vec<PictureDelivery>> = Mutex::new(Vec::new());
static DOC_CACHE: std::sync::OnceLock<doc_store::DocCache> = std::sync::OnceLock::new();

pub fn doc_cache() -> &'static doc_store::DocCache {
    DOC_CACHE.get_or_init(doc_store::DocCache::new)
}

/// Drains desktop open-file picker deliveries (both picked files with URI handles and cancels).
pub fn take_open_deliveries() -> Vec<OpenDelivery> {
    OPEN_DELIVERIES
        .lock()
        .map(|mut q| std::mem::take(&mut *q))
        .unwrap_or_default()
}

/// Drains the next desktop save-target picker delivery (handle + filename, or Cancelled).
pub fn take_save_pick() -> Option<SavePickDelivery> {
    SAVE_PICK_DELIVERIES
        .lock()
        .ok()
        .and_then(|mut q| (!q.is_empty()).then(|| q.remove(0)))
}

/// Drains the next picture picker delivery (image bytes or Cancelled).
pub fn take_picture_delivery() -> Option<PictureDelivery> {
    PICTURE_DELIVERIES
        .lock()
        .ok()
        .and_then(|mut q| (!q.is_empty()).then(|| q.remove(0)))
}

/// Delivers a file the page read through the system picker to both the legacy `inbox()` and
/// the handle-aware `OPEN_DELIVERIES` queue (plus `doc_cache()` when `handle > 0`).
pub fn deliver_file(name: String, base64: String, handle: Option<u32>) -> bool {
    let Some(bytes) = base64_decode(&base64) else {
        return false;
    };
    let h = handle.unwrap_or(0);
    if h > 0 {
        doc_cache().insert(doc_store::uri_path(h, &name), bytes.clone());
    }
    if let Ok(mut q) = OPEN_DELIVERIES.lock() {
        q.push(OpenDelivery::File {
            handle: h,
            name: name.clone(),
            bytes: bytes.clone(),
        });
    }
    winit::platform::ohos::clear_modifiers();
    if let Ok(mut pending) = inbox().lock() {
        pending.push((name, bytes));
        winit::platform::ohos::request_redraw();
        return true;
    }
    false
}

/// Notifies Rust that the user cancelled (or failed) the open-file picker so pending pick state
/// is cleared cleanly instead of blocking future dialogs.
pub fn deliver_file_cancelled() {
    if let Ok(mut q) = OPEN_DELIVERIES.lock() {
        q.push(OpenDelivery::Cancelled);
    }
    winit::platform::ohos::clear_modifiers();
}

/// Notifies Rust of the destination chosen in `DocumentViewPicker.save` (`handle == 0` means cancel).
pub fn deliver_save_pick(handle: u32, name: String) {
    if let Ok(mut q) = SAVE_PICK_DELIVERIES.lock() {
        if handle > 0 && !name.is_empty() {
            q.push(SavePickDelivery::Saved { handle, name });
        } else {
            q.push(SavePickDelivery::Cancelled);
        }
    }
    winit::platform::ohos::clear_modifiers();
}

pub fn system_language_tag() -> Option<String> {
    SYSTEM_LANGUAGE.lock().ok().and_then(|tag| tag.clone())
}

/// Name of the save job currently in flight in ArkTS (`take_save_name` -> `save_finished`).
static LAST_SAVE_NAME: Mutex<Option<String>> = Mutex::new(None);
/// Completed save filename waiting to be reported to the app on the next frame.
static SAVE_FINISHED_NAME: Mutex<Option<String>> = Mutex::new(None);
/// Most recent handle+name from `save_finished(true, name, handle)` for apps using `queue_save`.
static LAST_SAVE_HANDLE: Mutex<Option<(u32, String)>> = Mutex::new(None);

pub fn last_save_handle() -> Option<(u32, String)> {
    LAST_SAVE_HANDLE.lock().ok().and_then(|mut s| s.take())
}

pub fn save_finished(ok: bool, saved_name: Option<String>, handle: Option<u32>) {
    let fallback = LAST_SAVE_NAME
        .lock()
        .ok()
        .and_then(|mut slot| slot.take())
        .unwrap_or_default();
    let name = saved_name
        .filter(|s| !s.is_empty())
        .unwrap_or(fallback);
    if ok {
        if let Some(h) = handle.filter(|&h| h > 0)
            && let Ok(mut slot) = LAST_SAVE_HANDLE.lock()
        {
            *slot = Some((h, name.clone()));
        }
        if let Ok(mut slot) = SAVE_FINISHED_NAME.lock() {
            *slot = Some(name);
        }
    }
    winit::platform::ohos::clear_modifiers();
}

/// Files the page delivered through the system picker, waiting for the app to open them.
static INBOX: std::sync::OnceLock<std::sync::Arc<Mutex<Vec<(String, Vec<u8>)>>>> =
    std::sync::OnceLock::new();

pub fn inbox() -> &'static std::sync::Arc<Mutex<Vec<(String, Vec<u8>)>>> {
    INBOX.get_or_init(|| std::sync::Arc::new(Mutex::new(Vec::new())))
}

#[derive(Debug)]
struct HostDroppedFile(std::path::PathBuf);

impl eframe::egui::DroppedFile for HostDroppedFile {
    fn path(&self) -> &std::path::Path {
        &self.0
    }

    fn bytes(&self) -> Result<Vec<u8>, String> {
        std::fs::read(&self.0).map_err(|e| e.to_string())
    }
}

/// Stages delivered bytes under `docs_root/<handle>/<safe_name>` as an `egui::DroppedFileHandle`.
pub fn stage_dropped_file(
    docs_root: &std::path::Path,
    handle: u32,
    name: &str,
    bytes: &[u8],
) -> Option<eframe::egui::DroppedFileHandle> {
    let path = doc_store::stage_file_bytes(docs_root, handle, name, bytes).ok()?;
    Some(std::sync::Arc::new(HostDroppedFile(path)))
}

/// Drains pending `take_open_deliveries()` file opens into `raw_input.dropped_files`.
pub fn feed_dropped_files(
    raw_input: &mut eframe::egui::RawInput,
    docs_root: &std::path::Path,
) {
    let deliveries = take_open_deliveries();
    if deliveries.is_empty() {
        return;
    }
    for delivery in deliveries {
        if let OpenDelivery::File {
            handle,
            name,
            bytes,
        } = delivery
            && let Some(handle) = stage_dropped_file(docs_root, handle, &name, &bytes)
        {
            raw_input.dropped_files.push(handle);
        }
    }
    if let Ok(mut q) = inbox().lock() {
        q.clear();
    }
}

/// Applies winit window operations through the ArkTS bridge (`window.Window` / `@kit.InputKit`).
fn on_window_command(command: WindowCommand) {
    match command {
        WindowCommand::Minimize => push_bridge(|bridge| bridge.window_ops.push(1)),
        WindowCommand::Maximize => push_bridge(|bridge| bridge.window_ops.push(2)),
        WindowCommand::Restore => push_bridge(|bridge| bridge.window_ops.push(3)),
        WindowCommand::Unminimize => push_bridge(|bridge| bridge.window_ops.push(16)),
        WindowCommand::StartDrag => push_bridge(|bridge| bridge.window_ops.push(11)),
        WindowCommand::SetTitle(title) => push_bridge(|bridge| bridge.title = Some(title)),
        WindowCommand::SetCursor(style) => push_bridge(|bridge| bridge.cursor_style = Some(style)),
    }
}

fn base64_decode(text: &str) -> Option<Vec<u8>> {
    fn value(byte: u8) -> Option<u8> {
        match byte {
            b'A'..=b'Z' => Some(byte - b'A'),
            b'a'..=b'z' => Some(byte - b'a' + 26),
            b'0'..=b'9' => Some(byte - b'0' + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    }
    let data: Vec<u8> = text.bytes().filter(|byte| !matches!(byte, b'=' | b'\n' | b'\r' | b' ')).collect();
    let mut out = Vec::with_capacity(data.len() * 3 / 4);
    for chunk in data.chunks(4) {
        if chunk.len() < 2 {
            return None;
        }
        let mut n = 0u32;
        for (index, byte) in chunk.iter().enumerate() {
            n |= u32::from(value(*byte)?) << (18 - 6 * index);
        }
        out.push((n >> 16) as u8);
        if chunk.len() > 2 {
            out.push((n >> 8) as u8);
        }
        if chunk.len() > 3 {
            out.push(n as u8);
        }
    }
    Some(out)
}

pub fn base64_encode(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        out.push(char::from(TABLE[(n >> 18) as usize & 63]));
        out.push(char::from(TABLE[(n >> 12) as usize & 63]));
        out.push(if chunk.len() > 1 { char::from(TABLE[(n >> 6) as usize & 63]) } else { '=' });
        out.push(if chunk.len() > 2 { char::from(TABLE[n as usize & 63]) } else { '=' });
    }
    out
}


/// The eframe application the host drives: the close handshake, the system theme and the IME belong
/// here, so every app on this platform gets them the same way.
struct Host<A: HostApp> {
    app: A,
    last_ui_dark: Option<bool>,
    caption_guard: caption_guard::CaptionPointerGuard,
}

impl eframe::App for Box<dyn HostApp> {
    fn logic(&mut self, ctx: &eframe::egui::Context, frame: &mut eframe::Frame) {
        (**self).logic(ctx, frame);
    }

    fn ui(&mut self, ui: &mut eframe::egui::Ui, frame: &mut eframe::Frame) {
        (**self).ui(ui, frame);
    }

    fn raw_input_hook(&mut self, ctx: &eframe::egui::Context, raw_input: &mut eframe::egui::RawInput) {
        (**self).raw_input_hook(ctx, raw_input);
    }
}

impl HostApp for Box<dyn HostApp> {
    fn host_tick(&mut self, ctx: &eframe::egui::Context, state: &HostState) {
        (**self).host_tick(ctx, state);
    }

    fn save_finished(&mut self, name: &str) {
        (**self).save_finished(name);
    }
}

fn scan_shapes_for_fill(
    shapes: &[eframe::egui::Shape],
    probe: eframe::egui::Pos2,
    out: &mut Option<eframe::egui::Color32>,
) {
    for shape in shapes {
        match shape {
            eframe::egui::Shape::Rect(rect_shape) => {
                if rect_shape.fill.a() >= 200
                    && rect_shape.rect.width() >= 120.0
                    && rect_shape.rect.height() >= 20.0
                    && rect_shape.rect.contains(probe)
                {
                    *out = Some(rect_shape.fill);
                }
            }
            eframe::egui::Shape::Vec(nested) => {
                scan_shapes_for_fill(nested, probe, out);
            }
            _ => {}
        }
    }
}

/// Samples the topmost opaque background/chrome fill painted under the top-right native title
/// buttons so `DecorButtonStyle` and integrated title-bar covers follow the real rendered UI
/// theme even when an app paints via custom design tokens without mutating `global_style()`.
pub fn sample_title_bar_fill(
    ctx: &eframe::egui::Context,
    root_layer: eframe::egui::LayerId,
) -> Option<eframe::egui::Color32> {
    let screen = ctx.content_rect();
    if !screen.is_positive() {
        return None;
    }
    let probe = eframe::egui::pos2(
        (screen.right() - 24.0).max(screen.left() + 4.0),
        (screen.top() + 8.0).min(screen.bottom()),
    );
    let mut layer_ids: Vec<eframe::egui::LayerId> =
        ctx.memory(|m| m.layer_ids().filter(|id| id.order == eframe::egui::Order::Background).collect());
    for extra in [eframe::egui::LayerId::background(), root_layer] {
        if !layer_ids.contains(&extra) {
            layer_ids.push(extra);
        }
    }
    let mut found = None;
    ctx.graphics(|layers| {
        for id in &layer_ids {
            if let Some(list) = layers.get(*id) {
                for clipped in list.all_entries() {
                    if clipped.clip_rect.contains(probe) {
                        scan_shapes_for_fill(std::slice::from_ref(&clipped.shape), probe, &mut found);
                    }
                }
            }
        }
    });
    found
}

impl<A: HostApp> eframe::App for Host<A> {
    fn logic(&mut self, ctx: &eframe::egui::Context, frame: &mut eframe::Frame) {
        FRAMES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let finished_save = SAVE_FINISHED_NAME
            .lock()
            .ok()
            .and_then(|mut slot| slot.take());
        if let Some(name) = finished_save {
            self.app.save_finished(&name);
        }
        let metrics = system_display_metrics();
        let state = HostState {
            language: system_language_tag(),
            dark: system_dark(),
            density: metrics.density,
            font_size_scale: metrics.font_size_scale,
            font_weight_scale: metrics.font_weight_scale,
        };
        self.app.host_tick(ctx, &state);
        self.app.logic(ctx, frame);
        // Apply after app logic so any app-driven `set_fonts` (e.g. startup or language switch)
        // immediately receives HarmonyOS Sans with the active system weight scale.
        sync_system_ui_fonts(ctx);
    }

    fn ui(&mut self, ui: &mut eframe::egui::Ui, frame: &mut eframe::Frame) {
        self.app.ui(ui, frame);
        let visuals = ui.ctx().global_style().visuals.clone();
        let bg = sample_title_bar_fill(ui.ctx(), ui.layer_id()).unwrap_or(visuals.panel_fill);
        let ui_dark = if bg.a() == 0 {
            visuals.dark_mode
        } else {
            let luma = 0.299 * f32::from(bg.r())
                + 0.587 * f32::from(bg.g())
                + 0.114 * f32::from(bg.b());
            luma < 128.0
        };
        if self.last_ui_dark != Some(ui_dark) {
            self.last_ui_dark = Some(ui_dark);
            log_info(&format!(
                "UI title fill=#{:02X}{:02X}{:02X} dark={ui_dark}",
                bg.r(),
                bg.g(),
                bg.b()
            ));
            push_bridge(|bridge| bridge.ui_dark = Some(ui_dark));
        }
        let mut copied_text: Vec<String> = Vec::new();
        let mut copied_images: Vec<eframe::egui::ColorImage> = Vec::new();
        let mut open_urls: Vec<String> = Vec::new();
        ui.ctx().output(|o| {
            for cmd in &o.commands {
                match cmd {
                    eframe::egui::OutputCommand::CopyText(text) => {
                        copied_text.push(text.clone());
                    }
                    eframe::egui::OutputCommand::CopyImage(img) => {
                        copied_images.push(img.clone());
                    }
                    eframe::egui::OutputCommand::OpenUrl(open) => {
                        if !open.url.is_empty() {
                            open_urls.push(open.url.clone());
                        }
                    }
                    _ => {}
                }
            }
        });
        for text in copied_text {
            clipboard::set_text(&text);
        }
        for img in copied_images {
            let [w, h] = img.size;
            if w > 0 && h > 0 {
                let mut rgba = Vec::with_capacity(img.pixels.len() * 4);
                for c in &img.pixels {
                    rgba.extend_from_slice(&c.to_srgba_unmultiplied());
                }
                let _ = clipboard::set_image(w as u32, h as u32, &rgba);
            }
        }
        for url in open_urls {
            request_url(&url);
        }
    }

    fn raw_input_hook(&mut self, ctx: &eframe::egui::Context, raw_input: &mut eframe::egui::RawInput) {
        let paste_requested = winit::platform::ohos::take_paste_requested();
        let had_egui_paste = raw_input
            .events
            .iter()
            .any(|e| matches!(e, eframe::egui::Event::Paste(_)));
        if paste_requested || had_egui_paste {
            raw_input
                .events
                .retain(|e| !matches!(e, eframe::egui::Event::Paste(_)));
            let snapshot = clipboard::read_snapshot();
            if let Some(text) = snapshot.text {
                let text = text.replace("\r\n", "\n");
                if !text.is_empty() {
                    raw_input.events.push(eframe::egui::Event::Paste(text));
                }
            } else if let Some(img) = snapshot.image {
                let color_image = eframe::egui::ColorImage::from_rgba_unmultiplied(
                    [img.width as usize, img.height as usize],
                    &img.rgba,
                );
                raw_input
                    .events
                    .push(eframe::egui::Event::PasteImage(Arc::new(color_image)));
            }
        }
        // The app follows the system colour scheme; egui reads it from the raw input.
        raw_input.system_theme = system_dark().map(|dark| {
            if dark { eframe::egui::Theme::Dark } else { eframe::egui::Theme::Light }
        });
        let (right_vp, top_vp, width_vp, height_vp) = TITLE_BUTTON_RECT
            .lock()
            .map(|r| *r)
            .unwrap_or((0.0, 0.0, 0.0, 0.0));
        if width_vp > 0.0 && height_vp > 0.0 {
            let density = system_display_metrics().density.unwrap_or(1.0);
            let ppp = ctx.pixels_per_point().max(0.1);
            let screen = raw_input.screen_rect.unwrap_or_else(|| ctx.content_rect());
            if let Some(exclusion) = caption_guard::CaptionRect::from_title_button_vp(
                screen.left(),
                screen.top(),
                screen.right(),
                screen.bottom(),
                right_vp,
                top_vp,
                width_vp,
                height_vp,
                density / ppp,
            ) {
                filter_caption_pointer_events(&mut raw_input.events, exclusion, &mut self.caption_guard);
            }
        }
        self.app.raw_input_hook(ctx, raw_input);
    }
}

/// Starts the app on the ability's window using unmodified `eframe::create_native` and winit's
/// OpenHarmony `spawn_app` (Glow/GLES renderer by default).
pub fn run<F>(app_name: &str, ability: openharmony_ability::OpenHarmonyApp, creator: F) -> eframe::Result
where
    F: FnOnce(&eframe::CreationContext<'_>) -> Box<dyn HostApp> + 'static,
{
    let mut options = eframe::NativeOptions::default();
    #[cfg(feature = "glow")]
    {
        options.renderer = eframe::Renderer::Glow;
    }
    #[cfg(all(not(feature = "glow"), feature = "wgpu"))]
    {
        options.renderer = eframe::Renderer::Wgpu;
        if let eframe::egui_wgpu::WgpuSetup::CreateNew(ref mut create) =
            options.wgpu_options.wgpu_setup
        {
            create.instance_descriptor.backends = eframe::wgpu::Backends::GL;
        }
    }
    run_with_options(app_name, ability, options, creator)
}

/// Starts the app on the ability's window with caller-provided `eframe::NativeOptions` (e.g. to
/// select `eframe::Renderer::Wgpu` for PhotoCraft's GPU image compositor).
pub fn run_with_options<F>(
    app_name: &str,
    ability: openharmony_ability::OpenHarmonyApp,
    mut options: eframe::NativeOptions,
    creator: F,
) -> eframe::Result
where
    F: FnOnce(&eframe::CreationContext<'_>) -> Box<dyn HostApp> + 'static,
{
    let initial_scale = ability.scale();
    if initial_scale.is_finite() && initial_scale > 0.25
        && let Ok(mut slot) = BASE_ABILITY_SCALE.lock()
    {
        *slot = Some(initial_scale);
    }
    push_effective_scale_to_winit();
    if let Some(path) = ability.pref_path() {
        if let Ok(mut slot) = TRACE_PATH.lock() {
            *slot = Some(path.clone());
        }
        trace(&format!("ability entry, pref_path={path}"));
    }
    // Propagate HarmonyOS's reported language tag into standard POSIX/app locale env vars before
    // spawning the event loop or worker threads so upstream locale detection (`LANG`, `LC_*`,
    // `PHOTOCRAFT_LOCALE`, `craft::i18n`, `wordcraft_ui_egui::i18n::system_region`) sees the
    // real system locale instead of falling back to `"C"` / `"en-US"` inherited from zygote.
    if let Some(tag) = system_language_tag() {
        unsafe {
            std::env::set_var("PHOTOCRAFT_LOCALE", &tag);
            std::env::remove_var("LC_ALL");
            if let Some(posix) = image_util::locale_to_posix_lang(&tag) {
                std::env::set_var("LANG", &posix);
                std::env::set_var("LC_MESSAGES", &posix);
            }
        }
    }
    winit::platform::ohos::set_window_command_handler(on_window_command);
    // The app draws its own title bar, as on the desktop; the ability's page also hides the system
    // decoration (see EntryAbility.ets).
    options.viewport = options.viewport.with_decorations(false);
    let event_loop = winit::event_loop::EventLoop::<eframe::UserEvent>::with_user_event()
        .with_openharmony_app(ability)
        .build()?;
    let winit_app = eframe::create_native(
        app_name,
        options,
        Box::new(move |cc| {
            // HarmonyOS currently hosts a single XComponent / OHNativeWindow surface per ability,
            // whereas `eframe` treats `aarch64-unknown-linux-ohos` as desktop Linux (`IS_DESKTOP =
            // true`) and leaves `embed_viewports = false`. Embed secondary viewports inside the
            // root window so `craft-libs` `Mount::Viewport` dialogs (e.g. PhotoCraft Preferences,
            // RAW Develop, Vanishing Point) cleanly use their in-window `LayerHost` /
            // `FullWindowHost` fallback and direct egui secondary viewports render inline instead
            // of calling `winit::create_window` and deadlocking on a duplicate `OHNativeWindow`.
            cc.egui_ctx.set_embed_viewports(true);
            let app = creator(cc);
            STARTED.store(true, std::sync::atomic::Ordering::Relaxed);
            Ok(Box::new(Host {
                app,
                last_ui_dark: None,
                caption_guard: caption_guard::CaptionPointerGuard::default(),
            }))
        }),
        &event_loop,
    );
    event_loop.spawn_app(winit_app);
    let result: eframe::Result = Ok(());
    if let Ok(mut slot) = LAST_RESULT.lock() {
        *slot = format!("{result:?}");
    }
    log::info!("eframe entry returned: {result:?}");
    result
}

/// The app asked to open a file using the page's default filters.
pub fn request_open() {
    request_open_with("", false);
}

/// The app asked to open one or more files with explicit HarmonyOS `fileSuffixFilters` entries
/// joined by `';'` (e.g. `"Fonts|.ttf,.otf,.ttc,.zip"`), or `"*"` to allow any file type.
pub fn request_open_with(filters: &str, multiple: bool) {
    push_bridge(|bridge| bridge.opens.push((filters.to_owned(), multiple)));
}

/// The app produced a file: the page shows the save dialog and writes it (one-shot download/export).
pub fn queue_save(name: &str, bytes: &[u8]) {
    push_bridge(|bridge| bridge.saves.push((name.to_owned(), bytes.to_vec())));
}

/// Asks ArkTS to show `DocumentViewPicker.save` and return an authorized URI handle before the
/// app encodes bytes (standard desktop Save / Save As flow).
pub fn request_save_pick(suggested_name: &str, comma_extensions: &str) {
    push_bridge(|bridge| {
        bridge
            .save_picks
            .push((suggested_name.to_owned(), comma_extensions.to_owned()))
    });
}

/// Silently overwrites an already-authorized ArkTS URI handle in place (no picker popup).
pub fn write_handle(handle: u32, bytes: &[u8]) {
    push_bridge(|bridge| bridge.writes.push((handle, bytes.to_vec())));
}

/// Writes to a virtual `/ohos-doc/<handle>/<name>` path (updating `doc_cache()` + scheduling an
/// in-place ArkTS URI overwrite) or falls back to direct filesystem write for sandbox paths.
pub fn write_path(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(handle) = doc_store::parse_uri_handle(path) {
        doc_cache().insert(path.to_path_buf(), bytes.to_vec());
        write_handle(handle, bytes);
        Ok(())
    } else {
        std::fs::write(path, bytes)
    }
}

/// Reads a virtual `/ohos-doc/<handle>/<name>` path from `doc_cache()` or falls back to `std::fs::read`.
pub fn read_path(path: &Path) -> std::io::Result<Vec<u8>> {
    if let Some(bytes) = doc_cache().read(path) {
        return Ok(bytes);
    }
    std::fs::read(path)
}

/// The app produced a print job: the page hands the PDF to @ohos.print.
pub fn queue_print(pdf: &[u8]) {
    push_bridge(|bridge| bridge.prints.push(pdf.to_vec()));
}

/// The picture dialog's inbox, waiting for the page's picker to deliver an image.
static PICTURE: Mutex<Option<Arc<Mutex<Vec<(String, Vec<u8>)>>>>> = Mutex::new(None);

/// The app asked for a picture: the page shows the file picker and delivers the bytes.
pub fn request_picture(inbox: Arc<Mutex<Vec<(String, Vec<u8>)>>>) {
    if let Ok(mut slot) = PICTURE.lock() {
        *slot = Some(inbox);
    }
    push_bridge(|bridge| bridge.pictures += 1);
}

/// Requests a picture via `PICTURE_DELIVERIES` (with explicit cancel support).
pub fn request_picture_dialog() {
    push_bridge(|bridge| bridge.pictures += 1);
}

/// The picture the page read through the picker, into the dialog that asked for it.
pub fn deliver_picture(name: String, base64: String) -> bool {
    let Some(bytes) = base64_decode(&base64) else {
        return false;
    };
    if let Ok(mut q) = PICTURE_DELIVERIES.lock() {
        q.push(PictureDelivery::Image {
            name: name.clone(),
            bytes: bytes.clone(),
        });
    }
    winit::platform::ohos::clear_modifiers();
    let inbox = PICTURE.lock().ok().and_then(|mut slot| slot.take());
    if let Some(inbox) = inbox
        && let Ok(mut pending) = inbox.lock()
    {
        pending.push((name, bytes));
    }
    winit::platform::ohos::request_redraw();
    true
}

/// Notifies Rust that the user cancelled (or failed) the picture picker.
pub fn deliver_picture_cancelled() {
    let _ = PICTURE.lock().map(|mut slot| slot.take());
    if let Ok(mut q) = PICTURE_DELIVERIES.lock() {
        q.push(PictureDelivery::Cancelled);
    }
    winit::platform::ohos::clear_modifiers();
}

/// The link the page has to open, drained.
pub fn take_url() -> String {
    let mut url = String::new();
    with_bridge(|bridge| {
        if !bridge.urls.is_empty() {
            url = bridge.urls.remove(0);
        }
    });
    url
}

/// The app asked to open a link: the page starts the browser on it.
pub fn request_url(url: &str) {
    push_bridge(|bridge| bridge.urls.push(url.to_owned()));
}

/// What `run_native` returned, for the page's diagnostics.
pub fn set_last_result(result: String) {
    if let Ok(mut slot) = LAST_RESULT.lock() {
        *slot = result;
    }
}

/// Forwards a system-initiated close request (`EntryAbility.onPrepareToTerminate`) synchronously
/// into winit's `WindowEvent::CloseRequested`, returning `true` if the app immediately approved
/// closing (so HarmonyOS terminates it right away even while minimized).
pub fn request_close() -> bool {
    winit::platform::ohos::request_close()
}

/// Exports the full NAPI bridge surface expected by `ports/shell/arkts/ShellHost.ets` from an
/// application's cdylib crate (which already depends on `napi-ohos` and `napi-derive-ohos` for
/// `#[ability]`).
#[macro_export]
macro_rules! export_napi_bridge {
    () => {
        #[napi_derive_ohos::napi]
        fn set_trace_path(path: String) {
            $crate::set_trace_path(path);
        }

        #[napi_derive_ohos::napi]
        fn set_system_language(tag: String) {
            $crate::set_system_language(tag);
        }

        #[napi_derive_ohos::napi]
        fn set_system_dark(dark: bool) {
            $crate::set_system_dark(dark);
        }

        #[napi_derive_ohos::napi]
        fn set_system_display_metrics(density: f64, font_size_scale: f64, font_weight_scale: f64) {
            $crate::set_system_display_metrics(density, font_size_scale, font_weight_scale);
        }

        #[napi_derive_ohos::napi]
        fn set_base_ui_scale(scale: f64) {
            $crate::set_base_ui_scale(scale);
        }

        #[napi_derive_ohos::napi]
        fn take_ui_dark() -> bool {
            $crate::take_ui_dark()
        }

        #[napi_derive_ohos::napi]
        fn take_request() -> i32 {
            $crate::take_request()
        }

        #[napi_derive_ohos::napi]
        fn take_print_length() -> u32 {
            $crate::take_print_length()
        }

        #[napi_derive_ohos::napi]
        fn take_print_base64() -> String {
            $crate::take_print_base64()
        }

        #[napi_derive_ohos::napi]
        fn take_save_name() -> String {
            $crate::take_save_name()
        }

        #[napi_derive_ohos::napi]
        fn take_save_base64() -> String {
            $crate::take_save_base64()
        }

        #[napi_derive_ohos::napi]
        fn deliver_file(name: String, base64: String, handle: Option<u32>) -> bool {
            $crate::deliver_file(name, base64, handle)
        }

        #[napi_derive_ohos::napi]
        fn deliver_file_cancelled() {
            $crate::deliver_file_cancelled();
        }

        #[napi_derive_ohos::napi]
        fn deliver_picture(name: String, base64: String) -> bool {
            $crate::deliver_picture(name, base64)
        }

        #[napi_derive_ohos::napi]
        fn deliver_picture_cancelled() {
            $crate::deliver_picture_cancelled();
        }

        #[napi_derive_ohos::napi]
        fn deliver_save_pick(handle: u32, name: String) {
            $crate::deliver_save_pick(handle, name);
        }

        #[napi_derive_ohos::napi]
        fn take_cursor_style() -> u32 {
            $crate::take_cursor_style()
        }

        #[napi_derive_ohos::napi]
        fn take_open_filters() -> String {
            $crate::take_open_filters()
        }

        #[napi_derive_ohos::napi]
        fn take_open_multiple() -> bool {
            $crate::take_open_multiple()
        }

        #[napi_derive_ohos::napi]
        fn take_save_pick_name() -> String {
            $crate::take_save_pick_name()
        }

        #[napi_derive_ohos::napi]
        fn take_save_pick_extensions() -> String {
            $crate::take_save_pick_extensions()
        }

        #[napi_derive_ohos::napi]
        fn take_write_handle() -> u32 {
            $crate::take_write_handle()
        }

        #[napi_derive_ohos::napi]
        fn take_write_base64() -> String {
            $crate::take_write_base64()
        }

        #[napi_derive_ohos::napi]
        fn set_window_geometry(window_id: i32, left: i32, top: i32) {
            $crate::set_window_geometry(window_id, left, top);
        }

        #[napi_derive_ohos::napi]
        fn set_title_button_rect(right: f64, top: f64, width: f64, height: f64) {
            $crate::set_title_button_rect(right, top, width, height);
        }

        #[napi_derive_ohos::napi]
        fn take_url() -> String {
            $crate::take_url()
        }

        #[napi_derive_ohos::napi]
        fn take_title() -> String {
            $crate::take_title()
        }

        #[napi_derive_ohos::napi]
        fn take_host_fetch_request() -> String {
            $crate::take_host_fetch_request()
        }

        #[napi_derive_ohos::napi]
        fn deliver_host_fetch_result(id: u32, ok: bool, body_or_error: String) {
            $crate::deliver_host_fetch_result(id, ok, body_or_error);
        }

        #[napi_derive_ohos::napi]
        fn request_close() -> bool {
            $crate::request_close()
        }

        #[napi_derive_ohos::napi]
        fn set_request_handler(
            callback: napi_ohos::bindgen_prelude::Function<(), ()>,
        ) -> napi_ohos::Result<()> {
            let tsfn = callback
                .build_threadsafe_function()
                .callee_handled::<false>()
                .build()?;
            $crate::set_request_notifier(Some(Box::new(move || {
                let _ = tsfn.call(
                    (),
                    napi_ohos::threadsafe_function::ThreadsafeFunctionCallMode::NonBlocking,
                );
            })));
            Ok(())
        }

        #[napi_derive_ohos::napi]
        fn clear_request_handler() {
            $crate::set_request_notifier(None);
        }

        #[napi_derive_ohos::napi]
        fn save_finished(ok: bool, name: Option<String>, handle: Option<u32>) {
            $crate::save_finished(ok, name, handle);
        }

        #[napi_derive_ohos::napi]
        fn entry_ran() -> bool {
            $crate::entry_ran()
        }

        #[napi_derive_ohos::napi]
        fn started() -> bool {
            $crate::started()
        }

        #[napi_derive_ohos::napi]
        fn frames() -> u32 {
            $crate::frames()
        }

        #[napi_derive_ohos::napi]
        fn last_result() -> String {
            $crate::last_result()
        }
    };
}