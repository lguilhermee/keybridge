//! Persists phone remote control settings, paired controllers, and enrolled targets.
use serde::{Deserialize, Serialize};
use sqlx::Row;

use crate::{Error, Result};

use super::{now_ms, Store};

const REMOTE_SETTINGS_KEY: &str = "remote_control";
pub const DEFAULT_REMOTE_PORT: u16 = 8789;

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct RemoteSettings {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_remote_port")]
    pub port: u16,
    #[serde(default)]
    pub custom_public_url: Option<String>,
    #[serde(default = "default_true")]
    pub auto_approve_qr_pairing: bool,
    #[serde(default = "default_true")]
    pub local_relay_mode: bool,
}

fn default_remote_port() -> u16 {
    DEFAULT_REMOTE_PORT
}

fn default_true() -> bool {
    true
}

impl Default for RemoteSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            port: DEFAULT_REMOTE_PORT,
            custom_public_url: None,
            auto_approve_qr_pairing: true,
            local_relay_mode: true,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteControllerRecord {
    pub controller_id: String,
    pub label: String,
    pub token_hash: String,
    pub verification_code: String,
    pub status: String,
    pub paired_target_ids: Vec<String>,
    pub created_at_ms: i64,
    pub last_used_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteTargetRecord {
    pub target_id: String,
    pub display_name: String,
    pub agent_host_version: String,
    pub public_key_jwk: Option<String>,
    pub enrollment_generation: i32,
    pub registration_state: String,
    pub updated_at_ms: i64,
}

impl Store {
    pub async fn remote_settings(&self) -> Result<RemoteSettings> {
        let value = sqlx::query_scalar::<_, String>(
            "SELECT value_json FROM service_settings WHERE setting_key = ?",
        )
        .bind(REMOTE_SETTINGS_KEY)
        .fetch_optional(&self.pool)
        .await?;
        value
            .map(|value| serde_json::from_str(&value).map_err(Into::into))
            .unwrap_or_else(|| Ok(RemoteSettings::default()))
    }

    pub async fn set_remote_settings(
        &self,
        mut settings: RemoteSettings,
    ) -> Result<RemoteSettings> {
        if settings.port == 0 {
            return Err(Error::Config(
                "remote control port must be between 1 and 65535".into(),
            ));
        }
        settings.custom_public_url = settings
            .custom_public_url
            .map(|url| url.trim().trim_end_matches('/').to_owned())
            .filter(|url| !url.is_empty());
        if let Some(ref url) = settings.custom_public_url {
            let parsed = url::Url::parse(url)
                .map_err(|error| Error::Config(format!("invalid custom public URL: {error}")))?;
            if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
                return Err(Error::Config(
                    "custom public URL must use http or https with a valid host".into(),
                ));
            }
        }
        let value_json = serde_json::to_string(&settings)?;
        let _write = self.writes.lock().await;
        sqlx::query(
            "INSERT INTO service_settings(setting_key, value_json, updated_at_ms) VALUES (?, ?, ?) \
             ON CONFLICT(setting_key) DO UPDATE SET value_json = excluded.value_json, updated_at_ms = excluded.updated_at_ms",
        )
        .bind(REMOTE_SETTINGS_KEY)
        .bind(value_json)
        .bind(now_ms())
        .execute(&self.pool)
        .await?;
        Ok(settings)
    }

    pub async fn upsert_remote_controller(&self, record: &RemoteControllerRecord) -> Result<()> {
        let paired_json = serde_json::to_string(&record.paired_target_ids)?;
        let _write = self.writes.lock().await;
        sqlx::query(
            "INSERT INTO remote_controllers(\
                controller_id, label, token_hash, verification_code, status, \
                paired_target_ids_json, created_at_ms, last_used_at_ms\
             ) VALUES (?, ?, ?, ?, ?, ?, ?, ?) \
             ON CONFLICT(controller_id) DO UPDATE SET \
                label = excluded.label, \
                token_hash = excluded.token_hash, \
                verification_code = excluded.verification_code, \
                status = excluded.status, \
                paired_target_ids_json = excluded.paired_target_ids_json, \
                last_used_at_ms = excluded.last_used_at_ms",
        )
        .bind(&record.controller_id)
        .bind(&record.label)
        .bind(&record.token_hash)
        .bind(&record.verification_code)
        .bind(&record.status)
        .bind(&paired_json)
        .bind(record.created_at_ms)
        .bind(record.last_used_at_ms)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn list_remote_controllers(&self) -> Result<Vec<RemoteControllerRecord>> {
        let rows = sqlx::query(
            "SELECT controller_id, label, token_hash, verification_code, status, \
                    paired_target_ids_json, created_at_ms, last_used_at_ms \
             FROM remote_controllers \
             ORDER BY created_at_ms DESC",
        )
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter().map(decode_controller_row).collect()
    }

    pub async fn remote_controller_by_token_hash(
        &self,
        token_hash: &str,
    ) -> Result<Option<RemoteControllerRecord>> {
        let row = sqlx::query(
            "SELECT controller_id, label, token_hash, verification_code, status, \
                    paired_target_ids_json, created_at_ms, last_used_at_ms \
             FROM remote_controllers \
             WHERE token_hash = ? AND status = 'trusted'",
        )
        .bind(token_hash)
        .fetch_optional(&self.pool)
        .await?;
        row.map(decode_controller_row).transpose()
    }

    pub async fn touch_remote_controller(&self, controller_id: &str) -> Result<()> {
        let _write = self.writes.lock().await;
        sqlx::query("UPDATE remote_controllers SET last_used_at_ms = ? WHERE controller_id = ?")
            .bind(now_ms())
            .bind(controller_id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn revoke_remote_controller(&self, controller_id: &str) -> Result<bool> {
        let _write = self.writes.lock().await;
        let result = sqlx::query("DELETE FROM remote_controllers WHERE controller_id = ?")
            .bind(controller_id)
            .execute(&self.pool)
            .await?;
        Ok(result.rows_affected() > 0)
    }

    pub async fn unpair_remote_controller_target(
        &self,
        controller_id: &str,
        target_id: &str,
    ) -> Result<bool> {
        let _write = self.writes.lock().await;
        let row = sqlx::query(
            "SELECT controller_id, label, token_hash, verification_code, status, \
                    paired_target_ids_json, created_at_ms, last_used_at_ms \
             FROM remote_controllers WHERE controller_id = ?",
        )
        .bind(controller_id)
        .fetch_optional(&self.pool)
        .await?;
        let Some(row) = row else {
            return Ok(false);
        };
        let mut record = decode_controller_row(row)?;
        record.paired_target_ids.retain(|id| id != target_id);
        if record.paired_target_ids.is_empty() {
            sqlx::query("DELETE FROM remote_controllers WHERE controller_id = ?")
                .bind(controller_id)
                .execute(&self.pool)
                .await?;
        } else {
            let paired_json = serde_json::to_string(&record.paired_target_ids)?;
            sqlx::query(
                "UPDATE remote_controllers SET paired_target_ids_json = ? WHERE controller_id = ?",
            )
            .bind(&paired_json)
            .bind(controller_id)
            .execute(&self.pool)
            .await?;
        }
        Ok(true)
    }

    pub async fn upsert_remote_target(&self, record: &RemoteTargetRecord) -> Result<()> {
        let _write = self.writes.lock().await;
        sqlx::query(
            "INSERT INTO remote_targets(\
                target_id, display_name, agent_host_version, public_key_jwk, \
                enrollment_generation, registration_state, updated_at_ms\
             ) VALUES (?, ?, ?, ?, ?, ?, ?) \
             ON CONFLICT(target_id) DO UPDATE SET \
                display_name = excluded.display_name, \
                agent_host_version = excluded.agent_host_version, \
                public_key_jwk = COALESCE(excluded.public_key_jwk, remote_targets.public_key_jwk), \
                enrollment_generation = excluded.enrollment_generation, \
                registration_state = excluded.registration_state, \
                updated_at_ms = excluded.updated_at_ms",
        )
        .bind(&record.target_id)
        .bind(&record.display_name)
        .bind(&record.agent_host_version)
        .bind(&record.public_key_jwk)
        .bind(record.enrollment_generation)
        .bind(&record.registration_state)
        .bind(record.updated_at_ms)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn get_remote_target(&self, target_id: &str) -> Result<Option<RemoteTargetRecord>> {
        let row = sqlx::query(
            "SELECT target_id, display_name, agent_host_version, public_key_jwk, \
                    enrollment_generation, registration_state, updated_at_ms \
             FROM remote_targets WHERE target_id = ?",
        )
        .bind(target_id)
        .fetch_optional(&self.pool)
        .await?;
        row.map(decode_target_row).transpose()
    }

    pub async fn list_remote_targets(&self) -> Result<Vec<RemoteTargetRecord>> {
        let rows = sqlx::query(
            "SELECT target_id, display_name, agent_host_version, public_key_jwk, \
                    enrollment_generation, registration_state, updated_at_ms \
             FROM remote_targets ORDER BY updated_at_ms DESC",
        )
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter().map(decode_target_row).collect()
    }
}

fn decode_controller_row(row: sqlx::sqlite::SqliteRow) -> Result<RemoteControllerRecord> {
    let paired_json: String = row.try_get("paired_target_ids_json")?;
    let paired_target_ids: Vec<String> = serde_json::from_str(&paired_json).unwrap_or_default();
    Ok(RemoteControllerRecord {
        controller_id: row.try_get("controller_id")?,
        label: row.try_get("label")?,
        token_hash: row.try_get("token_hash")?,
        verification_code: row.try_get("verification_code")?,
        status: row.try_get("status")?,
        paired_target_ids,
        created_at_ms: row.try_get("created_at_ms")?,
        last_used_at_ms: row.try_get("last_used_at_ms")?,
    })
}

fn decode_target_row(row: sqlx::sqlite::SqliteRow) -> Result<RemoteTargetRecord> {
    Ok(RemoteTargetRecord {
        target_id: row.try_get("target_id")?,
        display_name: row.try_get("display_name")?,
        agent_host_version: row.try_get("agent_host_version")?,
        public_key_jwk: row.try_get("public_key_jwk")?,
        enrollment_generation: row.try_get("enrollment_generation")?,
        registration_state: row.try_get("registration_state")?,
        updated_at_ms: row.try_get("updated_at_ms")?,
    })
}
