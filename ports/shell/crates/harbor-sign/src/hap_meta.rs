//! Extracts `module.json` metadata (`bundleName`, `versionName`, permissions, and auto-ACL list)
//! from an unsigned or signed HarmonyOS HAP archive.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::zip_align::read_zip_entry;
use crate::{Result, SignError};

/// Restricted (ACL) permissions accepted by the AGC IDE test-provision API (`/ide/test/provision/add`).
pub const AUTO_ACL_PERMISSIONS: &[&str] = &[
    "ohos.permission.ACCESS_DDK_DRIVERS",
    "ohos.permission.ACCESS_DDK_HID",
    "ohos.permission.ACCESS_DDK_SCSI_PERIPHERAL",
    "ohos.permission.ACCESS_DDK_USB",
    "ohos.permission.ACCESS_DDK_USB_SERIAL",
    "ohos.permission.ACCESS_DIGITAL_IDENTITY",
    "ohos.permission.ACCESS_DISK_PHY_INFO",
    "ohos.permission.ACCESS_DLP_SERVICE",
    "ohos.permission.ACCESS_FIDO2_ONLINEAUTH",
    "ohos.permission.ACCESS_GAME_BUDDY_SERVICE",
    "ohos.permission.ACCESS_NET_TRACE_INFO",
    "ohos.permission.ACCESS_SE_KEY",
    "ohos.permission.ACCESS_USER_FULL_DISK",
    "ohos.permission.ACCESS_VIRTUAL_SCREEN",
    "ohos.permission.ALLOW_ACCESSORY_ACCESS",
    "ohos.permission.ALLOW_EXTERNAL_NATIVE_CODE",
    "ohos.permission.ALLOW_USE_BM",
    "ohos.permission.AUTO_RESTORE_MAIN_WINDOW",
    "ohos.permission.CAPTURE_PLAYBACK_DOWNLINK",
    "ohos.permission.CHECK_CALL_LOG",
    "ohos.permission.CONTROL_DEVICE",
    "ohos.permission.CRYPTO_EXTENSION_REGISTER",
    "ohos.permission.CUSTOMIZE_SAVE_BUTTON",
    "ohos.permission.CUSTOM_SANDBOX",
    "ohos.permission.CUSTOM_SCREEN_RECORDING",
    "ohos.permission.DETECT_DEVICE",
    "ohos.permission.DLP_GET_HIDE_STATUS",
    "ohos.permission.FILE_ACCESS_PERSIST",
    "ohos.permission.FLOAT_VIEW",
    "ohos.permission.GET_ABILITY_INFO",
    "ohos.permission.GET_CALL_TRANSFER_INFO",
    "ohos.permission.GET_ETHERNET_LOCAL_MAC",
    "ohos.permission.GET_IP_MAC_INFO",
    "ohos.permission.GET_NETWORK_STATS",
    "ohos.permission.GET_WIFI_LOCAL_MAC",
    "ohos.permission.GET_WIFI_PEERS_MAC",
    "ohos.permission.HOOK_KEY_EVENT",
    "ohos.permission.INPUT_DEVICE_CONFIGURATOR",
    "ohos.permission.INPUT_MONITORING",
    "ohos.permission.INTERCEPT_INPUT_EVENT",
    "ohos.permission.KEEP_BACKGROUND_RUNNING_SPECIAL_SCENARIO",
    "ohos.permission.KEEP_BACKGROUND_RUNNING_SYSTEM",
    "ohos.permission.KNOCK_COLLABORATION",
    "ohos.permission.LINKTURBO",
    "ohos.permission.MANAGE_APN_SETTING",
    "ohos.permission.MANAGE_BLUETOOTH_ADVERTISER_NAME",
    "ohos.permission.MANAGE_CALL_FOR_DEVICES",
    "ohos.permission.MANAGE_MEDIA_RESOURCES_FOR_PUBLIC",
    "ohos.permission.MANAGE_PASTEBOARD_APP_SHARE_OPTION",
    "ohos.permission.MANAGE_RECENT_SNAPSHOT",
    "ohos.permission.MANAGE_SANDBOX_BUNDLE",
    "ohos.permission.MANAGE_SCREEN_TIME_GUARD",
    "ohos.permission.MANAGE_SKILL",
    "ohos.permission.MANAGE_UDMF_APP_SHARE_OPTION",
    "ohos.permission.PERSISTENT_BLUETOOTH_PEERS_MAC",
    "ohos.permission.PERSONAL_MANAGE_RESTRICTIONS",
    "ohos.permission.PRELOAD_FILE",
    "ohos.permission.PRINTER_DRIVER",
    "ohos.permission.READ_AUDIO",
    "ohos.permission.READ_CONTACTS",
    "ohos.permission.READ_IMAGEVIDEO",
    "ohos.permission.READ_LOCAL_DEVICE_NAME",
    "ohos.permission.READ_PASTEBOARD",
    "ohos.permission.READ_WHOLE_CALENDAR",
    "ohos.permission.READ_WRITE_DESKTOP_DIRECTORY",
    "ohos.permission.READ_WRITE_USB_DEV",
    "ohos.permission.READ_WRITE_USER_FILE",
    "ohos.permission.REGISTER_OBJECTEDITOR_EXTENSION",
    "ohos.permission.SET_PAC_URL",
    "ohos.permission.SET_SYSTEMSHARE_APPLAUNCHTRUSTLIST",
    "ohos.permission.SET_TELEPHONY_ESIM_STATE_OPEN",
    "ohos.permission.SET_WINDOW_ALPHA",
    "ohos.permission.SET_WINDOW_TOUCH_AREAS",
    "ohos.permission.SHORT_TERM_WRITE_IMAGEVIDEO",
    "ohos.permission.START_PROVISIONING_MESSAGE",
    "ohos.permission.SUBSCRIBE_NOTIFICATION",
    "ohos.permission.SYSTEM_FLOAT_WINDOW",
    "ohos.permission.USE_FLOAT_BALL",
    "ohos.permission.USE_FRAUD_APP_PICKER",
    "ohos.permission.USE_FRAUD_CALL_LOG_PICKER",
    "ohos.permission.USE_FRAUD_MESSAGES_PICKER",
    "ohos.permission.WEB_NATIVE_MESSAGING",
    "ohos.permission.WRITE_AUDIO",
    "ohos.permission.WRITE_CONTACTS",
    "ohos.permission.WRITE_IMAGEVIDEO",
    "ohos.permission.WRITE_WHOLE_CALENDAR",
    "ohos.permission.atomicService.MANAGE_AGING",
    "ohos.permission.atomicService.MANAGE_STORAGE",
    "ohos.permission.kernel.ALLOW_EXECUTABLE_FORT_MEMORY",
    "ohos.permission.kernel.ALLOW_USE_JITFORT_INTERFACE",
    "ohos.permission.kernel.ALLOW_WRITABLE_CODE_MEMORY",
    "ohos.permission.kernel.AS_LDK_DRIVER",
    "ohos.permission.kernel.DISABLE_CODE_MEMORY_PROTECTION",
    "ohos.permission.kernel.DISABLE_GOTPLT_RO_PROTECTION",
    "ohos.permission.kernel.LOAD_INDEPENDENT_LIBRARY",
    "ohos.permission.kernel.SUPPORT_LOCAL_PLUGIN",
    "ohos.permission.kernel.SUPPORT_PLUGIN",
];

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HapMeta {
    pub bundle_name: String,
    pub version_name: String,
    pub permissions: Vec<String>,
    pub acl: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawModuleJson {
    app: Option<RawAppSection>,
    module: Option<RawModuleSection>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawAppSection {
    bundle_name: Option<String>,
    version_name: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawModuleSection {
    request_permissions: Option<Vec<RawPermission>>,
}

#[derive(Deserialize)]
struct RawPermission {
    name: Option<String>,
}

/// Extracts metadata from `module.json` inside `hap_bytes`.
pub fn extract_hap_meta(hap_bytes: &[u8]) -> Result<HapMeta> {
    let raw_json = read_zip_entry(hap_bytes, "module.json")?;
    let parsed: RawModuleJson = serde_json::from_slice(&raw_json)
        .map_err(|e| SignError::Profile(format!("parse module.json: {e}")))?;

    let app = parsed
        .app
        .ok_or_else(|| SignError::Profile("module.json missing app section".into()))?;
    let bundle_name = app.bundle_name.unwrap_or_default();
    if bundle_name.is_empty() {
        return Err(SignError::Profile("module.json missing app.bundleName".into()));
    }
    let version_name = app.version_name.unwrap_or_default();

    let mut permissions = Vec::new();
    let mut seen_perms = BTreeSet::new();
    let mut acl_set = BTreeSet::new();
    if let Some(reqs) = parsed.module.and_then(|m| m.request_permissions) {
        for req in reqs {
            if let Some(name) = req.name.filter(|s| !s.is_empty()) {
                if seen_perms.insert(name.clone()) {
                    permissions.push(name.clone());
                }
                if AUTO_ACL_PERMISSIONS.contains(&name.as_str()) {
                    acl_set.insert(name);
                }
            }
        }
    }

    Ok(HapMeta {
        bundle_name,
        version_name,
        permissions,
        acl: acl_set.into_iter().collect(),
    })
}

/// Reads a HAP from disk and extracts its `module.json` metadata.
pub fn extract_hap_meta_file(path: &Path) -> Result<HapMeta> {
    let bytes = fs::read(path)?;
    extract_hap_meta(&bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::Compression;
    use flate2::write::DeflateEncoder;
    use std::io::Write;

    fn make_single_entry_zip(name: &str, method: u16, data: &[u8]) -> Vec<u8> {
        let comp = if method == 0 {
            data.to_vec()
        } else {
            let mut enc = DeflateEncoder::new(Vec::new(), Compression::default());
            enc.write_all(data).unwrap();
            enc.finish().unwrap()
        };
        let nb = name.as_bytes();
        let mut lfh = Vec::new();
        lfh.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        lfh.extend_from_slice(&20u16.to_le_bytes());
        lfh.extend_from_slice(&0u16.to_le_bytes());
        lfh.extend_from_slice(&method.to_le_bytes());
        lfh.extend_from_slice(&0u16.to_le_bytes());
        lfh.extend_from_slice(&0u16.to_le_bytes());
        lfh.extend_from_slice(&0u32.to_le_bytes());
        lfh.extend_from_slice(&(comp.len() as u32).to_le_bytes());
        lfh.extend_from_slice(&(data.len() as u32).to_le_bytes());
        lfh.extend_from_slice(&(nb.len() as u16).to_le_bytes());
        lfh.extend_from_slice(&0u16.to_le_bytes());
        lfh.extend_from_slice(nb);
        lfh.extend_from_slice(&comp);

        let cd_off = lfh.len() as u32;
        let mut cd = Vec::new();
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
        cd.extend_from_slice(&0u32.to_le_bytes());
        cd.extend_from_slice(nb);

        let mut eocd = Vec::new();
        eocd.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
        eocd.extend_from_slice(&0u16.to_le_bytes());
        eocd.extend_from_slice(&0u16.to_le_bytes());
        eocd.extend_from_slice(&1u16.to_le_bytes());
        eocd.extend_from_slice(&1u16.to_le_bytes());
        eocd.extend_from_slice(&(cd.len() as u32).to_le_bytes());
        eocd.extend_from_slice(&cd_off.to_le_bytes());
        eocd.extend_from_slice(&0u16.to_le_bytes());

        [lfh, cd, eocd].concat()
    }

    #[test]
    fn extracts_meta_and_filters_auto_acl_permissions() {
        let module_json = br#"{
            "app": { "bundleName": "ai.storyteller.craftlauncher", "versionName": "0.19.2" },
            "module": {
                "requestPermissions": [
                    { "name": "ohos.permission.INTERNET" },
                    { "name": "ohos.permission.GET_ABILITY_INFO" },
                    { "name": "ohos.permission.ALLOW_USE_BM" },
                    { "name": "ohos.permission.CUSTOM_SANDBOX" },
                    { "name": "ohos.permission.READ_WRITE_USER_FILE" },
                    { "name": "ohos.permission.ALLOW_USE_BM" },
                    { "name": "ohos.permission.GET_BUNDLE_INFO_PRIVILEGED" }
                ]
            }
        }"#;
        let zip = make_single_entry_zip("module.json", 8, module_json);
        let meta = extract_hap_meta(&zip).unwrap();
        assert_eq!(meta.bundle_name, "ai.storyteller.craftlauncher");
        assert_eq!(meta.version_name, "0.19.2");
        assert_eq!(meta.permissions.len(), 6);
        assert_eq!(
            meta.acl,
            vec![
                "ohos.permission.ALLOW_USE_BM",
                "ohos.permission.CUSTOM_SANDBOX",
                "ohos.permission.GET_ABILITY_INFO",
                "ohos.permission.READ_WRITE_USER_FILE",
            ]
        );
    }
}
