//! HarmonyOS HAP v3 signing block assembly and file signing API.

use std::fs;
use std::path::Path;

use sha2::{Digest, Sha256};

use crate::codesign::build_code_sign_block;
use crate::crypto::{
    build_cms_signed_data, extract_profile_json, load_cert_chain_pem, load_private_key_pem,
    owner_id_for_profile, parse_profile_info,
};
use crate::zip_align::{align_zip, patch_eocd_cd_offset};
use crate::{Result, SignError};

const CHUNK_SIZE_1M: usize = 1 << 20;
const ZIP_FIRST_LEVEL_CHUNK_PREFIX: u8 = 0x5A;
const ZIP_SECOND_LEVEL_CHUNK_PREFIX: u8 = 0xA5;

const HAP_SIGN_BLOB_ID: u32 = 0x2000_0000;
const PROFILE_BLOB_ID: u32 = 0x2000_0002;
const PROPERTY_BLOB_ID: u32 = 0x2000_0003;
const HAP_CODE_SIGN_BLOCK_ID: u32 = 0x3000_0001;

const CONTENT_VERSION: i32 = 2;
const BLOCK_NUMBER: i32 = 1;
const ALG_SHA256_WITH_ECDSA: i32 = 0x0000_0201;

const MAGIC_LO_V3: u64 = 7_451_613_641_622_775_868;
const MAGIC_HI_V3: u64 = 4_497_797_983_070_462_062;
const SIGN_BLOCK_VERSION_V3: i32 = 3;

/// Inputs required to sign an unsigned HAP.
#[derive(Clone, Debug)]
pub struct SignOptions<'a> {
    pub key_pem: &'a str,
    pub cert_pem: &'a str,
    pub profile_bytes: &'a [u8],
    pub sign_code: bool,
}

struct OptionalBlock {
    block_type: u32,
    value: Vec<u8>,
}

fn compute_content_digest(sections: &[&[u8]], optional_blocks: &[OptionalBlock]) -> Vec<u8> {
    let chunk_count: usize = sections
        .iter()
        .map(|s| if s.is_empty() { 0 } else { (s.len() + CHUNK_SIZE_1M - 1) / CHUNK_SIZE_1M })
        .sum();

    let mut first_level = Vec::with_capacity(5 + chunk_count * 32);
    first_level.push(ZIP_FIRST_LEVEL_CHUNK_PREFIX);
    first_level.extend_from_slice(&(chunk_count as i32).to_le_bytes());

    for section in sections {
        for chunk in section.chunks(CHUNK_SIZE_1M) {
            let mut hasher = Sha256::new();
            hasher.update([ZIP_SECOND_LEVEL_CHUNK_PREFIX]);
            hasher.update(&(chunk.len() as i32).to_le_bytes());
            hasher.update(chunk);
            first_level.extend_from_slice(&hasher.finalize());
        }
    }

    let mut final_hasher = Sha256::new();
    final_hasher.update(&first_level);
    for block in optional_blocks {
        final_hasher.update(&block.value);
    }
    final_hasher.finalize().to_vec()
}

fn encode_digest_pairs(final_digest: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(48);
    out.extend_from_slice(&CONTENT_VERSION.to_le_bytes());
    out.extend_from_slice(&BLOCK_NUMBER.to_le_bytes());
    let entry_len = (4 + 4 + final_digest.len()) as i32;
    out.extend_from_slice(&entry_len.to_le_bytes());
    out.extend_from_slice(&ALG_SHA256_WITH_ECDSA.to_le_bytes());
    out.extend_from_slice(&(final_digest.len() as i32).to_le_bytes());
    out.extend_from_slice(final_digest);
    out
}

fn assemble_signing_block(optional_blocks: &[OptionalBlock], hap_sign_blob: &[u8]) -> Vec<u8> {
    let block_count = optional_blocks.len() + 1;
    let heads_len = 12 * block_count;
    let optional_values_len: usize = optional_blocks.iter().map(|b| b.value.len()).sum();
    let total_size = heads_len + optional_values_len + hap_sign_blob.len() + 32;

    let mut out = Vec::with_capacity(total_size);
    let mut cursor = heads_len as u32;
    for block in optional_blocks {
        out.extend_from_slice(&block.block_type.to_le_bytes());
        out.extend_from_slice(&(block.value.len() as u32).to_le_bytes());
        out.extend_from_slice(&cursor.to_le_bytes());
        cursor += block.value.len() as u32;
    }
    out.extend_from_slice(&HAP_SIGN_BLOB_ID.to_le_bytes());
    out.extend_from_slice(&(hap_sign_blob.len() as u32).to_le_bytes());
    out.extend_from_slice(&cursor.to_le_bytes());

    for block in optional_blocks {
        out.extend_from_slice(&block.value);
    }
    out.extend_from_slice(hap_sign_blob);

    // SignBlockHead (32 bytes)
    out.extend_from_slice(&(block_count as i32).to_le_bytes());
    out.extend_from_slice(&(total_size as i64).to_le_bytes());
    out.extend_from_slice(&MAGIC_LO_V3.to_le_bytes());
    out.extend_from_slice(&MAGIC_HI_V3.to_le_bytes());
    out.extend_from_slice(&SIGN_BLOCK_VERSION_V3.to_le_bytes());

    debug_assert_eq!(out.len(), total_size);
    out
}

/// Signs an unsigned (or previously signed) HAP buffer in memory and returns the signed HAP bytes.
pub fn sign_hap_bytes(unsigned_hap: &[u8], opts: &SignOptions<'_>) -> Result<Vec<u8>> {
    let signing_key = load_private_key_pem(opts.key_pem)?;
    let cert_chain = load_cert_chain_pem(opts.cert_pem)?;
    let profile_json = extract_profile_json(opts.profile_bytes)?;
    let profile_info = parse_profile_info(&profile_json)?;
    let owner_id = owner_id_for_profile(&profile_info);

    let mut aligned = align_zip(unsigned_hap)?;
    let mut optional_blocks = vec![OptionalBlock {
        block_type: PROFILE_BLOB_ID,
        value: opts.profile_bytes.to_vec(),
    }];

    if opts.sign_code {
        let cd_offset = aligned.before_cd.len() as u64;
        // Reserve space for sub-block heads (optional_blocks + PROPERTY_BLOB + HAP_SIGN_BLOB)
        // plus 12-byte PROPERTY_BLOB CodeSign prefix [0x30000001, len, codeSignOffset].
        let code_sign_offset = cd_offset + (12 * (optional_blocks.len() as u64 + 2 + 1));
        let csb = build_code_sign_block(
            &aligned,
            code_sign_offset,
            owner_id.as_deref(),
            &signing_key,
            &cert_chain,
        )?;
        let mut prop = Vec::with_capacity(12 + csb.len());
        prop.extend_from_slice(&HAP_CODE_SIGN_BLOCK_ID.to_le_bytes());
        prop.extend_from_slice(&(csb.len() as u32).to_le_bytes());
        prop.extend_from_slice(&(code_sign_offset as u32).to_le_bytes());
        prop.extend_from_slice(&csb);
        optional_blocks.insert(
            0,
            OptionalBlock {
                block_type: PROPERTY_BLOB_ID,
                value: prop,
            },
        );
    }

    let final_digest = compute_content_digest(
        &[&aligned.before_cd, &aligned.central_dir, &aligned.eocd],
        &optional_blocks,
    );
    let dig_message = encode_digest_pairs(&final_digest);
    let hap_sign_blob = build_cms_signed_data(&dig_message, &signing_key, &cert_chain, false, None)?;
    let signing_block = assemble_signing_block(&optional_blocks, &hap_sign_blob);

    let new_cd_offset = aligned
        .before_cd
        .len()
        .checked_add(signing_block.len())
        .and_then(|v| u32::try_from(v).ok())
        .ok_or_else(|| SignError::Zip("signed HAP exceeds 4 GiB".into()))?;
    patch_eocd_cd_offset(&mut aligned.eocd, new_cd_offset)?;

    let total_len =
        aligned.before_cd.len() + signing_block.len() + aligned.central_dir.len() + aligned.eocd.len();
    let mut out = Vec::with_capacity(total_len);
    out.extend_from_slice(&aligned.before_cd);
    out.extend_from_slice(&signing_block);
    out.extend_from_slice(&aligned.central_dir);
    out.extend_from_slice(&aligned.eocd);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crypto::generate_p256_key_and_csr;
    use der::Encode;
    use der::asn1::ObjectIdentifier;
    use der::pem::LineEnding;
    use p256::ecdsa::signature::Signer;
    use p256::ecdsa::{DerSignature, SigningKey};
    use p256::pkcs8::DecodePrivateKey;

    fn make_self_signed_cert_pem(key_pem: &str) -> String {
        // Minimal valid X.509 v3 self-signed cert DER via manual ASN.1 for unit tests.
        fn tlv(tag: u8, payload: &[u8]) -> Vec<u8> {
            let mut out = vec![tag];
            let l = payload.len();
            if l < 0x80 {
                out.push(l as u8);
            } else if l <= 0xff {
                out.extend_from_slice(&[0x81, l as u8]);
            } else {
                out.push(0x82);
                out.extend_from_slice(&(l as u16).to_be_bytes());
            }
            out.extend_from_slice(payload);
            out
        }
        fn seq(parts: &[&[u8]]) -> Vec<u8> {
            let mut body = Vec::new();
            for p in parts {
                body.extend_from_slice(p);
            }
            tlv(0x30, &body)
        }
        use p256::pkcs8::EncodePublicKey;
        let sk = p256::SecretKey::from_pkcs8_pem(key_pem).unwrap();
        let signing = SigningKey::from(&sk);
        let spki = sk.public_key().to_public_key_der().unwrap();
        let version = tlv(0xA0, &[0x02, 0x01, 0x02]);
        let serial = vec![0x02, 0x01, 0x01];
        let sig_alg = seq(&[&ObjectIdentifier::new_unwrap("1.2.840.10045.4.3.2").to_der().unwrap()]);
        let cn_oid = ObjectIdentifier::new_unwrap("2.5.4.3").to_der().unwrap();
        let cn_val = tlv(0x0C, b"Harbor Test");
        let name = seq(&[&tlv(0x31, &seq(&[&cn_oid, &cn_val]))]);
        let t1 = tlv(0x17, b"240101000000Z");
        let t2 = tlv(0x17, b"350101000000Z");
        let validity = seq(&[&t1, &t2]);
        let tbs = seq(&[&version, &serial, &sig_alg, &name, &validity, &name, spki.as_bytes()]);
        let sig: DerSignature = signing.sign(&tbs);
        let mut bits = vec![0x00];
        bits.extend_from_slice(sig.as_bytes());
        let cert_der = seq(&[&tbs, &sig_alg, &tlv(0x03, &bits)]);
        der::pem::encode_string("CERTIFICATE", LineEnding::LF, &cert_der).unwrap()
    }

    fn make_zip(entries: &[(&str, u16, &[u8])]) -> Vec<u8> {
        let mut before_cd = Vec::new();
        let mut cd = Vec::new();
        for (name, method, data) in entries {
            let offset = before_cd.len() as u32;
            let nb = name.as_bytes();
            let comp: Vec<u8> = if *method == 0 {
                data.to_vec()
            } else {
                use flate2::Compression;
                use flate2::write::DeflateEncoder;
                use std::io::Write;
                let mut enc = DeflateEncoder::new(Vec::new(), Compression::default());
                enc.write_all(data).unwrap();
                enc.finish().unwrap()
            };
            before_cd.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
            before_cd.extend_from_slice(&20u16.to_le_bytes());
            before_cd.extend_from_slice(&0u16.to_le_bytes());
            before_cd.extend_from_slice(&method.to_le_bytes());
            before_cd.extend_from_slice(&0u16.to_le_bytes());
            before_cd.extend_from_slice(&0u16.to_le_bytes());
            before_cd.extend_from_slice(&0u32.to_le_bytes());
            before_cd.extend_from_slice(&(comp.len() as u32).to_le_bytes());
            before_cd.extend_from_slice(&(data.len() as u32).to_le_bytes());
            before_cd.extend_from_slice(&(nb.len() as u16).to_le_bytes());
            before_cd.extend_from_slice(&0u16.to_le_bytes());
            before_cd.extend_from_slice(nb);
            before_cd.extend_from_slice(&comp);

            cd.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
            cd.extend_from_slice(&20u16.to_le_bytes());
            cd.extend_from_slice(&20u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&method.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u32.to_le_bytes());
            cd.extend_from_slice(&(comp.len() as u32).to_le_bytes());
            cd.extend_from_slice(&(data.len() as u32).to_le_bytes());
            cd.extend_from_slice(&(nb.len() as u16).to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u32.to_le_bytes());
            cd.extend_from_slice(&offset.to_le_bytes());
            cd.extend_from_slice(nb);
        }
        let cd_off = before_cd.len() as u32;
        let cd_sz = cd.len() as u32;
        let mut eocd = Vec::with_capacity(22);
        eocd.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
        eocd.extend_from_slice(&0u16.to_le_bytes());
        eocd.extend_from_slice(&0u16.to_le_bytes());
        eocd.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        eocd.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        eocd.extend_from_slice(&cd_sz.to_le_bytes());
        eocd.extend_from_slice(&cd_off.to_le_bytes());
        eocd.extend_from_slice(&0u16.to_le_bytes());
        [before_cd, cd, eocd].concat()
    }

    #[test]
    fn signs_synthetic_hap_with_codesign_and_v3_block() {
        let (key_pem, _csr) = generate_p256_key_and_csr("C=CN,O=Harbor,CN=Test").unwrap();
        let cert_pem = make_self_signed_cert_pem(&key_pem);
        let profile = br#"{"type":"debug","bundle-info":{"bundle-name":"ai.storyteller.test"},"acls":{"allowed-acls":["ohos.permission.ALLOW_USE_BM"]}}"#;

        let abc = vec![0xAAu8; 5000];
        let so = vec![0x7F, b'E', b'L', b'F', 1, 2, 3, 4];
        let raw_hap = make_zip(&[
            ("module.json", 8, br#"{"app":{"bundleName":"ai.storyteller.test"}}"#),
            ("ets/modules.abc", 0, &abc),
            ("libs/arm64-v8a/libtest.so", 0, &so),
        ]);

        let signed = sign_hap_bytes(
            &raw_hap,
            &SignOptions {
                key_pem: &key_pem,
                cert_pem: &cert_pem,
                profile_bytes: profile,
                sign_code: true,
            },
        )
        .unwrap();

        let eocd_at = signed.len() - 22;
        assert_eq!(&signed[eocd_at..eocd_at + 4], &0x0605_4b50u32.to_le_bytes());
        let cd_off = u32::from_le_bytes(signed[eocd_at + 16..eocd_at + 20].try_into().unwrap()) as usize;
        let head_at = cd_off - 32;
        assert_eq!(i32::from_le_bytes(signed[head_at..head_at + 4].try_into().unwrap()), 3);
        let blk_size = i64::from_le_bytes(signed[head_at + 4..head_at + 12].try_into().unwrap()) as usize;
        assert_eq!(u64::from_le_bytes(signed[head_at + 12..head_at + 20].try_into().unwrap()), MAGIC_LO_V3);
        assert_eq!(u64::from_le_bytes(signed[head_at + 20..head_at + 28].try_into().unwrap()), MAGIC_HI_V3);
        assert_eq!(i32::from_le_bytes(signed[head_at + 28..head_at + 32].try_into().unwrap()), SIGN_BLOCK_VERSION_V3);

        let blk_start = cd_off - blk_size;
        assert_eq!(u32::from_le_bytes(signed[blk_start..blk_start + 4].try_into().unwrap()), PROPERTY_BLOB_ID);
        assert_eq!(u32::from_le_bytes(signed[blk_start + 12..blk_start + 16].try_into().unwrap()), PROFILE_BLOB_ID);
        assert_eq!(u32::from_le_bytes(signed[blk_start + 24..blk_start + 28].try_into().unwrap()), HAP_SIGN_BLOB_ID);

        // Verify re-signing strips previous signing block cleanly and re-signs!
        let re_signed = sign_hap_bytes(
            &signed,
            &SignOptions {
                key_pem: &key_pem,
                cert_pem: &cert_pem,
                profile_bytes: profile,
                sign_code: true,
            },
        )
        .unwrap();
        let aligned_re = align_zip(&re_signed).unwrap();
        assert_eq!(aligned_re.entries.len(), 3);
    }
}

/// Reads `in_path`, signs it with `opts`, and atomically writes `out_path`.
pub fn sign_hap_file(in_path: &Path, out_path: &Path, opts: &SignOptions<'_>) -> Result<()> {
    let input = fs::read(in_path)?;
    let signed = sign_hap_bytes(&input, opts)?;
    if in_path == out_path {
        let tmp = out_path.with_extension("hap.tmp");
        fs::write(&tmp, &signed)?;
        fs::rename(&tmp, out_path)?;
    } else {
        if let Some(parent) = out_path.parent().filter(|p| !p.as_os_str().is_empty()) {
            fs::create_dir_all(parent)?;
        }
        fs::write(out_path, &signed)?;
    }
    Ok(())
}
