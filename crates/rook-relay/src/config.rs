//! Loading the relay's devices from a file: `[{"tokenHash", "id", "userId", "name"}]`, where
//! `tokenHash` is the lowercase hex SHA-256 of the device token. This is the development store;
//! the Postgres store replaces it in the schema PR. Tokens themselves never appear in the file.

use serde::Deserialize;

use crate::auth::{Device, MemoryDevices};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Entry {
    token_hash: String,
    id: String,
    user_id: String,
    name: String,
}

#[derive(thiserror::Error, Debug)]
pub enum ConfigError {
    #[error("devices file: {0}")]
    Parse(String),
}

/// Load devices into `store`; returns how many.
pub fn load_devices(json: &str, store: &MemoryDevices) -> Result<usize, ConfigError> {
    let entries: Vec<Entry> =
        serde_json::from_str(json).map_err(|e| ConfigError::Parse(e.to_string()))?;
    for e in &entries {
        let hex = e.token_hash.len() == 64 && e.token_hash.bytes().all(|b| b.is_ascii_hexdigit());
        if !hex || e.id.is_empty() || e.user_id.is_empty() {
            return Err(ConfigError::Parse(format!(
                "device {:?} needs a 64-digit hex tokenHash, an id and a userId",
                e.id
            )));
        }
    }
    let n = entries.len();
    for e in entries {
        store.add_hashed(
            e.token_hash.to_ascii_lowercase(),
            Device {
                id: e.id,
                user_id: e.user_id,
                name: e.name,
            },
        );
    }
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::{DeviceStore, token_hash};

    #[tokio::test]
    async fn loads_devices_by_token_hash() {
        let store = MemoryDevices::default();
        let json = format!(
            r#"[{{"tokenHash":"{}","id":"mac","userId":"u1","name":"Mac"}}]"#,
            token_hash("rkd_secret")
        );
        assert_eq!(load_devices(&json, &store).unwrap(), 1);
        let found = store.find(&token_hash("rkd_secret")).await.unwrap();
        assert_eq!(found.unwrap().id, "mac");
        assert!(
            store
                .find(&token_hash("rkd_other"))
                .await
                .unwrap()
                .is_none()
        );
    }

    #[tokio::test]
    async fn rejects_bad_files_without_loading_anything() {
        let store = MemoryDevices::default();
        for bad in [
            "not json",
            r#"[{"tokenHash":"abc","id":"m","userId":"u","name":"n"}]"#,
            r#"[{"tokenHash":"rkd_secret","id":"m","userId":"u","name":"n"}]"#,
            r#"[{"tokenHash":"","id":"","userId":"","name":""}]"#,
            r#"[{"tokenHash":"00","id":"m","userId":"u","name":"n","extra":1}]"#,
        ] {
            assert!(load_devices(bad, &store).is_err(), "{bad}");
        }
        assert!(store.find(&"0".repeat(64)).await.unwrap().is_none());
    }
}
