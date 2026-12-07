//! HarmonyOS fs-verity Merkle tree + CodeSignBlock builder.

use p256::ecdsa::SigningKey;
use sha2::{Digest, Sha256};
use x509_cert::Certificate;

use crate::crypto::build_cms_signed_data;
use crate::zip_align::{AlignedZip, is_runnable_file};
use crate::{Result, SignError};

const PAGE_SIZE_4K: usize = 4096;
const CHUNK_SIZE: usize = 4096;
const DIGEST_SIZE: usize = 32;
const HASH_ALGO_SHA256: u8 = 1;
const LOG2_BLOCK_SIZE_4K: u8 = 12;
const CODE_SIGN_VERSION: u8 = 1;
const DESCRIPTOR_SIZE: usize = 256;

const FLAG_STORE_MERKLE_TREE_OFFSET: u32 = 0x1;
const SIGN_INFO_FLAG_MERKLE_TREE_INCLUDED: i32 = 0x1;
const CSB_FLAG_MERKLE_TREE_INLINED: i32 = 0x1;
const CSB_FLAG_NATIVE_LIB_INCLUDED: i32 = 0x2;

const CSB_MAGIC: i64 = (0xE046_C8C6_i64 << 32) | 0x5389_FCCD_i64;
const CSB_HEADER_SIZE: usize = 32;
const SEGMENT_HEADER_SIZE: usize = 12;

const SEG_FSVERITY_INFO: i32 = 0x1;
const SEG_HAP_META: i32 = 0x2;
const SEG_NATIVE_LIB_INFO: i32 = 0x3;

const FS_VERITY_INFO_MAGIC: i32 = 0x1E38_31AB;
const FS_VERITY_INFO_SIZE: usize = 64;

const HAP_INFO_MAGIC: u32 = 0xC1B5_CC66;
const NATIVE_LIB_INFO_MAGIC: u32 = 0x0ED2_E720;

const MERKLE_TREE_EXT_TYPE: i32 = 0x1;
const MERKLE_TREE_EXT_DATA_SIZE: i32 = 80;

fn div_ceil(n: usize, d: usize) -> usize {
    if n == 0 { 0 } else { (n + d - 1) / d }
}

fn sha256(data: &[u8]) -> [u8; 32] {
    Sha256::digest(data).into()
}

/// Computes `(fs_verity_digest, root_hash, merkle_tree_bytes)` matching OpenHarmony `FsVerityGenerator`.
pub fn build_merkle_tree_and_digest(
    data: &[u8],
    fsv_tree_offset: u64,
) -> (Vec<u8>, Vec<u8>, Vec<u8>) {
    let (root_hash, tree_bytes) = if data.is_empty() {
        (Vec::new(), Vec::new())
    } else if data.len() < PAGE_SIZE_4K {
        let mut padded = [0u8; CHUNK_SIZE];
        padded[..data.len()].copy_from_slice(data);
        (sha256(&padded).to_vec(), Vec::new())
    } else {
        // Compute padded size of each tree level bottom-up.
        let mut level_sizes = Vec::new();
        let mut cur_data_size = data.len();
        loop {
            let full_chunk = div_ceil(cur_data_size, CHUNK_SIZE) * DIGEST_SIZE;
            let padded_level = div_ceil(full_chunk, CHUNK_SIZE) * CHUNK_SIZE;
            level_sizes.push(padded_level);
            cur_data_size = full_chunk;
            if full_chunk <= CHUNK_SIZE {
                break;
            }
        }

        // Offset table stores top level at offset 0 down to leaf level at the end.
        let mut offsets = vec![0usize; level_sizes.len() + 1];
        for (i, &lvl_sz) in level_sizes.iter().rev().enumerate() {
            offsets[i + 1] = offsets[i] + lvl_sz;
        }
        let total_tree_size = *offsets.last().unwrap();
        let mut tree = vec![0u8; total_tree_size];

        // Fill leaf hash level from input data.
        let leaf_offset = offsets[offsets.len() - 2];
        let mut write_pos = leaf_offset;
        for chunk in data.chunks(CHUNK_SIZE) {
            let hash = if chunk.len() == CHUNK_SIZE {
                sha256(chunk)
            } else {
                let mut padded = [0u8; CHUNK_SIZE];
                padded[..chunk.len()].copy_from_slice(chunk);
                sha256(&padded)
            };
            tree[write_pos..write_pos + DIGEST_SIZE].copy_from_slice(&hash);
            write_pos += DIGEST_SIZE;
        }

        // Hash parent levels upward.
        if offsets.len() >= 3 {
            for lvl in (0..=offsets.len() - 3).rev() {
                let src_start = offsets[lvl + 1];
                let src_end = offsets[lvl + 2];
                let mut dst = offsets[lvl];
                let mut pos = src_start;
                while pos < src_end {
                    let h = sha256(&tree[pos..pos + CHUNK_SIZE]);
                    tree[dst..dst + DIGEST_SIZE].copy_from_slice(&h);
                    dst += DIGEST_SIZE;
                    pos += CHUNK_SIZE;
                }
            }
        }

        let root = sha256(&tree[0..CHUNK_SIZE]).to_vec();
        (root, tree)
    };

    // 256-byte FsVerityDescriptor::GetByteForGenerateDigest
    let mut desc = [0u8; DESCRIPTOR_SIZE];
    desc[0] = CODE_SIGN_VERSION;
    desc[1] = HASH_ALGO_SHA256;
    desc[2] = LOG2_BLOCK_SIZE_4K;
    desc[3] = 0; // saltSize
    desc[4..8].copy_from_slice(&0i32.to_le_bytes()); // signSize
    desc[8..16].copy_from_slice(&(data.len() as i64).to_le_bytes());
    let rh_len = root_hash.len().min(64);
    desc[16..16 + rh_len].copy_from_slice(&root_hash[..rh_len]);
    // desc[80..112]: salt = zeros
    let flags = if fsv_tree_offset == 0 {
        0u32
    } else {
        FLAG_STORE_MERKLE_TREE_OFFSET
    };
    desc[112..116].copy_from_slice(&flags.to_le_bytes());
    // desc[116..120]: reserved = zeros
    desc[120..128].copy_from_slice(&(fsv_tree_offset as i64).to_le_bytes());
    // desc[128..256]: zeros

    let desc_digest = sha256(&desc);
    let mut fsv_digest = Vec::with_capacity(12 + DIGEST_SIZE);
    fsv_digest.extend_from_slice(b"FSVerity");
    fsv_digest.extend_from_slice(&(HASH_ALGO_SHA256 as u16).to_le_bytes());
    fsv_digest.extend_from_slice(&(DIGEST_SIZE as u16).to_le_bytes());
    fsv_digest.extend_from_slice(&desc_digest);

    (fsv_digest, root_hash, tree_bytes)
}

#[derive(Clone)]
struct SignInfo {
    flags: i32,
    data_size: i64,
    signature: Vec<u8>,
    zero_padding: Vec<u8>,
    merkle_ext: Option<(i64, i64, [u8; 64])>,
}

impl SignInfo {
    fn new(
        flags: i32,
        data_size: i64,
        signature: Vec<u8>,
        merkle_ext: Option<(i64, i64, Vec<u8>)>,
    ) -> Self {
        let pad_len = (4 - (signature.len() % 4)) % 4;
        let zero_padding = vec![0u8; pad_len];
        let ext = merkle_ext.map(|(tree_size, tree_offset, root_hash)| {
            let mut rh = [0u8; 64];
            let copy = root_hash.len().min(64);
            rh[..copy].copy_from_slice(&root_hash[..copy]);
            (tree_size, tree_offset, rh)
        });
        Self {
            flags,
            data_size,
            signature,
            zero_padding,
            merkle_ext: ext,
        }
    }

    fn size(&self) -> usize {
        let base = 60 + self.signature.len() + self.zero_padding.len();
        if self.merkle_ext.is_some() {
            base + 8 + (MERKLE_TREE_EXT_DATA_SIZE as usize)
        } else {
            base
        }
    }

    fn to_bytes(&self) -> Vec<u8> {
        let total = self.size();
        let mut out = Vec::with_capacity(total);
        out.extend_from_slice(&0i32.to_le_bytes()); // saltSize
        out.extend_from_slice(&(self.signature.len() as i32).to_le_bytes());
        out.extend_from_slice(&self.flags.to_le_bytes());
        out.extend_from_slice(&self.data_size.to_le_bytes());
        out.extend_from_slice(&[0u8; 32]); // salt
        let (ext_num, ext_offset) = if self.merkle_ext.is_some() {
            (1i32, (60 + self.signature.len() + self.zero_padding.len()) as i32)
        } else {
            (0i32, 0i32)
        };
        out.extend_from_slice(&ext_num.to_le_bytes());
        out.extend_from_slice(&ext_offset.to_le_bytes());
        out.extend_from_slice(&self.signature);
        out.extend_from_slice(&self.zero_padding);
        if let Some((tree_size, tree_offset, root_hash)) = &self.merkle_ext {
            out.extend_from_slice(&MERKLE_TREE_EXT_TYPE.to_le_bytes());
            out.extend_from_slice(&MERKLE_TREE_EXT_DATA_SIZE.to_le_bytes());
            out.extend_from_slice(&tree_size.to_le_bytes());
            out.extend_from_slice(&tree_offset.to_le_bytes());
            out.extend_from_slice(root_hash);
        }
        debug_assert_eq!(out.len(), total);
        out
    }
}

fn compute_hap_data_size(aligned: &AlignedZip) -> Result<usize> {
    let mut data_size = 0u32;
    for entry in &aligned.entries {
        if entry.method == 0 && is_runnable_file(&entry.name) {
            continue;
        }
        if entry.local_header_offset == 0 {
            break;
        }
        data_size = entry.data_offset;
        break;
    }
    if (data_size as usize) % PAGE_SIZE_4K != 0 {
        return Err(SignError::CodeSign(format!(
            "CodeSign dataSize {data_size} is not 4096-byte aligned"
        )));
    }
    Ok(data_size as usize)
}

fn is_native_entry(name: &str) -> bool {
    if name.ends_with('/') {
        return false;
    }
    let Some(dot) = name.rfind('.') else {
        return false;
    };
    let suffix = &name[dot + 1..];
    suffix == "an" || name.starts_with("libs/")
}

fn build_native_lib_segment(entries: &[(String, SignInfo)]) -> Vec<u8> {
    let section_num = entries.len() as i32;
    let file_name_base = 12 + entries.len() * 16;
    let name_bytes_total: usize = entries.iter().map(|(n, _)| n.len()).sum();
    let zero_pad_len = (4 - (name_bytes_total % 4)) % 4;
    let sign_info_base = file_name_base + name_bytes_total + zero_pad_len;
    let sign_infos_total: usize = entries.iter().map(|(_, s)| s.size()).sum();
    let segment_size = sign_info_base + sign_infos_total;

    let mut out = Vec::with_capacity(segment_size);
    out.extend_from_slice(&NATIVE_LIB_INFO_MAGIC.to_le_bytes());
    out.extend_from_slice(&(segment_size as i32).to_le_bytes());
    out.extend_from_slice(&section_num.to_le_bytes());

    let mut name_cursor = file_name_base;
    let mut sign_cursor = sign_info_base;
    for (name, sign_info) in entries {
        let name_len = name.len();
        let sign_len = sign_info.size();
        out.extend_from_slice(&(name_cursor as i32).to_le_bytes());
        out.extend_from_slice(&(name_len as i32).to_le_bytes());
        out.extend_from_slice(&(sign_cursor as i32).to_le_bytes());
        out.extend_from_slice(&(sign_len as i32).to_le_bytes());
        name_cursor += name_len;
        sign_cursor += sign_len;
    }

    for (name, _) in entries {
        out.extend_from_slice(name.as_bytes());
    }
    out.resize(out.len() + zero_pad_len, 0);
    for (_, sign_info) in entries {
        out.extend_from_slice(&sign_info.to_bytes());
    }
    debug_assert_eq!(out.len(), segment_size);
    out
}

/// Builds the complete `CodeSignBlock` byte array to embed inside `PROPERTY_BLOB`.
pub fn build_code_sign_block(
    aligned: &AlignedZip,
    code_sign_offset: u64,
    owner_id: Option<&str>,
    signing_key: &SigningKey,
    cert_chain: &[Certificate],
) -> Result<Vec<u8>> {
    let hap_data_size = compute_hap_data_size(aligned)?;
    let header_plus_seg_headers = (CSB_HEADER_SIZE + 3 * SEGMENT_HEADER_SIZE) as u64;
    let residual = ((code_sign_offset + header_plus_seg_headers) % PAGE_SIZE_4K as u64) as usize;
    let zero_padding_len = if residual == 0 {
        0
    } else {
        PAGE_SIZE_4K - residual
    };
    let fsv_tree_offset = code_sign_offset + header_plus_seg_headers + zero_padding_len as u64;

    let (hap_digest, hap_root_hash, hap_tree) =
        build_merkle_tree_and_digest(&aligned.before_cd[..hap_data_size], fsv_tree_offset);
    let hap_sig = build_cms_signed_data(&hap_digest, signing_key, cert_chain, true, owner_id)?;
    let hap_sign_info = SignInfo::new(
        SIGN_INFO_FLAG_MERKLE_TREE_INCLUDED,
        hap_data_size as i64,
        hap_sig,
        Some((hap_tree.len() as i64, fsv_tree_offset as i64, hap_root_hash)),
    );

    let mut native_entries = Vec::new();
    for meta in &aligned.entries {
        if !is_native_entry(&meta.name) {
            continue;
        }
        let raw = aligned.read_entry_uncompressed(meta)?;
        let (digest, _, _) = build_merkle_tree_and_digest(&raw, 0);
        let sig = build_cms_signed_data(&digest, signing_key, cert_chain, true, owner_id)?;
        native_entries.push((
            meta.name.clone(),
            SignInfo::new(0, raw.len() as i64, sig, None),
        ));
    }

    // Segment 1: FsVerityInfoSegment (64 bytes)
    let mut fs_verity_seg = Vec::with_capacity(FS_VERITY_INFO_SIZE);
    fs_verity_seg.extend_from_slice(&FS_VERITY_INFO_MAGIC.to_le_bytes());
    fs_verity_seg.push(CODE_SIGN_VERSION);
    fs_verity_seg.push(HASH_ALGO_SHA256);
    fs_verity_seg.push(LOG2_BLOCK_SIZE_4K);
    fs_verity_seg.resize(FS_VERITY_INFO_SIZE, 0);

    // Segment 2: HapInfoSegment
    let hap_info_bytes = hap_sign_info.to_bytes();
    let mut hap_info_seg = Vec::with_capacity(4 + hap_info_bytes.len());
    hap_info_seg.extend_from_slice(&HAP_INFO_MAGIC.to_le_bytes());
    hap_info_seg.extend_from_slice(&hap_info_bytes);

    // Segment 3: NativeLibInfoSegment
    let native_seg = build_native_lib_segment(&native_entries);

    let seg1_off = (header_plus_seg_headers as usize) + zero_padding_len + hap_tree.len();
    let seg2_off = seg1_off + fs_verity_seg.len();
    let seg3_off = seg2_off + hap_info_seg.len();
    let total_size = seg3_off + native_seg.len();

    let mut flags = CSB_FLAG_MERKLE_TREE_INLINED;
    if !native_entries.is_empty() {
        flags |= CSB_FLAG_NATIVE_LIB_INCLUDED;
    }

    let mut out = Vec::with_capacity(total_size);
    // CodeSignBlockHeader (32 bytes)
    out.extend_from_slice(&CSB_MAGIC.to_le_bytes());
    out.extend_from_slice(&1i32.to_le_bytes()); // version
    out.extend_from_slice(&(total_size as i32).to_le_bytes());
    out.extend_from_slice(&3i32.to_le_bytes()); // segmentNum
    out.extend_from_slice(&flags.to_le_bytes());
    out.extend_from_slice(&[0u8; 8]); // reserved

    // SegmentHeaders (3 * 12 bytes)
    for (seg_type, off, size) in [
        (SEG_FSVERITY_INFO, seg1_off, fs_verity_seg.len()),
        (SEG_HAP_META, seg2_off, hap_info_seg.len()),
        (SEG_NATIVE_LIB_INFO, seg3_off, native_seg.len()),
    ] {
        out.extend_from_slice(&seg_type.to_le_bytes());
        out.extend_from_slice(&(off as i32).to_le_bytes());
        out.extend_from_slice(&(size as i32).to_le_bytes());
    }

    out.resize(out.len() + zero_padding_len, 0);
    out.extend_from_slice(&hap_tree);
    out.extend_from_slice(&fs_verity_seg);
    out.extend_from_slice(&hap_info_seg);
    out.extend_from_slice(&native_seg);
    debug_assert_eq!(out.len(), total_size);
    Ok(out)
}
