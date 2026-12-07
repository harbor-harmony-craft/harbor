//! ZIP parser, entry sorter, and 4KB alignment matching OpenHarmony `ZipSigner`.

use std::io::Read;

use flate2::read::DeflateDecoder;

use crate::{Result, SignError};

const EOCD_SIG: u32 = 0x0605_4b50;
const CD_SIG: u32 = 0x0201_4b50;
const LFH_SIG: u32 = 0x0403_4b50;
const DD_SIG: u32 = 0x0807_4b50;

const EOCD_LEN: usize = 22;
const CD_FIXED_LEN: usize = 46;
const LFH_FIXED_LEN: usize = 30;
const DD_LEN: usize = 16;

const METHOD_STORED: u16 = 0;
const METHOD_DEFLATED: u16 = 8;
const FLAG_DATA_DESCRIPTOR: u16 = 0x0008;

/// Metadata for an aligned entry inside `AlignedZip::before_cd`.
#[derive(Clone, Debug)]
pub struct ZipEntryMeta {
    pub name: String,
    pub method: u16,
    pub local_header_offset: u32,
    pub data_offset: u32,
    pub compressed_size: u32,
    pub uncompressed_size: u32,
}

/// Aligned ZIP layout ready for CodeSign + HAP v3 signing.
/// `eocd` still carries the pre-signing `cd_offset == before_cd.len()`.
#[derive(Clone, Debug)]
pub struct AlignedZip {
    pub before_cd: Vec<u8>,
    pub central_dir: Vec<u8>,
    pub eocd: Vec<u8>,
    pub entries: Vec<ZipEntryMeta>,
}

impl AlignedZip {
    /// Extracts the uncompressed bytes of an entry from `before_cd`.
    pub fn read_entry_uncompressed(&self, entry: &ZipEntryMeta) -> Result<Vec<u8>> {
        let start = entry.data_offset as usize;
        let len = if entry.method == METHOD_STORED {
            entry.uncompressed_size as usize
        } else {
            entry.compressed_size as usize
        };
        let end = start
            .checked_add(len)
            .filter(|&e| e <= self.before_cd.len())
            .ok_or_else(|| SignError::Zip(format!("entry '{}' out of range", entry.name)))?;
        let raw = &self.before_cd[start..end];
        match entry.method {
            METHOD_STORED => Ok(raw.to_vec()),
            METHOD_DEFLATED => {
                let mut decoder = DeflateDecoder::new(raw);
                let mut out = Vec::with_capacity(entry.uncompressed_size as usize);
                decoder.read_to_end(&mut out)?;
                Ok(out)
            }
            other => Err(SignError::Zip(format!(
                "unsupported compression method {other} for entry '{}'",
                entry.name
            ))),
        }
    }
}

/// Matches OpenHarmony `FileUtils::IsRunnableFile`.
pub fn is_runnable_file(name: &str) -> bool {
    if name.is_empty() {
        return false;
    }
    let Some(dot_pos) = name.rfind('.') else {
        return false;
    };
    let suffix = &name[dot_pos + 1..];
    suffix == "an" || suffix == "abc" || name.starts_with("libs/")
}

struct ParsedEntry {
    // Central Directory fixed fields
    version_made_by: u16,
    version_needed_cd: u16,
    flag_cd: u16,
    method_cd: u16,
    last_time_cd: u16,
    last_date_cd: u16,
    crc32_cd: u32,
    comp_size_cd: u32,
    uncomp_size_cd: u32,
    disk_num_start: u16,
    internal_attrs: u16,
    external_attrs: u32,
    cd_offset: u32,
    cd_extra: Vec<u8>,
    cd_comment: Vec<u8>,

    // Local File Header fields
    version_needed_lfh: u16,
    flag_lfh: u16,
    method_lfh: u16,
    last_time_lfh: u16,
    last_date_lfh: u16,
    crc32_lfh: u32,
    comp_size_lfh: u32,
    uncomp_size_lfh: u32,
    name_bytes: Vec<u8>,
    name: String,
    lfh_extra: Vec<u8>,
    payload: Vec<u8>,
    data_descriptor: Option<[u8; DD_LEN]>,
}

fn le_u16(bytes: &[u8], at: usize) -> Option<u16> {
    bytes.get(at..at + 2).map(|b| u16::from_le_bytes([b[0], b[1]]))
}

fn le_u32(bytes: &[u8], at: usize) -> Option<u32> {
    bytes
        .get(at..at + 4)
        .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

fn find_eocd(input: &[u8]) -> Result<(usize, u16, u32, u32, Vec<u8>)> {
    if input.len() < EOCD_LEN {
        return Err(SignError::Zip("file shorter than ZIP EOCD".into()));
    }
    let min_offset = input.len().saturating_sub(EOCD_LEN + 65_535);
    for at in (min_offset..=input.len() - EOCD_LEN).rev() {
        if le_u32(input, at) == Some(EOCD_SIG) {
            let comment_len = le_u16(input, at + 20).unwrap_or(0) as usize;
            if at + EOCD_LEN + comment_len == input.len() {
                let total_entries = le_u16(input, at + 10).unwrap_or(0);
                let cd_size = le_u32(input, at + 12).unwrap_or(0);
                let cd_offset = le_u32(input, at + 16).unwrap_or(0);
                return Ok((
                    at,
                    total_entries,
                    cd_size,
                    cd_offset,
                    input[at + EOCD_LEN..].to_vec(),
                ));
            }
        }
    }
    Err(SignError::Zip("ZIP EOCD record not found".into()))
}

/// Parses, sorts, strips any old signing block, and 4KB-aligns a HAP/ZIP archive.
pub fn align_zip(input: &[u8]) -> Result<AlignedZip> {
    let (eocd_at, total_entries, cd_size, cd_offset, eocd_comment) = find_eocd(input)?;
    let disk_num = le_u16(input, eocd_at + 4).unwrap_or(0);
    let cd_disk = le_u16(input, eocd_at + 6).unwrap_or(0);
    let entries_disk = le_u16(input, eocd_at + 8).unwrap_or(total_entries);

    let cd_start = cd_offset as usize;
    let cd_end = cd_start
        .checked_add(cd_size as usize)
        .filter(|&end| end <= eocd_at)
        .ok_or_else(|| SignError::Zip("central directory out of bounds (ZIP64 unsupported)".into()))?;

    let cd_slice = &input[cd_start..cd_end];
    let mut pos = 0usize;
    let mut entries = Vec::with_capacity(total_entries as usize);

    while pos < cd_slice.len() {
        if cd_slice.len() - pos < CD_FIXED_LEN || le_u32(cd_slice, pos) != Some(CD_SIG) {
            return Err(SignError::Zip("invalid central directory signature".into()));
        }
        let version_made_by = le_u16(cd_slice, pos + 4).unwrap();
        let version_needed_cd = le_u16(cd_slice, pos + 6).unwrap();
        let flag_cd = le_u16(cd_slice, pos + 8).unwrap();
        let method_cd = le_u16(cd_slice, pos + 10).unwrap();
        let last_time_cd = le_u16(cd_slice, pos + 12).unwrap();
        let last_date_cd = le_u16(cd_slice, pos + 14).unwrap();
        let crc32_cd = le_u32(cd_slice, pos + 16).unwrap();
        let comp_size_cd = le_u32(cd_slice, pos + 20).unwrap();
        let uncomp_size_cd = le_u32(cd_slice, pos + 24).unwrap();
        let name_len = le_u16(cd_slice, pos + 28).unwrap() as usize;
        let extra_len = le_u16(cd_slice, pos + 30).unwrap() as usize;
        let comment_len = le_u16(cd_slice, pos + 32).unwrap() as usize;
        let disk_num_start = le_u16(cd_slice, pos + 34).unwrap();
        let internal_attrs = le_u16(cd_slice, pos + 36).unwrap();
        let external_attrs = le_u32(cd_slice, pos + 38).unwrap();
        let lfh_offset = le_u32(cd_slice, pos + 42).unwrap() as usize;

        let var_start = pos + CD_FIXED_LEN;
        let var_end = var_start + name_len + extra_len + comment_len;
        if var_end > cd_slice.len() {
            return Err(SignError::Zip("truncated central directory entry".into()));
        }
        let cd_name = &cd_slice[var_start..var_start + name_len];
        let cd_extra = cd_slice[var_start + name_len..var_start + name_len + extra_len].to_vec();
        let cd_comment = cd_slice[var_start + name_len + extra_len..var_end].to_vec();
        pos = var_end;

        // Parse Local File Header at lfh_offset
        if lfh_offset + LFH_FIXED_LEN > cd_start || le_u32(input, lfh_offset) != Some(LFH_SIG) {
            return Err(SignError::Zip("invalid local file header".into()));
        }
        let version_needed_lfh = le_u16(input, lfh_offset + 4).unwrap();
        let flag_lfh = le_u16(input, lfh_offset + 6).unwrap();
        let method_lfh = le_u16(input, lfh_offset + 8).unwrap();
        let last_time_lfh = le_u16(input, lfh_offset + 10).unwrap();
        let last_date_lfh = le_u16(input, lfh_offset + 12).unwrap();
        let crc32_lfh = le_u32(input, lfh_offset + 14).unwrap();
        let comp_size_lfh = le_u32(input, lfh_offset + 18).unwrap();
        let uncomp_size_lfh = le_u32(input, lfh_offset + 22).unwrap();
        let lfh_name_len = le_u16(input, lfh_offset + 26).unwrap() as usize;
        let lfh_extra_len = le_u16(input, lfh_offset + 28).unwrap() as usize;

        let lfh_var_start = lfh_offset + LFH_FIXED_LEN;
        let data_start = lfh_var_start + lfh_name_len + lfh_extra_len;
        if data_start > cd_start {
            return Err(SignError::Zip("truncated local file header fields".into()));
        }
        let name_bytes = if lfh_name_len > 0 {
            input[lfh_var_start..lfh_var_start + lfh_name_len].to_vec()
        } else {
            cd_name.to_vec()
        };
        let name = String::from_utf8_lossy(&name_bytes).into_owned();
        let lfh_extra = input[lfh_var_start + lfh_name_len..data_start].to_vec();

        let payload_len = if method_cd == METHOD_STORED {
            uncomp_size_cd as usize
        } else {
            comp_size_cd as usize
        };
        let data_end = data_start + payload_len;
        if data_end > cd_start {
            return Err(SignError::Zip(format!("entry '{name}' payload past CD")));
        }
        let payload = input[data_start..data_end].to_vec();

        let data_descriptor = if (flag_lfh & FLAG_DATA_DESCRIPTOR) != 0 {
            let dd_end = data_end + DD_LEN;
            if dd_end > cd_start || le_u32(input, data_end) != Some(DD_SIG) {
                return Err(SignError::Zip(format!("missing data descriptor for '{name}'")));
            }
            let mut dd = [0u8; DD_LEN];
            dd.copy_from_slice(&input[data_end..dd_end]);
            Some(dd)
        } else {
            None
        };

        entries.push(ParsedEntry {
            version_made_by,
            version_needed_cd,
            flag_cd,
            method_cd,
            last_time_cd,
            last_date_cd,
            crc32_cd,
            comp_size_cd,
            uncomp_size_cd,
            disk_num_start,
            internal_attrs,
            external_attrs,
            cd_offset: 0,
            cd_extra,
            cd_comment,
            version_needed_lfh,
            flag_lfh,
            method_lfh,
            last_time_lfh,
            last_date_lfh,
            crc32_lfh,
            comp_size_lfh,
            uncomp_size_lfh,
            name_bytes,
            name,
            lfh_extra,
            payload,
            data_descriptor,
        });
    }

    // Sort matching ZipSigner::Sort():
    // 1. uncompressed runnable (.so/.abc/.an) sorted by name
    // 2. other uncompressed sorted by name
    // 3. compressed sorted by name
    entries.sort_by(|a, b| {
        let bucket = |e: &ParsedEntry| -> u8 {
            if e.method_lfh == METHOD_STORED {
                if is_runnable_file(&e.name) { 0 } else { 1 }
            } else {
                2
            }
        };
        bucket(a).cmp(&bucket(b)).then_with(|| a.name.cmp(&b.name))
    });

    // Align matching ZipSigner::Alignment(4):
    let mut is_first_unrunnable = true;
    let mut running_offset = 0u32;
    for idx in 0..entries.len() {
        let e = &mut entries[idx];
        // Sync LFH & CD extra lengths first (ZipEntry::CalZeroPaddingLengthForEntryExtra)
        let target_base_len = e.lfh_extra.len().max(e.cd_extra.len());
        e.lfh_extra.resize(target_base_len, 0);
        e.cd_extra.resize(target_base_len, 0);

        let method = e.method_lfh;
        let runnable = is_runnable_file(&e.name);
        let should_align = !(method != METHOD_STORED && !is_first_unrunnable);
        if should_align {
            let align_bytes = if method == METHOD_STORED && runnable {
                4096u32
            } else if is_first_unrunnable {
                is_first_unrunnable = false;
                4096u32
            } else {
                4u32
            };
            let header_len = LFH_FIXED_LEN as u32 + e.name_bytes.len() as u32 + e.lfh_extra.len() as u32;
            let rem = (running_offset + header_len) % align_bytes;
            if rem != 0 {
                let add = (align_bytes - rem) as usize;
                let new_len = e.lfh_extra.len() + add;
                if new_len > u16::MAX as usize {
                    return Err(SignError::Zip(format!("extra field overflow aligning '{}'", e.name)));
                }
                e.lfh_extra.resize(new_len, 0);
                e.cd_extra.resize(new_len, 0);
            }
        }

        e.cd_offset = running_offset;
        let dd_len = if e.data_descriptor.is_some() { DD_LEN as u32 } else { 0 };
        running_offset += LFH_FIXED_LEN as u32
            + e.name_bytes.len() as u32
            + e.lfh_extra.len() as u32
            + e.payload.len() as u32
            + dd_len;
    }

    // Serialize before_cd, central_dir, eocd, and metadata
    let mut before_cd = Vec::with_capacity(running_offset as usize);
    let mut central_dir = Vec::new();
    let mut metas = Vec::with_capacity(entries.len());

    for e in entries {
        let local_header_offset = before_cd.len() as u32;
        before_cd.extend_from_slice(&LFH_SIG.to_le_bytes());
        before_cd.extend_from_slice(&e.version_needed_lfh.to_le_bytes());
        before_cd.extend_from_slice(&e.flag_lfh.to_le_bytes());
        before_cd.extend_from_slice(&e.method_lfh.to_le_bytes());
        before_cd.extend_from_slice(&e.last_time_lfh.to_le_bytes());
        before_cd.extend_from_slice(&e.last_date_lfh.to_le_bytes());
        before_cd.extend_from_slice(&e.crc32_lfh.to_le_bytes());
        before_cd.extend_from_slice(&e.comp_size_lfh.to_le_bytes());
        before_cd.extend_from_slice(&e.uncomp_size_lfh.to_le_bytes());
        before_cd.extend_from_slice(&(e.name_bytes.len() as u16).to_le_bytes());
        before_cd.extend_from_slice(&(e.lfh_extra.len() as u16).to_le_bytes());
        before_cd.extend_from_slice(&e.name_bytes);
        before_cd.extend_from_slice(&e.lfh_extra);
        let data_offset = before_cd.len() as u32;
        before_cd.extend_from_slice(&e.payload);
        if let Some(dd) = e.data_descriptor {
            before_cd.extend_from_slice(&dd);
        }

        central_dir.extend_from_slice(&CD_SIG.to_le_bytes());
        central_dir.extend_from_slice(&e.version_made_by.to_le_bytes());
        central_dir.extend_from_slice(&e.version_needed_cd.to_le_bytes());
        central_dir.extend_from_slice(&e.flag_cd.to_le_bytes());
        central_dir.extend_from_slice(&e.method_cd.to_le_bytes());
        central_dir.extend_from_slice(&e.last_time_cd.to_le_bytes());
        central_dir.extend_from_slice(&e.last_date_cd.to_le_bytes());
        central_dir.extend_from_slice(&e.crc32_cd.to_le_bytes());
        central_dir.extend_from_slice(&e.comp_size_cd.to_le_bytes());
        central_dir.extend_from_slice(&e.uncomp_size_cd.to_le_bytes());
        central_dir.extend_from_slice(&(e.name_bytes.len() as u16).to_le_bytes());
        central_dir.extend_from_slice(&(e.cd_extra.len() as u16).to_le_bytes());
        central_dir.extend_from_slice(&(e.cd_comment.len() as u16).to_le_bytes());
        central_dir.extend_from_slice(&e.disk_num_start.to_le_bytes());
        central_dir.extend_from_slice(&e.internal_attrs.to_le_bytes());
        central_dir.extend_from_slice(&e.external_attrs.to_le_bytes());
        central_dir.extend_from_slice(&local_header_offset.to_le_bytes());
        central_dir.extend_from_slice(&e.name_bytes);
        central_dir.extend_from_slice(&e.cd_extra);
        central_dir.extend_from_slice(&e.cd_comment);

        metas.push(ZipEntryMeta {
            name: e.name,
            method: e.method_lfh,
            local_header_offset,
            data_offset,
            compressed_size: e.comp_size_cd,
            uncompressed_size: e.uncomp_size_cd,
        });
    }

    let mut eocd = Vec::with_capacity(EOCD_LEN + eocd_comment.len());
    eocd.extend_from_slice(&EOCD_SIG.to_le_bytes());
    eocd.extend_from_slice(&disk_num.to_le_bytes());
    eocd.extend_from_slice(&cd_disk.to_le_bytes());
    eocd.extend_from_slice(&entries_disk.to_le_bytes());
    eocd.extend_from_slice(&(metas.len() as u16).to_le_bytes());
    eocd.extend_from_slice(&(central_dir.len() as u32).to_le_bytes());
    eocd.extend_from_slice(&(before_cd.len() as u32).to_le_bytes());
    eocd.extend_from_slice(&(eocd_comment.len() as u16).to_le_bytes());
    eocd.extend_from_slice(&eocd_comment);

    Ok(AlignedZip {
        before_cd,
        central_dir,
        eocd,
        entries: metas,
    })
}

/// Patches the Central Directory offset inside a serialized 22+ byte EOCD buffer.
pub fn patch_eocd_cd_offset(eocd: &mut [u8], cd_offset: u32) -> Result<()> {
    if eocd.len() < EOCD_LEN || le_u32(eocd, 0) != Some(EOCD_SIG) {
        return Err(SignError::Zip("invalid EOCD buffer".into()));
    }
    eocd[16..20].copy_from_slice(&cd_offset.to_le_bytes());
    Ok(())
}

/// Reads and decompresses a single named entry from a ZIP/HAP without re-aligning the whole archive.
pub fn read_zip_entry(input: &[u8], target_name: &str) -> Result<Vec<u8>> {
    let (eocd_at, _total_entries, cd_size, cd_offset, _comment) = find_eocd(input)?;
    let cd_start = cd_offset as usize;
    let cd_end = cd_start
        .checked_add(cd_size as usize)
        .filter(|&end| end <= eocd_at)
        .ok_or_else(|| SignError::Zip("central directory out of bounds".into()))?;
    let cd_slice = &input[cd_start..cd_end];
    let mut pos = 0usize;
    while pos < cd_slice.len() {
        if cd_slice.len() - pos < CD_FIXED_LEN || le_u32(cd_slice, pos) != Some(CD_SIG) {
            return Err(SignError::Zip("invalid central directory signature".into()));
        }
        let method = le_u16(cd_slice, pos + 10).unwrap();
        let comp_size = le_u32(cd_slice, pos + 20).unwrap() as usize;
        let uncomp_size = le_u32(cd_slice, pos + 24).unwrap() as usize;
        let name_len = le_u16(cd_slice, pos + 28).unwrap() as usize;
        let extra_len = le_u16(cd_slice, pos + 30).unwrap() as usize;
        let comment_len = le_u16(cd_slice, pos + 32).unwrap() as usize;
        let lfh_offset = le_u32(cd_slice, pos + 42).unwrap() as usize;
        let var_start = pos + CD_FIXED_LEN;
        let var_end = var_start + name_len + extra_len + comment_len;
        if var_end > cd_slice.len() {
            return Err(SignError::Zip("truncated central directory entry".into()));
        }
        let name = std::str::from_utf8(&cd_slice[var_start..var_start + name_len]).unwrap_or("");
        if name == target_name {
            if lfh_offset + LFH_FIXED_LEN > cd_start || le_u32(input, lfh_offset) != Some(LFH_SIG) {
                return Err(SignError::Zip("invalid local file header".into()));
            }
            let lfh_name_len = le_u16(input, lfh_offset + 26).unwrap() as usize;
            let lfh_extra_len = le_u16(input, lfh_offset + 28).unwrap() as usize;
            let data_start = lfh_offset + LFH_FIXED_LEN + lfh_name_len + lfh_extra_len;
            let raw_len = if method == METHOD_STORED { uncomp_size } else { comp_size };
            let data_end = data_start + raw_len;
            if data_end > cd_start {
                return Err(SignError::Zip(format!("entry '{target_name}' payload past CD")));
            }
            let raw = &input[data_start..data_end];
            return match method {
                METHOD_STORED => Ok(raw.to_vec()),
                METHOD_DEFLATED => {
                    let mut dec = DeflateDecoder::new(raw);
                    let mut out = Vec::with_capacity(uncomp_size);
                    dec.read_to_end(&mut out)?;
                    Ok(out)
                }
                other => Err(SignError::Zip(format!("unsupported compression method {other}"))),
            };
        }
        pos = var_end;
    }
    Err(SignError::Zip(format!("entry '{target_name}' not found in HAP")))
}
