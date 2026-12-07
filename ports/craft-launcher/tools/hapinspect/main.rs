// Prints the signature block of a HAP: the layout the signer has to produce.
//
//   cargo run -- <file.hap>
//
// A signed HAP is a ZIP with this layout before its central directory:
//
//   [file data][sub-block head 1..n][sub-block data 1..n][sign block head][central directory][EOCD]
//
//   sub-block head: { type: u32, length: u32, offset: u32 } (offset from the block's start)
//   sign block head: { blockCount: i32, size: i64, magicLo: i64, magicHi: i64, version: i32 }
//
// and the EOCD's central-directory offset points past the block.

use std::env;
use std::fs;

const EOCD_SIG: u32 = 0x0605_4b50;
const HEAD_LEN: usize = 32;
const SUB_HEAD_LEN: usize = 12;

const MAGIC_LO_OLD: u64 = 2_334_950_737_560_224_072;
const MAGIC_HI_OLD: u64 = 3_617_552_046_287_187_010;
const MAGIC_LO: u64 = 7_451_613_641_622_775_868;
const MAGIC_HI: u64 = 4_497_797_983_070_462_062;

fn le_u32(bytes: &[u8], at: usize) -> Option<u32> {
    bytes.get(at..at + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

fn le_u64(bytes: &[u8], at: usize) -> Option<u64> {
    bytes.get(at..at + 8).map(|b| u64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]))
}

fn main() {
    let path = env::args().nth(1).expect("usage: hapinspect <file.hap>");
    let bytes = fs::read(&path).expect("read the HAP");
    println!("file: {path} ({} bytes)", bytes.len());

    let tail_start = bytes.len().saturating_sub(22 + 65535);
    let mut eocd = None;
    for at in (tail_start..=bytes.len().saturating_sub(22)).rev() {
        if le_u32(&bytes, at) == Some(EOCD_SIG) {
            eocd = Some(at);
            break;
        }
    }
    let eocd = eocd.expect("an end-of-central-directory record");
    let cd_offset = le_u32(&bytes, eocd + 16).expect("central directory offset") as usize;
    let cd_size = le_u32(&bytes, eocd + 12).expect("central directory size") as usize;
    println!("eocd at {eocd}, central directory at {cd_offset} ({cd_size} bytes)");

    let head_at = cd_offset.checked_sub(HEAD_LEN).expect("a sign block before the central directory");
    let block_count = le_u32(&bytes, head_at).expect("block count");
    let block_size = le_u64(&bytes, head_at + 4).expect("block size");
    let magic_lo = le_u64(&bytes, head_at + 12).expect("magic low");
    let magic_hi = le_u64(&bytes, head_at + 20).expect("magic high");
    let version = le_u32(&bytes, head_at + 28).expect("version");
    println!("sign block head at {head_at}: version {version}, {block_count} blocks, size {block_size}");
    let known = match version {
        0..=2 => magic_lo == MAGIC_LO_OLD && magic_hi == MAGIC_HI_OLD,
        _ => magic_lo == MAGIC_LO && magic_hi == MAGIC_HI,
    };
    println!("  magic {magic_lo:#x} {magic_hi:#x} ({})", if known { "known" } else { "UNKNOWN" });

    let block_start = cd_offset.checked_sub(block_size as usize).expect("block start");
    println!("  block starts at {block_start}, file data is {block_start} bytes");

    for index in 0..block_count as usize {
        let at = block_start + index * SUB_HEAD_LEN;
        let kind = le_u32(&bytes, at).expect("block type");
        let length = le_u32(&bytes, at + 4).expect("block length");
        let offset = le_u32(&bytes, at + 8).expect("block offset");
        let kind = match kind {
            0x2000_0000 => "HAP_SIGN_BLOB",
            0x2000_0001 => "PROOF_ROTATION_BLOB",
            0x2000_0002 => "PROFILE_BLOB",
            0x2000_0003 => "PROPERTY_BLOB",
            _ => {
                println!("  block {index}: unknown type {kind:#x}");
                continue;
            }
        };
        let data_at = block_start + offset as usize;
        let der = bytes.get(data_at..data_at + 1) == Some(&[0x30]);
        println!("  block {index}: {kind}, {length} bytes at +{offset} (DER: {der})");
        if kind == "PROFILE_BLOB" {
            // The profile is a PKCS#7 SignedData; its content is JSON we can read directly.
            let payload = &bytes[data_at..(data_at + length as usize).min(bytes.len())];
            if let Some(start) = payload.windows(1).position(|w| w == b"{") {
                let text = String::from_utf8_lossy(&payload[start..]);
                let end = text.rfind('}').map_or(0, |i| i + 1);
                println!("    profile: {}", &text[..end.min(400)]);
            }
        }
    }
}
