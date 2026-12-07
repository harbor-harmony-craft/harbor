//! Pure-Rust P-256 key/CSR generation, certificate chain loading, Profile parsing,
//! and CMS / PKCS#7 SignedData construction matching OpenHarmony `hapsigntool`.

use std::time::{SystemTime, UNIX_EPOCH};

use der::asn1::{Ia5String, Null, ObjectIdentifier, OctetString, PrintableString, UtcTime, Utf8StringRef};
use der::pem::LineEnding;
use der::{Any, Decode, DecodePem, Encode, Reader, SliceReader, Tag, Tagged};
use p256::SecretKey;
use p256::ecdsa::signature::Signer;
use p256::ecdsa::{DerSignature, SigningKey};
use p256::pkcs8::{DecodePrivateKey, EncodePrivateKey, EncodePublicKey};
use rand_core::OsRng;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use x509_cert::Certificate;

use crate::{Result, SignError};

const OID_SHA256: &str = "2.16.840.1.101.3.4.2.1";
const OID_ECDSA_WITH_SHA256: &str = "1.2.840.10045.4.3.2";
const OID_PKCS7_DATA: &str = "1.2.840.113549.1.7.1";
const OID_PKCS7_SIGNED_DATA: &str = "1.2.840.113549.1.7.2";
const OID_CONTENT_TYPE: &str = "1.2.840.113549.1.9.3";
const OID_MESSAGE_DIGEST: &str = "1.2.840.113549.1.9.4";
const OID_SIGNING_TIME: &str = "1.2.840.113549.1.9.5";
const OID_OWNER_ID: &str = "1.3.6.1.4.1.2011.2.376.1.4.1";

const HAP_DEBUG_OWNER_ID: &str = "DEBUG_LIB_ID";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProfileInfo {
    pub profile_type: String,
    pub bundle_name: String,
    pub app_identifier: String,
    pub allowed_acls: Vec<String>,
    pub device_ids: Vec<String>,
    pub not_before: Option<i64>,
    pub not_after: Option<i64>,
}

#[derive(Deserialize)]
struct RawProfile {
    #[serde(rename = "type")]
    profile_type: Option<String>,
    validity: Option<RawValidity>,
    #[serde(rename = "bundle-info")]
    bundle_info: Option<RawBundleInfo>,
    #[serde(rename = "debug-info")]
    debug_info: Option<RawDebugInfo>,
    acls: Option<RawAcls>,
}

#[derive(Deserialize)]
struct RawValidity {
    #[serde(rename = "not-before")]
    not_before: Option<i64>,
    #[serde(rename = "not-after")]
    not_after: Option<i64>,
}

#[derive(Deserialize)]
struct RawBundleInfo {
    #[serde(rename = "bundle-name")]
    bundle_name: Option<String>,
    #[serde(rename = "app-identifier")]
    app_identifier: Option<String>,
}

#[derive(Deserialize)]
struct RawDebugInfo {
    #[serde(rename = "device-ids")]
    device_ids: Option<Vec<String>>,
}

#[derive(Deserialize)]
struct RawAcls {
    #[serde(rename = "allowed-acls")]
    allowed_acls: Option<Vec<String>>,
}

fn oid_der(oid: &str) -> Result<Vec<u8>> {
    let parsed =
        ObjectIdentifier::new(oid).map_err(|e| SignError::Crypto(format!("invalid OID {oid}: {e}")))?;
    parsed
        .to_der()
        .map_err(|e| SignError::Crypto(format!("encode OID {oid}: {e}")))
}

fn encode_tlv(tag: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(1 + 5 + payload.len());
    out.push(tag);
    let len = payload.len();
    if len < 0x80 {
        out.push(len as u8);
    } else if len <= 0xff {
        out.push(0x81);
        out.push(len as u8);
    } else if len <= 0xffff {
        out.push(0x82);
        out.extend_from_slice(&(len as u16).to_be_bytes());
    } else if len <= 0xff_ffff {
        out.push(0x83);
        let b = (len as u32).to_be_bytes();
        out.extend_from_slice(&b[1..4]);
    } else {
        out.push(0x84);
        out.extend_from_slice(&(len as u32).to_be_bytes());
    }
    out.extend_from_slice(payload);
    out
}

fn encode_sequence(items: &[&[u8]]) -> Vec<u8> {
    let total: usize = items.iter().map(|s| s.len()).sum();
    let mut payload = Vec::with_capacity(total);
    for item in items {
        payload.extend_from_slice(item);
    }
    encode_tlv(0x30, &payload)
}

fn encode_set_sorted(mut items: Vec<Vec<u8>>) -> Vec<u8> {
    items.sort();
    let total: usize = items.iter().map(Vec::len).sum();
    let mut payload = Vec::with_capacity(total);
    for item in items {
        payload.extend_from_slice(&item);
    }
    encode_tlv(0x31, &payload)
}

fn encode_integer_u64(val: u64) -> Vec<u8> {
    if val == 0 {
        return vec![0x02, 0x01, 0x00];
    }
    let bytes = val.to_be_bytes();
    let first_nz = bytes.iter().position(|&b| b != 0).unwrap_or(7);
    let slice = &bytes[first_nz..];
    let mut payload = Vec::with_capacity(slice.len() + 1);
    if slice[0] & 0x80 != 0 {
        payload.push(0x00);
    }
    payload.extend_from_slice(slice);
    encode_tlv(0x02, &payload)
}

fn encode_bit_string(bytes: &[u8]) -> Vec<u8> {
    let mut payload = Vec::with_capacity(1 + bytes.len());
    payload.push(0x00); // 0 unused bits
    payload.extend_from_slice(bytes);
    encode_tlv(0x03, &payload)
}

fn alg_id_sha256_with_null() -> Result<Vec<u8>> {
    let oid = oid_der(OID_SHA256)?;
    let null = Null.to_der().map_err(|e| SignError::Crypto(e.to_string()))?;
    Ok(encode_sequence(&[&oid, &null]))
}

fn alg_id_ecdsa_sha256_no_params() -> Result<Vec<u8>> {
    let oid = oid_der(OID_ECDSA_WITH_SHA256)?;
    Ok(encode_sequence(&[&oid]))
}

fn encode_subject_rdn(attr_oid: &str, value: &str, force_printable: bool) -> Result<Vec<u8>> {
    let oid = oid_der(attr_oid)?;
    let val_der = if force_printable {
        PrintableString::new(value)
            .map_err(|e| SignError::Crypto(format!("invalid PrintableString '{value}': {e}")))?
            .to_der()
            .map_err(|e| SignError::Crypto(e.to_string()))?
    } else {
        Utf8StringRef::new(value)
            .map_err(|e| SignError::Crypto(format!("invalid UTF8String '{value}': {e}")))?
            .to_der()
            .map_err(|e| SignError::Crypto(e.to_string()))?
    };
    let atv = encode_sequence(&[&oid, &val_der]);
    Ok(encode_tlv(0x31, &atv))
}

fn build_subject_name_der(subject: &str) -> Result<Vec<u8>> {
    let mut rdns = Vec::new();
    for part in subject.split(',') {
        let trimmed = part.trim();
        if trimmed.is_empty() {
            continue;
        }
        let (key, value) = trimmed
            .split_once('=')
            .ok_or_else(|| SignError::Crypto(format!("invalid subject component '{trimmed}'")))?;
        let key = key.trim().to_ascii_uppercase();
        let value = value.trim();
        let (oid, printable) = match key.as_str() {
            "C" => ("2.5.4.6", true),
            "ST" | "S" => ("2.5.4.8", false),
            "L" => ("2.5.4.7", false),
            "O" => ("2.5.4.10", false),
            "OU" => ("2.5.4.11", false),
            "CN" => ("2.5.4.3", false),
            "EMAIL" | "E" => {
                let oid = oid_der("1.2.840.113549.1.9.1")?;
                let val_der = Ia5String::new(value)
                    .map_err(|e| SignError::Crypto(e.to_string()))?
                    .to_der()
                    .map_err(|e| SignError::Crypto(e.to_string()))?;
                let atv = encode_sequence(&[&oid, &val_der]);
                rdns.push(encode_tlv(0x31, &atv));
                continue;
            }
            _ => {
                return Err(SignError::Crypto(format!("unsupported subject RDN key '{key}'")));
            }
        };
        rdns.push(encode_subject_rdn(oid, value, printable)?);
    }
    if rdns.is_empty() {
        return Err(SignError::Crypto("subject must not be empty".into()));
    }
    let refs: Vec<&[u8]> = rdns.iter().map(Vec::as_slice).collect();
    Ok(encode_sequence(&refs))
}

/// Generates an ECDSA P-256 private key (PKCS#8 PEM) and a PKCS#10 CSR (PEM).
pub fn generate_p256_key_and_csr(subject: &str) -> Result<(String, String)> {
    let secret = SecretKey::random(&mut OsRng);
    let key_pem = secret
        .to_pkcs8_pem(LineEnding::LF)
        .map_err(|e| SignError::Crypto(format!("encode PKCS#8 PEM: {e}")))?
        .to_string();

    let signing_key = SigningKey::from(&secret);
    let spki_der = secret
        .public_key()
        .to_public_key_der()
        .map_err(|e| SignError::Crypto(format!("encode SubjectPublicKeyInfo: {e}")))?;

    let version = encode_integer_u64(0);
    let subject_der = build_subject_name_der(subject)?;
    let attrs = encode_tlv(0xA0, &[]);
    let cert_req_info = encode_sequence(&[&version, &subject_der, spki_der.as_bytes(), &attrs]);

    let sig: DerSignature = signing_key.sign(&cert_req_info);
    let sig_alg = alg_id_ecdsa_sha256_no_params()?;
    let sig_bits = encode_bit_string(sig.as_bytes());
    let csr_der = encode_sequence(&[&cert_req_info, &sig_alg, &sig_bits]);
    let csr_pem = der::pem::encode_string("CERTIFICATE REQUEST", LineEnding::LF, &csr_der)
        .map_err(|e| SignError::Crypto(format!("encode CSR PEM: {e}")))?;
    Ok((key_pem, csr_pem))
}

/// Loads an ECDSA P-256 signing key from PKCS#8 or SEC1 PEM.
pub fn load_private_key_pem(pem: &str) -> Result<SigningKey> {
    if let Ok(sk) = SecretKey::from_pkcs8_pem(pem) {
        return Ok(SigningKey::from(&sk));
    }
    let sk = SecretKey::from_sec1_pem(pem)
        .map_err(|e| SignError::Crypto(format!("parse P-256 private key PEM: {e}")))?;
    Ok(SigningKey::from(&sk))
}

fn parse_certs_from_der_slice(bytes: &[u8]) -> Result<Vec<Certificate>> {
    // Handle raw DER cert, DER PKCS#7 CertsOnly/SignedData, or concatenated certs if needed.
    if let Ok(cert) = Certificate::from_der(bytes) {
        return Ok(vec![cert]);
    }
    Err(SignError::Crypto("expected PEM CERTIFICATE blocks or DER X.509 certificate".into()))
}

/// Parses one or more X.509 certificates from PEM (or single DER) and sorts the chain leaf-first.
pub fn load_cert_chain_pem(pem: &str) -> Result<Vec<Certificate>> {
    let mut certs = Vec::new();
    let pem_trimmed = pem.trim();
    if !pem_trimmed.contains("-----BEGIN ") {
        return parse_certs_from_der_slice(pem.as_bytes());
    }
    let mut rest = pem_trimmed;
    while let Some(begin) = rest.find("-----BEGIN CERTIFICATE-----") {
        let after_begin = &rest[begin..];
        let end_marker = "-----END CERTIFICATE-----";
        let Some(end_rel) = after_begin.find(end_marker) else {
            return Err(SignError::Crypto("unterminated CERTIFICATE PEM block".into()));
        };
        let block = &after_begin[..end_rel + end_marker.len()];
        let cert = Certificate::from_pem(block)
            .map_err(|e| SignError::Crypto(format!("parse X.509 PEM cert: {e}")))?;
        certs.push(cert);
        rest = &after_begin[end_rel + end_marker.len()..];
    }
    if certs.is_empty() {
        return Err(SignError::Crypto("no CERTIFICATE blocks found in PEM".into()));
    }
    Ok(sort_cert_chain_leaf_first(certs))
}

fn sort_cert_chain_leaf_first(certs: Vec<Certificate>) -> Vec<Certificate> {
    if certs.len() <= 1 {
        return certs;
    }
    // Leaf is the cert whose subject is not the issuer of any other cert in the chain
    // (or falls back to the first non-self-signed cert).
    let leaf_idx = certs
        .iter()
        .position(|c| {
            c.tbs_certificate.subject != c.tbs_certificate.issuer
                && !certs
                    .iter()
                    .any(|other| other.tbs_certificate.issuer == c.tbs_certificate.subject)
        })
        .or_else(|| certs.iter().position(|c| c.tbs_certificate.subject != c.tbs_certificate.issuer))
        .unwrap_or(0);

    let mut remaining = certs;
    let mut ordered = vec![remaining.remove(leaf_idx)];
    while !remaining.is_empty() {
        let wanted_subject = &ordered.last().unwrap().tbs_certificate.issuer;
        if let Some(pos) = remaining.iter().position(|c| &c.tbs_certificate.subject == wanted_subject) {
            ordered.push(remaining.remove(pos));
        } else {
            ordered.extend(remaining);
            break;
        }
    }
    ordered
}

/// Extracts the UTF-8 provision profile JSON from either raw JSON or a DER/PEM PKCS#7 `.p7b`.
pub fn extract_profile_json(p7b_or_json: &[u8]) -> Result<String> {
    let trimmed = trim_ascii_whitespace(p7b_or_json);
    if trimmed.starts_with(b"{") {
        return String::from_utf8(trimmed.to_vec())
            .map_err(|e| SignError::Profile(format!("profile JSON is not UTF-8: {e}")));
    }

    if let Some(json_bytes) = extract_pkcs7_encap_content(trimmed) {
        return String::from_utf8(json_bytes)
            .map_err(|e| SignError::Profile(format!("PKCS#7 profile content is not UTF-8: {e}")));
    }

    // Fallback scan for JSON object inside DER envelope (matching HDAssistant / hapinspect).
    if let Some(start) = p7b_or_json.iter().position(|&b| b == b'{') {
        if let Some(end) = find_matching_json_end(&p7b_or_json[start..]) {
            let candidate = &p7b_or_json[start..start + end];
            if serde_json::from_slice::<serde_json::Value>(candidate).is_ok() {
                return String::from_utf8(candidate.to_vec())
                    .map_err(|e| SignError::Profile(format!("profile JSON is not UTF-8: {e}")));
            }
        }
    }

    Err(SignError::Profile("could not extract JSON from profile bytes".into()))
}

fn trim_ascii_whitespace(mut bytes: &[u8]) -> &[u8] {
    while let Some((&first, rest)) = bytes.split_first() {
        if first.is_ascii_whitespace() {
            bytes = rest;
        } else {
            break;
        }
    }
    while let Some((&last, rest)) = bytes.split_last() {
        if last.is_ascii_whitespace() {
            bytes = rest;
        } else {
            break;
        }
    }
    bytes
}

fn find_matching_json_end(slice: &[u8]) -> Option<usize> {
    let mut depth = 0usize;
    let mut in_string = false;
    let mut escape = false;
    for (i, &b) in slice.iter().enumerate() {
        if in_string {
            if escape {
                escape = false;
            } else if b == b'\\' {
                escape = true;
            } else if b == b'"' {
                in_string = false;
            }
        } else if b == b'"' {
            in_string = true;
        } else if b == b'{' {
            depth += 1;
        } else if b == b'}' {
            depth = depth.checked_sub(1)?;
            if depth == 0 {
                return Some(i + 1);
            }
        }
    }
    None
}

fn extract_pkcs7_encap_content(der_bytes: &[u8]) -> Option<Vec<u8>> {
    // Walk ContentInfo -> [0] SignedData -> encapContentInfo -> [0] OCTET STRING.
    let mut r = SliceReader::new(der_bytes).ok()?;
    let content_info = r.decode::<Any>().ok()?;
    if content_info.tag() != Tag::Sequence {
        return None;
    }
    let mut ci = SliceReader::new(content_info.value()).ok()?;
    let oid: ObjectIdentifier = ci.decode().ok()?;
    if oid != ObjectIdentifier::new_unwrap(OID_PKCS7_SIGNED_DATA) {
        return None;
    }
    let explicit_sd: Any = ci.decode().ok()?;
    if !matches!(explicit_sd.tag(), Tag::ContextSpecific { .. }) {
        return None;
    }
    let signed_data: Any = SliceReader::new(explicit_sd.value()).ok()?.decode().ok()?;
    if signed_data.tag() != Tag::Sequence {
        return None;
    }
    let mut sd = SliceReader::new(signed_data.value()).ok()?;
    let _version: u32 = sd.decode().ok()?;
    let _digest_algs: Any = sd.decode().ok()?;
    let encap: Any = sd.decode().ok()?;
    if encap.tag() != Tag::Sequence {
        return None;
    }
    let mut eci = SliceReader::new(encap.value()).ok()?;
    let _ec_type: ObjectIdentifier = eci.decode().ok()?;
    if eci.is_finished() {
        return None;
    }
    let explicit_content: Any = eci.decode().ok()?;
    let octet: OctetString = SliceReader::new(explicit_content.value()).ok()?.decode().ok()?;
    Some(octet.as_bytes().to_vec())
}

/// Parses structured fields from an extracted HarmonyOS profile JSON document.
pub fn parse_profile_info(json: &str) -> Result<ProfileInfo> {
    let raw: RawProfile =
        serde_json::from_str(json).map_err(|e| SignError::Profile(format!("parse profile JSON: {e}")))?;
    Ok(ProfileInfo {
        profile_type: raw.profile_type.unwrap_or_default(),
        bundle_name: raw.bundle_info.as_ref().and_then(|b| b.bundle_name.clone()).unwrap_or_default(),
        app_identifier: raw.bundle_info.as_ref().and_then(|b| b.app_identifier.clone()).unwrap_or_default(),
        allowed_acls: raw.acls.and_then(|a| a.allowed_acls).unwrap_or_default(),
        device_ids: raw.debug_info.and_then(|d| d.device_ids).unwrap_or_default(),
        not_before: raw.validity.as_ref().and_then(|v| v.not_before),
        not_after: raw.validity.as_ref().and_then(|v| v.not_after),
    })
}

/// Returns the CodeSign `ownerID` matching OpenHarmony `HapUtils::GetAppIdentifier`.
pub fn owner_id_for_profile(info: &ProfileInfo) -> Option<String> {
    match info.profile_type.as_str() {
        "debug" => Some(HAP_DEBUG_OWNER_ID.to_string()),
        "release" => {
            if info.app_identifier.is_empty() {
                None
            } else {
                Some(info.app_identifier.clone())
            }
        }
        _ => None,
    }
}

/// Builds a DER-encoded CMS / PKCS#7 `ContentInfo(SignedData)` compatible with
/// HarmonyOS HAP v3 (`attached`) and CodeSign (`detached` with optional `ownerID`).
pub fn build_cms_signed_data(
    content: &[u8],
    signing_key: &SigningKey,
    cert_chain: &[Certificate],
    detached: bool,
    owner_id: Option<&str>,
) -> Result<Vec<u8>> {
    if cert_chain.is_empty() {
        return Err(SignError::Crypto("certificate chain must not be empty".into()));
    }
    let leaf = &cert_chain[0];
    let sha256_alg = alg_id_sha256_with_null()?;
    let digest_algs_set = encode_tlv(0x31, &sha256_alg);

    // encapContentInfo
    let data_oid = oid_der(OID_PKCS7_DATA)?;
    let encap_content_info = if detached {
        encode_sequence(&[&data_oid])
    } else {
        let content_octet = encode_tlv(0x04, content);
        let explicit0 = encode_tlv(0xA0, &content_octet);
        encode_sequence(&[&data_oid, &explicit0])
    };

    // certificates [0] IMPLICIT CertificateSet (DER certs)
    let mut cert_ders = Vec::with_capacity(cert_chain.len());
    for cert in cert_chain {
        cert_ders.push(cert.to_der().map_err(|e| SignError::Crypto(format!("encode cert DER: {e}")))?);
    }
    let cert_concat: Vec<u8> = cert_ders.concat();
    let certificates_tag = encode_tlv(0xA0, &cert_concat);

    // SignerIdentifier: IssuerAndSerialNumber from leaf certificate
    let issuer_der = leaf
        .tbs_certificate
        .issuer
        .to_der()
        .map_err(|e| SignError::Crypto(format!("encode issuer DER: {e}")))?;
    let serial_der = leaf
        .tbs_certificate
        .serial_number
        .to_der()
        .map_err(|e| SignError::Crypto(format!("encode serial DER: {e}")))?;
    let sid = encode_sequence(&[&issuer_der, &serial_der]);

    // signedAttrs (must be sorted in ascending DER byte order!)
    let content_type_attr = encode_sequence(&[
        &oid_der(OID_CONTENT_TYPE)?,
        &encode_tlv(0x31, &data_oid),
    ]);
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    let utc_time = UtcTime::from_unix_duration(now)
        .map_err(|e| SignError::Crypto(format!("UtcTime: {e}")))?
        .to_der()
        .map_err(|e| SignError::Crypto(e.to_string()))?;
    let signing_time_attr = encode_sequence(&[
        &oid_der(OID_SIGNING_TIME)?,
        &encode_tlv(0x31, &utc_time),
    ]);
    let content_hash = Sha256::digest(content);
    let digest_octet = encode_tlv(0x04, &content_hash);
    let message_digest_attr = encode_sequence(&[
        &oid_der(OID_MESSAGE_DIGEST)?,
        &encode_tlv(0x31, &digest_octet),
    ]);

    let mut signed_attr_items = vec![content_type_attr, signing_time_attr, message_digest_attr];
    if let Some(id) = owner_id.filter(|s| !s.is_empty()) {
        let id_der = Utf8StringRef::new(id)
            .map_err(|e| SignError::Crypto(format!("ownerID UTF8String: {e}")))?
            .to_der()
            .map_err(|e| SignError::Crypto(e.to_string()))?;
        let owner_attr = encode_sequence(&[
            &oid_der(OID_OWNER_ID)?,
            &encode_tlv(0x31, &id_der),
        ]);
        signed_attr_items.push(owner_attr);
    }

    // Sort signedAttrs lexicographically by DER encoding; sign with outer SET tag (0x31),
    // serialize inside SignerInfo with implicit context tag [0] (0xA0).
    let signed_attrs_for_sig = encode_set_sorted(signed_attr_items.clone());
    let signature: DerSignature = signing_key.sign(&signed_attrs_for_sig);
    signed_attr_items.sort();
    let signed_attrs_payload: Vec<u8> = signed_attr_items.concat();
    let signed_attrs_tag = encode_tlv(0xA0, &signed_attrs_payload);

    let signer_version = encode_integer_u64(1);
    let sig_alg = alg_id_ecdsa_sha256_no_params()?;
    let sig_octet = encode_tlv(0x04, signature.as_bytes());
    let signer_info = encode_sequence(&[
        &signer_version,
        &sid,
        &sha256_alg,
        &signed_attrs_tag,
        &sig_alg,
        &sig_octet,
    ]);
    let signer_infos = encode_tlv(0x31, &signer_info);

    let sd_version = encode_integer_u64(1);
    let signed_data = encode_sequence(&[
        &sd_version,
        &digest_algs_set,
        &encap_content_info,
        &certificates_tag,
        &signer_infos,
    ]);

    let sd_oid = oid_der(OID_PKCS7_SIGNED_DATA)?;
    let explicit_sd = encode_tlv(0xA0, &signed_data);
    Ok(encode_sequence(&[&sd_oid, &explicit_sd]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keygen_and_csr_roundtrip() {
        let (key_pem, csr_pem) = generate_p256_key_and_csr("C=CN,O=HDA,OU=Debug,CN=Test").unwrap();
        assert!(key_pem.contains("BEGIN PRIVATE KEY"));
        assert!(csr_pem.contains("BEGIN CERTIFICATE REQUEST"));
        let _sk = load_private_key_pem(&key_pem).unwrap();
    }

    #[test]
    fn profile_json_extract_and_parse() {
        let sample = br#"{"version-name":"1.0.0","type":"debug","validity":{"not-before":1700000000,"not-after":1800000000},"bundle-info":{"bundle-name":"ai.storyteller.craftlauncher"},"debug-info":{"device-ids":["abc"]},"acls":{"allowed-acls":["ohos.permission.ALLOW_USE_BM"]}}"#;
        let json = extract_profile_json(sample).unwrap();
        let info = parse_profile_info(&json).unwrap();
        assert_eq!(info.bundle_name, "ai.storyteller.craftlauncher");
        assert_eq!(info.allowed_acls, vec!["ohos.permission.ALLOW_USE_BM"]);
        assert_eq!(owner_id_for_profile(&info).as_deref(), Some("DEBUG_LIB_ID"));
    }
}
