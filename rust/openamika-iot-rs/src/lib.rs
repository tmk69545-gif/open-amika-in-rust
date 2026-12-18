//! OpenAmika smart-home IoT library (`servers/openamika-iot` + `IoT/patch_herdsman_windows.py`).

pub mod bridge;
pub mod disclaimer;
pub mod herdsman;

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use tempfile::tempdir;

    use crate::bridge::{Bridge, BridgeConfig, DeviceEntry};
    use crate::disclaimer::{IOT_DISCLAIMER_VERSION, refusal};
    use crate::herdsman::{PatchStatus, patch_herdsman};

    #[test]
    fn disclaimer_requires_exact_version() {
        let empty = HashMap::new();
        assert!(refusal(None, Some(&empty)).is_some());
        assert!(refusal(Some("2020-01-01"), Some(&empty)).is_some());
        assert!(refusal(Some(IOT_DISCLAIMER_VERSION), Some(&empty)).is_none());
    }

    #[test]
    fn device_fuzzy_resolution_handles_nicknames_and_notes() {
        let dir = tempdir().expect("tmp");
        let bridge = Bridge::new(BridgeConfig {
            broker_host: "127.0.0.1".into(),
            broker_port: 1883,
            base_topic: "zigbee2mqtt".into(),
            data_dir: dir.path().to_path_buf(),
        });
        bridge.upsert_device_for_test(
            "0x00158d",
            DeviceEntry {
                nickname: "Reading Lamp".into(),
                note: "corner of the room".into(),
                state: "OFF".into(),
                ..Default::default()
            },
        );
        assert_eq!(bridge.resolve("reading lamp").unwrap(), "0x00158d");
        assert_eq!(bridge.resolve("the corner light").unwrap(), "0x00158d");
        assert_eq!(bridge.resolve("readng lamp").unwrap(), "0x00158d");
    }

    #[test]
    fn herdsman_patcher_updates_once_idempotently() {
        let dir = tempdir().expect("tmp");
        let ash_dir = dir
            .path()
            .join("zigbee2mqtt/node_modules/.pnpm/zigbee-herdsman@1.0.0/node_modules/zigbee-herdsman/dist/adapter/ember/uart");
        std::fs::create_dir_all(&ash_dir).expect("mkdir");
        let ash = ash_dir.join("ash.js");
        std::fs::write(
            &ash,
            "const opts = {\n                xon: false,\n                xoff: false,\n            };\n",
        )
        .expect("write");

        let first = patch_herdsman(dir.path()).expect("patch");
        assert!(matches!(first.as_slice(), [PatchStatus::Patched(_)]));
        let second = patch_herdsman(dir.path()).expect("idempotent");
        assert!(matches!(
            second.as_slice(),
            [PatchStatus::AlreadyPatched(_)]
        ));
    }
}
