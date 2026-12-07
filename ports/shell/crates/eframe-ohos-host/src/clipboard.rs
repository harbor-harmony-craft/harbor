//! HarmonyOS system clipboard via the native C NDK (`libpasteboard.so` + `ohos-udmf-binding` +
//! `libpixelmap.so`).
//!
//! HarmonyOS PC grants a single-use clipboard read token on `Ctrl+V`, so [`read_snapshot`] reads
//! plain text, HTML, and bitmap images together from one `OH_Pasteboard_GetData` call and caches
//! them for the rest of the frame (e.g. `Event::Paste` followed by `Services::paste_html` or
//! `Services::paste_image`) and as a fallback when the system rejects unprompted reads (status 201).

use std::ffi::{c_int, c_uint};
use std::ptr;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use ohos_udmf_binding::{UdmfData, UdmfRecord, UdsHtml, UdsPlainText};
use ohos_udmf_sys::{
    OH_UdmfData, OH_UdmfData_AddRecord, OH_UdmfData_Destroy, OH_UdmfData_GetRecords,
    OH_UdmfRecord_AddPixelMap, OH_UdmfRecord_Create, OH_UdmfRecord_Destroy,
    OH_UdmfRecord_GetPixelMap, OH_UdsPixelMap_Create, OH_UdsPixelMap_Destroy,
    OH_UdsPixelMap_GetPixelMap, OH_UdsPixelMap_SetPixelMap,
};

pub use crate::image_util::{ClipboardImage, encode_rgba_png};
use crate::image_util::{
    ALPHA_TYPE_UNPREMULTIPLIED, PIXEL_FORMAT_BGRA_8888, PIXEL_FORMAT_RGBA_8888,
    normalize_to_straight_rgba8, rgba8_to_bgra8,
};

const MAX_PIXEL_BUFFER_BYTES: usize = 128 * 1024 * 1024;

#[repr(C)]
struct OH_Pasteboard {
    _private: [u8; 0],
}

#[repr(C)]
struct OH_PixelmapNative {
    _private: [u8; 0],
}

#[repr(C)]
struct OH_Pixelmap_InitializationOptions {
    _private: [u8; 0],
}

#[repr(C)]
struct OH_Pixelmap_ImageInfo {
    _private: [u8; 0],
}

#[link(name = "pasteboard")]
unsafe extern "C" {
    fn OH_Pasteboard_Create() -> *mut OH_Pasteboard;
    fn OH_Pasteboard_Destroy(pasteboard: *mut OH_Pasteboard);
    fn OH_Pasteboard_GetData(pasteboard: *mut OH_Pasteboard, status: *mut c_int) -> *mut OH_UdmfData;
    fn OH_Pasteboard_SetData(pasteboard: *mut OH_Pasteboard, data: *mut OH_UdmfData) -> c_int;
}

#[link(name = "pixelmap")]
unsafe extern "C" {
    fn OH_PixelmapInitializationOptions_Create(
        options: *mut *mut OH_Pixelmap_InitializationOptions,
    ) -> c_int;
    fn OH_PixelmapInitializationOptions_SetWidth(
        options: *mut OH_Pixelmap_InitializationOptions,
        width: u32,
    ) -> c_int;
    fn OH_PixelmapInitializationOptions_SetHeight(
        options: *mut OH_Pixelmap_InitializationOptions,
        height: u32,
    ) -> c_int;
    fn OH_PixelmapInitializationOptions_SetPixelFormat(
        options: *mut OH_Pixelmap_InitializationOptions,
        pixel_format: i32,
    ) -> c_int;
    fn OH_PixelmapInitializationOptions_SetSrcPixelFormat(
        options: *mut OH_Pixelmap_InitializationOptions,
        src_pixel_format: i32,
    ) -> c_int;
    fn OH_PixelmapInitializationOptions_SetAlphaType(
        options: *mut OH_Pixelmap_InitializationOptions,
        alpha_type: i32,
    ) -> c_int;
    fn OH_PixelmapInitializationOptions_Release(
        options: *mut OH_Pixelmap_InitializationOptions,
    ) -> c_int;

    fn OH_PixelmapImageInfo_Create(info: *mut *mut OH_Pixelmap_ImageInfo) -> c_int;
    fn OH_PixelmapImageInfo_GetWidth(info: *mut OH_Pixelmap_ImageInfo, width: *mut u32) -> c_int;
    fn OH_PixelmapImageInfo_GetHeight(info: *mut OH_Pixelmap_ImageInfo, height: *mut u32) -> c_int;
    fn OH_PixelmapImageInfo_GetRowStride(
        info: *mut OH_Pixelmap_ImageInfo,
        row_stride: *mut u32,
    ) -> c_int;
    fn OH_PixelmapImageInfo_GetPixelFormat(
        info: *mut OH_Pixelmap_ImageInfo,
        pixel_format: *mut i32,
    ) -> c_int;
    fn OH_PixelmapImageInfo_GetAlphaType(
        info: *mut OH_Pixelmap_ImageInfo,
        alpha_type: *mut i32,
    ) -> c_int;
    fn OH_PixelmapImageInfo_Release(info: *mut OH_Pixelmap_ImageInfo) -> c_int;

    fn OH_PixelmapNative_CreatePixelmap(
        data: *mut u8,
        data_length: usize,
        options: *mut OH_Pixelmap_InitializationOptions,
        pixelmap: *mut *mut OH_PixelmapNative,
    ) -> c_int;
    fn OH_PixelmapNative_CreateEmptyPixelmap(
        options: *mut OH_Pixelmap_InitializationOptions,
        pixelmap: *mut *mut OH_PixelmapNative,
    ) -> c_int;
    fn OH_PixelmapNative_GetImageInfo(
        pixelmap: *mut OH_PixelmapNative,
        image_info: *mut OH_Pixelmap_ImageInfo,
    ) -> c_int;
    fn OH_PixelmapNative_ReadPixels(
        pixelmap: *mut OH_PixelmapNative,
        destination: *mut u8,
        buffer_size: *mut usize,
    ) -> c_int;
    fn OH_PixelmapNative_Release(pixelmap: *mut OH_PixelmapNative) -> c_int;
}

struct PasteboardGuard(*mut OH_Pasteboard);

impl PasteboardGuard {
    fn new() -> Option<Self> {
        let raw = unsafe { OH_Pasteboard_Create() };
        if raw.is_null() { None } else { Some(Self(raw)) }
    }
}

impl Drop for PasteboardGuard {
    fn drop(&mut self) {
        unsafe { OH_Pasteboard_Destroy(self.0) };
    }
}

#[derive(Clone, Default)]
pub struct ClipboardSnapshot {
    pub text: Option<String>,
    pub html: Option<String>,
    pub image: Option<ClipboardImage>,
}

struct ClipboardCache {
    snapshot: ClipboardSnapshot,
    /// When `OH_Pasteboard_GetData` last succeeded, so a same-frame `get_html()` or `get_image()`
    /// right after `raw_input_hook`'s `read_snapshot()` reuses the exact snapshot without consuming
    /// a second HarmonyOS pasteboard token or returning stale contents from an earlier copy.
    last_read: Option<Instant>,
}

static CACHE: Mutex<ClipboardCache> = Mutex::new(ClipboardCache {
    snapshot: ClipboardSnapshot {
        text: None,
        html: None,
        image: None,
    },
    last_read: None,
});

const SNAPSHOT_REUSE_WINDOW: Duration = Duration::from_millis(250);

fn store_cache(
    text: Option<String>,
    html: Option<String>,
    image: Option<ClipboardImage>,
    from_system_read: bool,
) {
    if let Ok(mut slot) = CACHE.lock() {
        slot.snapshot.text = text;
        slot.snapshot.html = html;
        slot.snapshot.image = image;
        slot.last_read = from_system_read.then(Instant::now);
    }
}

/// Extracts the first `OH_UdsPixelMap` attached to any record in `data` as straight RGBA8.
unsafe fn extract_pixelmap_from_udmf(data: *mut OH_UdmfData) -> Option<ClipboardImage> {
    let mut count: c_uint = 0;
    let records = unsafe { OH_UdmfData_GetRecords(data, &mut count) };
    if records.is_null() || count == 0 {
        return None;
    }
    let slice = unsafe { std::slice::from_raw_parts(records, count as usize) };
    for &record in slice {
        if record.is_null() {
            continue;
        }
        let uds_pm = unsafe { OH_UdsPixelMap_Create() };
        if uds_pm.is_null() {
            continue;
        }
        let rc = unsafe { OH_UdmfRecord_GetPixelMap(record, uds_pm) };
        if rc != 0 {
            unsafe { OH_UdsPixelMap_Destroy(uds_pm) };
            continue;
        }
        let img = unsafe { read_uds_pixelmap(uds_pm) };
        unsafe { OH_UdsPixelMap_Destroy(uds_pm) };
        if img.is_some() {
            return img;
        }
    }
    None
}

unsafe fn read_uds_pixelmap(uds_pm: *mut ohos_udmf_sys::OH_UdsPixelMap) -> Option<ClipboardImage> {
    let mut opts: *mut OH_Pixelmap_InitializationOptions = ptr::null_mut();
    if unsafe { OH_PixelmapInitializationOptions_Create(&mut opts) } != 0 || opts.is_null() {
        return None;
    }
    let _ = unsafe { OH_PixelmapInitializationOptions_SetWidth(opts, 1) };
    let _ = unsafe { OH_PixelmapInitializationOptions_SetHeight(opts, 1) };
    let _ = unsafe { OH_PixelmapInitializationOptions_SetPixelFormat(opts, PIXEL_FORMAT_RGBA_8888) };

    let mut pm: *mut OH_PixelmapNative = ptr::null_mut();
    let create_rc = unsafe { OH_PixelmapNative_CreateEmptyPixelmap(opts, &mut pm) };
    let _ = unsafe { OH_PixelmapInitializationOptions_Release(opts) };
    if create_rc != 0 || pm.is_null() {
        return None;
    }

    unsafe { OH_UdsPixelMap_GetPixelMap(uds_pm, pm.cast()) };

    let mut info: *mut OH_Pixelmap_ImageInfo = ptr::null_mut();
    let result = if unsafe { OH_PixelmapImageInfo_Create(&mut info) } == 0 && !info.is_null() {
        let mut width: u32 = 0;
        let mut height: u32 = 0;
        let mut row_stride: u32 = 0;
        let mut pixel_format: i32 = 0;
        let mut alpha_type: i32 = 0;
        let ok = unsafe { OH_PixelmapNative_GetImageInfo(pm, info) } == 0
            && unsafe { OH_PixelmapImageInfo_GetWidth(info, &mut width) } == 0
            && unsafe { OH_PixelmapImageInfo_GetHeight(info, &mut height) } == 0
            && unsafe { OH_PixelmapImageInfo_GetRowStride(info, &mut row_stride) } == 0
            && unsafe { OH_PixelmapImageInfo_GetPixelFormat(info, &mut pixel_format) } == 0
            && unsafe { OH_PixelmapImageInfo_GetAlphaType(info, &mut alpha_type) } == 0;
        let _ = unsafe { OH_PixelmapImageInfo_Release(info) };
        if ok && width > 0 && height > 0 {
            let row = (row_stride as usize).max((width as usize).saturating_mul(4));
            let needed = row.saturating_mul(height as usize);
            if needed > 0 && needed <= MAX_PIXEL_BUFFER_BYTES {
                let mut buf = vec![0u8; needed];
                let mut buf_size = buf.len();
                if unsafe { OH_PixelmapNative_ReadPixels(pm, buf.as_mut_ptr(), &mut buf_size) } == 0
                {
                    let valid = buf_size.min(buf.len());
                    normalize_to_straight_rgba8(
                        &buf[..valid],
                        width,
                        height,
                        row_stride,
                        pixel_format,
                        alpha_type,
                    )
                } else {
                    None
                }
            } else {
                None
            }
        } else {
            None
        }
    } else {
        None
    };

    let _ = unsafe { OH_PixelmapNative_Release(pm) };
    result
}

/// Writes plain text to the HarmonyOS system pasteboard.
pub fn set_text(text: &str) {
    store_cache(Some(text.to_owned()), None, None, false);
    let Some(pb) = PasteboardGuard::new() else {
        return;
    };
    let data = UdmfData::new();
    let record = UdmfRecord::new();
    let plain = UdsPlainText::new();
    if plain.set_content(text).is_ok()
        && record.add(plain.into()).is_ok()
        && data.add_record(&record).is_ok()
    {
        let _ = unsafe { OH_Pasteboard_SetData(pb.0, data.raw().as_ptr()) };
    }
    unsafe { OH_UdmfData_Destroy(data.raw().as_ptr()) };
}

/// Writes both HTML and its plain-text representation to the HarmonyOS system pasteboard.
pub fn set_html(html: &str, plain: &str) -> Result<(), String> {
    store_cache(Some(plain.to_owned()), Some(html.to_owned()), None, false);
    let Some(pb) = PasteboardGuard::new() else {
        return Err("OH_Pasteboard_Create returned null".to_owned());
    };
    let data = UdmfData::new();
    let record = UdmfRecord::new();
    let html_uds = UdsHtml::new();
    let _ = html_uds.set_html(html);
    let _ = html_uds.set_primary_content(plain);
    let _ = record.add(html_uds.into());
    let plain_uds = UdsPlainText::new();
    let _ = plain_uds.set_content(plain);
    let _ = record.add(plain_uds.into());
    let _ = data.add_record(&record);
    let status = unsafe { OH_Pasteboard_SetData(pb.0, data.raw().as_ptr()) };
    unsafe { OH_UdmfData_Destroy(data.raw().as_ptr()) };
    if status != 0 {
        return Err(format!("OH_Pasteboard_SetData failed with status {status}"));
    }
    Ok(())
}

/// Writes a straight RGBA8 bitmap image to the HarmonyOS system pasteboard as an `OH_UdsPixelMap`.
pub fn set_image(width: u32, height: u32, rgba: &[u8]) -> Result<(), String> {
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|n| n.checked_mul(4))
        .ok_or_else(|| "clipboard image dimensions overflow".to_owned())?;
    if width == 0 || height == 0 || rgba.len() != expected {
        return Err("invalid RGBA8 clipboard image dimensions".to_owned());
    }
    store_cache(
        None,
        None,
        Some(ClipboardImage {
            width,
            height,
            rgba: rgba.to_vec(),
        }),
        false,
    );
    let Some(pb) = PasteboardGuard::new() else {
        return Err("OH_Pasteboard_Create returned null".to_owned());
    };

    let mut bgra = rgba8_to_bgra8(rgba);
    let mut opts: *mut OH_Pixelmap_InitializationOptions = ptr::null_mut();
    if unsafe { OH_PixelmapInitializationOptions_Create(&mut opts) } != 0 || opts.is_null() {
        return Err("OH_PixelmapInitializationOptions_Create failed".to_owned());
    }
    let _ = unsafe { OH_PixelmapInitializationOptions_SetWidth(opts, width) };
    let _ = unsafe { OH_PixelmapInitializationOptions_SetHeight(opts, height) };
    let _ =
        unsafe { OH_PixelmapInitializationOptions_SetSrcPixelFormat(opts, PIXEL_FORMAT_BGRA_8888) };
    let _ = unsafe { OH_PixelmapInitializationOptions_SetPixelFormat(opts, PIXEL_FORMAT_RGBA_8888) };
    let _ =
        unsafe { OH_PixelmapInitializationOptions_SetAlphaType(opts, ALPHA_TYPE_UNPREMULTIPLIED) };

    let mut pm: *mut OH_PixelmapNative = ptr::null_mut();
    let create_rc = unsafe {
        OH_PixelmapNative_CreatePixelmap(bgra.as_mut_ptr(), bgra.len(), opts, &mut pm)
    };
    let _ = unsafe { OH_PixelmapInitializationOptions_Release(opts) };
    if create_rc != 0 || pm.is_null() {
        return Err(format!(
            "OH_PixelmapNative_CreatePixelmap failed with code {create_rc}"
        ));
    }

    let uds_pm = unsafe { OH_UdsPixelMap_Create() };
    if uds_pm.is_null() {
        let _ = unsafe { OH_PixelmapNative_Release(pm) };
        return Err("OH_UdsPixelMap_Create returned null".to_owned());
    }

    let data = UdmfData::new();
    let record = unsafe { OH_UdmfRecord_Create() };
    if record.is_null() {
        unsafe {
            OH_UdsPixelMap_Destroy(uds_pm);
            OH_PixelmapNative_Release(pm);
            OH_UdmfData_Destroy(data.raw().as_ptr());
        }
        return Err("OH_UdmfRecord_Create returned null".to_owned());
    }
    let set_rc = unsafe { OH_UdsPixelMap_SetPixelMap(uds_pm, pm.cast()) };
    let add_rc = if set_rc == 0 {
        unsafe { OH_UdmfRecord_AddPixelMap(record, uds_pm) }
    } else {
        set_rc
    };
    let status = if add_rc == 0 && unsafe { OH_UdmfData_AddRecord(data.raw().as_ptr(), record) } == 0 {
        unsafe { OH_Pasteboard_SetData(pb.0, data.raw().as_ptr()) }
    } else {
        add_rc
    };

    unsafe {
        OH_UdmfRecord_Destroy(record);
        OH_UdsPixelMap_Destroy(uds_pm);
        OH_PixelmapNative_Release(pm);
        OH_UdmfData_Destroy(data.raw().as_ptr());
    }
    if status != 0 {
        return Err(format!("OH_Pasteboard_SetData(image) failed with status {status}"));
    }
    Ok(())
}

/// Reads plain text, HTML, and bitmap image together from a single `OH_Pasteboard_GetData` call,
/// updating the cache on success and falling back to the cached snapshot if the system denies reading.
pub fn read_snapshot() -> ClipboardSnapshot {
    if let Some(pb) = PasteboardGuard::new() {
        let mut status: c_int = 0;
        let raw = unsafe { OH_Pasteboard_GetData(pb.0, &mut status) };
        if !raw.is_null() && status == 0 {
            let data = UdmfData::from_raw(raw);
            let html = data
                .primary_html()
                .and_then(|h| h.get_html())
                .ok()
                .filter(|s| !s.is_empty());
            let text = data
                .primary_plain_text()
                .and_then(|t| t.get_content())
                .ok()
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    data.primary_html()
                        .and_then(|h| h.get_primary_content())
                        .ok()
                        .filter(|s| !s.is_empty())
                });
            let image = unsafe { extract_pixelmap_from_udmf(data.raw().as_ptr()) };
            unsafe { OH_UdmfData_Destroy(data.raw().as_ptr()) };
            store_cache(text.clone(), html.clone(), image.clone(), true);
            return ClipboardSnapshot { text, html, image };
        }
    }
    CACHE
        .lock()
        .map(|slot| slot.snapshot.clone())
        .unwrap_or_default()
}

/// Reads plain text from the HarmonyOS system pasteboard (or cached fallback).
pub fn get_text() -> Option<String> {
    read_snapshot().text
}

/// Returns the HTML flavour from the current pasteboard snapshot. When a system pasteboard read
/// just completed (e.g. `raw_input_hook` on `Ctrl+V`), reuses that exact snapshot (including
/// `None`) to avoid consuming a second HarmonyOS token or returning stale HTML from an earlier copy.
pub fn get_html() -> Option<String> {
    if let Ok(slot) = CACHE.lock()
        && slot
            .last_read
            .is_some_and(|t| t.elapsed() <= SNAPSHOT_REUSE_WINDOW)
    {
        return slot.snapshot.html.clone();
    }
    read_snapshot().html
}

/// Returns the bitmap image from the current pasteboard snapshot (reusing the same-frame read on
/// `Ctrl+V` to preserve HarmonyOS's single-use clipboard token).
pub fn get_image() -> Option<ClipboardImage> {
    if let Ok(slot) = CACHE.lock()
        && slot
            .last_read
            .is_some_and(|t| t.elapsed() <= SNAPSHOT_REUSE_WINDOW)
    {
        return slot.snapshot.image.clone();
    }
    read_snapshot().image
}
