//! Pure-Rust image normalization, zero-dependency PNG encoding, and BCP-47 locale conversion
//! helpers for `eframe-ohos-host`. Kept free of NDK symbols so `ohos-shell-tests` can exercise
//! every edge case directly on the host via `cargo test`.

/// Straight (non-premultiplied) RGBA8 image read from or written to the HarmonyOS pasteboard.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClipboardImage {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// `PIXEL_FORMAT_*` constants from OpenHarmony NDK `multimedia/image_framework/image/pixelmap_native.h`.
pub const PIXEL_FORMAT_RGBA_8888: i32 = 3;
pub const PIXEL_FORMAT_BGRA_8888: i32 = 4;
pub const PIXEL_FORMAT_RGB_888: i32 = 5;

/// `PIXELMAP_ALPHA_TYPE_*` constants from OpenHarmony NDK `pixelmap_native.h`.
pub const ALPHA_TYPE_OPAQUE: i32 = 1;
pub const ALPHA_TYPE_PREMULTIPLIED: i32 = 2;
pub const ALPHA_TYPE_UNPREMULTIPLIED: i32 = 3;

const MAX_CLIPBOARD_DIM: u32 = 16_384;

/// Normalizes raw pixels read from `OH_PixelmapNative_ReadPixels` (which may be RGBA8, BGRA8, or
/// RGB8, padded by `row_stride`, and premultiplied or opaque) into tightly-packed straight RGBA8.
pub fn normalize_to_straight_rgba8(
    src: &[u8],
    width: u32,
    height: u32,
    row_stride: u32,
    pixel_format: i32,
    alpha_type: i32,
) -> Option<ClipboardImage> {
    if width == 0 || height == 0 || width > MAX_CLIPBOARD_DIM || height > MAX_CLIPBOARD_DIM {
        return None;
    }
    let bpp: usize = match pixel_format {
        PIXEL_FORMAT_RGBA_8888 | PIXEL_FORMAT_BGRA_8888 => 4,
        PIXEL_FORMAT_RGB_888 => 3,
        _ => return None,
    };
    let w = width as usize;
    let h = height as usize;
    let tight_row = w.checked_mul(bpp)?;
    let declared_stride = (row_stride as usize).max(tight_row);
    // `OH_PixelmapNative_ReadPixels` packs rows tightly in some OS builds and uses `row_stride` in
    // others; accept whichever fits the returned buffer length.
    let stride = if src.len() >= declared_stride.checked_mul(h)? {
        declared_stride
    } else if src.len() >= tight_row.checked_mul(h)? {
        tight_row
    } else {
        return None;
    };

    let out_len = w.checked_mul(h)?.checked_mul(4)?;
    let mut rgba = Vec::with_capacity(out_len);
    for y in 0..h {
        let row = &src[y * stride..y * stride + tight_row];
        for px in row.chunks_exact(bpp) {
            let (mut r, mut g, mut b, mut a) = match pixel_format {
                PIXEL_FORMAT_RGBA_8888 => (px[0], px[1], px[2], px[3]),
                PIXEL_FORMAT_BGRA_8888 => (px[2], px[1], px[0], px[3]),
                PIXEL_FORMAT_RGB_888 => (px[0], px[1], px[2], 255),
                _ => unreachable!(),
            };
            if alpha_type == ALPHA_TYPE_OPAQUE {
                a = 255;
            } else if alpha_type == ALPHA_TYPE_PREMULTIPLIED {
                if a == 0 {
                    r = 0;
                    g = 0;
                    b = 0;
                } else if a < 255 {
                    let alpha = u32::from(a);
                    let half = alpha / 2;
                    r = ((u32::from(r) * 255 + half) / alpha).min(255) as u8;
                    g = ((u32::from(g) * 255 + half) / alpha).min(255) as u8;
                    b = ((u32::from(b) * 255 + half) / alpha).min(255) as u8;
                }
            }
            rgba.extend_from_slice(&[r, g, b, a]);
        }
    }
    Some(ClipboardImage {
        width,
        height,
        rgba,
    })
}

/// Converts straight RGBA8 bytes into BGRA8 for `OH_PixelmapNative_CreatePixelmap`.
pub fn rgba8_to_bgra8(rgba: &[u8]) -> Vec<u8> {
    let mut bgra = Vec::with_capacity(rgba.len());
    for px in rgba.chunks_exact(4) {
        bgra.extend_from_slice(&[px[2], px[1], px[0], px[3]]);
    }
    bgra
}

/// Encodes straight RGBA8 pixels into a valid PNG byte stream (stored-block DEFLATE, zero external
/// crate dependencies) so apps like MailCraft can attach or embed clipboard pictures directly.
pub fn encode_rgba_png(width: u32, height: u32, rgba: &[u8]) -> Option<Vec<u8>> {
    if width == 0 || height == 0 || width > MAX_CLIPBOARD_DIM || height > MAX_CLIPBOARD_DIM {
        return None;
    }
    let w = width as usize;
    let h = height as usize;
    let expected = w.checked_mul(h)?.checked_mul(4)?;
    if rgba.len() != expected {
        return None;
    }
    let row_bytes = w * 4;
    let raw_len = h.checked_mul(row_bytes + 1)?;
    let mut raw = Vec::with_capacity(raw_len);
    for row in rgba.chunks_exact(row_bytes) {
        raw.push(0); // PNG filter type 0 (None)
        raw.extend_from_slice(row);
    }

    // Wrap `raw` in a valid zlib stream using uncompressed DEFLATE stored blocks (<= 65535 B each).
    let num_blocks = raw.len().div_ceil(65_535).max(1);
    let mut zlib = Vec::with_capacity(2 + raw.len() + num_blocks * 5 + 4);
    zlib.push(0x78); // CMF: DEFLATE, 32K window
    zlib.push(0x01); // FLG: no dict, check bits valid (0x7801 % 31 == 0)
    let mut offset = 0usize;
    while offset < raw.len() {
        let end = (offset + 65_535).min(raw.len());
        let is_final = end == raw.len();
        let len = (end - offset) as u16;
        let nlen = !len;
        zlib.push(u8::from(is_final));
        zlib.extend_from_slice(&len.to_le_bytes());
        zlib.extend_from_slice(&nlen.to_le_bytes());
        zlib.extend_from_slice(&raw[offset..end]);
        offset = end;
    }
    let adler = adler32(&raw);
    zlib.extend_from_slice(&adler.to_be_bytes());

    let mut out = Vec::with_capacity(8 + 25 + 12 + zlib.len() + 12);
    out.extend_from_slice(b"\x89PNG\r\n\x1a\n");

    let mut ihdr = [0u8; 13];
    ihdr[0..4].copy_from_slice(&width.to_be_bytes());
    ihdr[4..8].copy_from_slice(&height.to_be_bytes());
    ihdr[8] = 8; // bit depth
    ihdr[9] = 6; // color type: Truecolor with alpha (RGBA)
    ihdr[10] = 0; // compression: DEFLATE
    ihdr[11] = 0; // filter method 0
    ihdr[12] = 0; // interlace: none
    write_png_chunk(&mut out, *b"IHDR", &ihdr);
    write_png_chunk(&mut out, *b"IDAT", &zlib);
    write_png_chunk(&mut out, *b"IEND", &[]);
    Some(out)
}

fn write_png_chunk(out: &mut Vec<u8>, kind: [u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(&kind);
    out.extend_from_slice(data);
    let mut crc = crc32_update(0xffff_ffff, &kind);
    crc = crc32_update(crc, data);
    out.extend_from_slice(&(!crc).to_be_bytes());
}

fn crc32_update(mut crc: u32, bytes: &[u8]) -> u32 {
    for &b in bytes {
        crc ^= u32::from(b);
        for _ in 0..8 {
            if (crc & 1) != 0 {
                crc = (crc >> 1) ^ 0xedb8_8320;
            } else {
                crc >>= 1;
            }
        }
    }
    crc
}

fn adler32(bytes: &[u8]) -> u32 {
    const MOD: u32 = 65_521;
    let mut s1: u32 = 1;
    let mut s2: u32 = 0;
    for &b in bytes {
        s1 = (s1 + u32::from(b)) % MOD;
        s2 = (s2 + s1) % MOD;
    }
    (s2 << 16) | s1
}

/// Converts a HarmonyOS BCP-47 language tag (e.g. `"zh-Hans-CN"`, `"zh-Hant-TW"`, `"en-US"`,
/// `"ja-JP"`) into a POSIX `LANG` locale string (e.g. `"zh_CN.UTF-8"`, `"zh_TW.UTF-8"`).
pub fn locale_to_posix_lang(tag: &str) -> Option<String> {
    let trimmed = tag.trim();
    if trimmed.is_empty() {
        return None;
    }
    let normalized = trimmed.replace('_', "-");
    let parts: Vec<&str> = normalized.split('-').filter(|p| !p.is_empty()).collect();
    let lang = parts.first()?.to_ascii_lowercase();
    let mut region: Option<String> = None;
    let mut script: Option<String> = None;
    for &part in &parts[1..] {
        if part.len() == 2 && part.chars().all(|c| c.is_ascii_alphabetic()) {
            region = Some(part.to_ascii_uppercase());
        } else if part.len() == 4 && part.chars().all(|c| c.is_ascii_alphabetic()) {
            script = Some(part.to_ascii_lowercase());
        }
    }
    let resolved_region = region.or_else(|| match (lang.as_str(), script.as_deref()) {
        ("zh", Some("hant")) => Some("TW".to_owned()),
        ("zh", _) => Some("CN".to_owned()),
        ("en", _) => Some("US".to_owned()),
        ("ja", _) => Some("JP".to_owned()),
        ("ko", _) => Some("KR".to_owned()),
        _ => None,
    });
    Some(match resolved_region {
        Some(r) => format!("{lang}_{r}.UTF-8"),
        None => format!("{lang}.UTF-8"),
    })
}
