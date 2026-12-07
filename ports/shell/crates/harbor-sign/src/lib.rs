//! Pure-Rust HarmonyOS HAP v3 + CodeSign signer (`harbor-sign`).

pub mod codesign;
pub mod crypto;
pub mod hap;
pub mod hap_meta;
pub mod zip_align;

pub use codesign::{build_code_sign_block, build_merkle_tree_and_digest};
pub use crypto::{
    ProfileInfo, build_cms_signed_data, extract_profile_json, generate_p256_key_and_csr,
    load_cert_chain_pem, load_private_key_pem, owner_id_for_profile, parse_profile_info,
};
pub use hap::{SignOptions, sign_hap_bytes, sign_hap_file};
pub use hap_meta::{AUTO_ACL_PERMISSIONS, HapMeta, extract_hap_meta, extract_hap_meta_file};
pub use zip_align::{AlignedZip, ZipEntryMeta, align_zip, read_zip_entry};

#[derive(Debug, thiserror::Error)]
pub enum SignError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("ZIP format error: {0}")]
    Zip(String),
    #[error("crypto/ASN.1 error: {0}")]
    Crypto(String),
    #[error("profile error: {0}")]
    Profile(String),
    #[error("CodeSign error: {0}")]
    CodeSign(String),
}

pub type Result<T> = std::result::Result<T, SignError>;
