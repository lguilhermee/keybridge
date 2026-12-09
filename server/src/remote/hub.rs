//! Central in-memory registry for active Cursor desktop tunnels, multiplexed RPC calls,
//! pairing codes, pending controller challenges, and device authentication.
use std::{
    collections::{HashMap, HashSet},
    io::Read,
    net::{IpAddr, Ipv4Addr, UdpSocket},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
    time::Duration,
};

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use bytes::{BufMut, Bytes, BytesMut};
use flate2::read::GzDecoder;
use futures_util::StreamExt;
use hudsucker::{
    hyper::{header, header::HeaderValue, Request, Response, StatusCode},
    Body as HudsuckerBody,
};
use parking_lot::RwLock;
use prost::Message;
use serde::Serialize;
use sha2::{Digest, Sha256};
use tokio::sync::{mpsc, oneshot, Mutex};
use tokio_stream::wrappers::ReceiverStream;

use crate::{
    cursor::protocol::connect,
    provider::ProviderRegistry,
    remote::proto::{
        ControllerTrustStatus, PendingControllerApproval, RemoteAgentHostFrame,
        RemoteAgentHostFrameKind, RemoteAgentHostTunnelSettings, RemoteAgentHostWindowUpdate,
        TrustedController, METHOD_CANCEL_REQUEST, METHOD_CONTROLLER_CHALLENGES_CHANGED,
        METHOD_HEARTBEAT, METHOD_TUNNEL_SETTINGS, METHOD_WINDOW_UPDATE,
    },
    store::{RemoteControllerRecord, RemoteSettings, RemoteTargetRecord, Store},
    Error, Result,
};

const INITIAL_WINDOW_BYTES: u32 = 4 * 1024 * 1024;
const INITIAL_WINDOW_FRAMES: u32 = 256;
const PAIR_CODE_TTL_MS: i64 = 10 * 60 * 1000;
const UNARY_CALL_TIMEOUT: Duration = Duration::from_secs(45);

#[derive(Clone)]
pub struct RemoteHub {
    inner: Arc<HubInner>,
}

struct HubInner {
    store: Store,
    providers: Option<ProviderRegistry>,
    settings: RwLock<RemoteSettings>,
    automatic_registration_enabled: RwLock<bool>,
    tunnels: Mutex<HashMap<String, ActiveTunnel>>,
    pending_pair_codes: Mutex<HashMap<String, ActivePairCode>>,
    pending_challenges: Mutex<HashMap<String, PendingChallenge>>,
    next_generation: AtomicU64,
    next_call_id: AtomicU64,
}

struct ActiveTunnel {
    generation: u64,
    target_id: String,
    display_name: String,
    agent_host_version: String,
    connected_at_ms: i64,
    outbound: mpsc::Sender<Bytes>,
    pending_calls: Arc<Mutex<HashMap<String, PendingCall>>>,
}

enum PendingCall {
    Unary(oneshot::Sender<std::result::Result<Vec<u8>, String>>),
    Stream(mpsc::Sender<std::result::Result<Vec<u8>, String>>),
}

#[derive(Clone, Debug)]
struct ActivePairCode {
    code: String,
    expires_at_ms: i64,
}

#[derive(Clone, Debug)]
pub struct PendingChallenge {
    pub challenge_id: String,
    pub challenge: String,
    pub poll_token: String,
    pub label: String,
    pub thumbprint: String,
    pub verification_code: String,
    pub target_id: String,
    pub created_at_ms: i64,
    pub status: ChallengeState,
    pub issued_token: Option<String>,
    pub issued_device_id: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChallengeState {
    Pending,
    Trusted,
    Rejected,
}

#[derive(Clone, Debug, Serialize)]
pub struct PairingCodeInfo {
    pub code: String,
    pub expires_at_ms: i64,
    pub pair_url: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct RemoteTargetInfo {
    pub target_id: String,
    pub display_name: String,
    pub agent_host_version: String,
    pub online: bool,
    pub connected_at_ms: Option<i64>,
    pub enrollment_generation: i32,
}

#[derive(Clone, Debug, Serialize)]
pub struct RemoteDeviceInfo {
    pub id: String,
    pub label: String,
    pub verification_code: String,
    pub created_at_ms: i64,
    pub last_used_at_ms: i64,
    pub status: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct PairStartOutcome {
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub device_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub challenge_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub poll_token: Option<String>,
    pub verification_code: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct PairPollOutcome {
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub device_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
}

pub struct TunnelStreamGuard {
    hub: RemoteHub,
    target_id: String,
    call_id: String,
    cancelled: bool,
    pub rx: mpsc::Receiver<std::result::Result<Vec<u8>, String>>,
}

impl TunnelStreamGuard {
    pub fn mark_finished(&mut self) {
        self.cancelled = true;
    }
}

impl Drop for TunnelStreamGuard {
    fn drop(&mut self) {
        if !self.cancelled {
            let hub = self.hub.clone();
            let target_id = self.target_id.clone();
            let call_id = self.call_id.clone();
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                handle.spawn(async move {
                    hub.cancel_tunnel_call(&target_id, &call_id).await;
                });
            }
        }
    }
}

impl RemoteHub {
    pub fn new(store: Store, providers: Option<ProviderRegistry>) -> Self {
        Self {
            inner: Arc::new(HubInner {
                store,
                providers,
                settings: RwLock::new(RemoteSettings::default()),
                automatic_registration_enabled: RwLock::new(true),
                tunnels: Mutex::new(HashMap::new()),
                pending_pair_codes: Mutex::new(HashMap::new()),
                pending_challenges: Mutex::new(HashMap::new()),
                next_generation: AtomicU64::new(1),
                next_call_id: AtomicU64::new(1),
            }),
        }
    }

    pub async fn load_settings(&self) -> Result<RemoteSettings> {
        let settings = self.inner.store.remote_settings().await?;
        *self.inner.settings.write() = settings.clone();
        Ok(settings)
    }

    pub fn store(&self) -> &Store {
        &self.inner.store
    }

    pub fn providers(&self) -> Option<&ProviderRegistry> {
        self.inner.providers.as_ref()
    }

    pub fn cached_settings(&self) -> RemoteSettings {
        self.inner.settings.read().clone()
    }

    pub fn set_cached_settings(&self, settings: RemoteSettings) {
        *self.inner.settings.write() = settings;
    }

    pub fn local_relay_active(&self) -> bool {
        let s = self.inner.settings.read();
        s.enabled && s.local_relay_mode
    }

    pub fn remote_control_gate_enabled(&self) -> bool {
        let s = self.inner.settings.read();
        s.enabled
    }

    pub fn automatic_registration_enabled(&self) -> bool {
        *self.inner.automatic_registration_enabled.read()
    }

    pub fn set_automatic_registration_enabled(&self, enabled: bool) {
        *self.inner.automatic_registration_enabled.write() = enabled;
    }

    pub fn primary_base_url(&self, settings: &RemoteSettings) -> String {
        if let Some(ref custom) = settings.custom_public_url {
            if !custom.trim().is_empty() {
                return custom.trim().trim_end_matches('/').to_owned();
            }
        }
        let lan_ips = discover_lan_ipv4_addresses();
        if let Some(ip) = lan_ips.first() {
            return format!("http://{ip}:{}", settings.port);
        }
        format!("http://127.0.0.1:{}", settings.port)
    }

    pub fn lan_urls(&self, settings: &RemoteSettings) -> Vec<String> {
        let mut urls = Vec::new();
        if let Some(ref custom) = settings.custom_public_url {
            let trimmed = custom.trim().trim_end_matches('/');
            if !trimmed.is_empty() {
                urls.push(format!("{trimmed}/remote/"));
            }
        }
        for ip in discover_lan_ipv4_addresses() {
            let url = format!("http://{ip}:{}/remote/", settings.port);
            if !urls.contains(&url) {
                urls.push(url);
            }
        }
        if urls.is_empty() {
            urls.push(format!("http://127.0.0.1:{}/remote/", settings.port));
        }
        urls
    }

    pub async fn mint_pair_code(&self) -> PairingCodeInfo {
        let now = now_ms();
        let code = generate_pair_code();
        let expires_at_ms = now + PAIR_CODE_TTL_MS;
        let mut codes = self.inner.pending_pair_codes.lock().await;
        codes.retain(|_, entry| entry.expires_at_ms > now);
        codes.insert(
            code.clone(),
            ActivePairCode {
                code: code.clone(),
                expires_at_ms,
            },
        );
        let settings = self.cached_settings();
        let base = self.primary_base_url(&settings);
        PairingCodeInfo {
            pair_url: format!("{base}/remote/pair?code={code}"),
            code,
            expires_at_ms,
        }
    }

    pub async fn active_pair_code(&self) -> Option<PairingCodeInfo> {
        let now = now_ms();
        let mut codes = self.inner.pending_pair_codes.lock().await;
        codes.retain(|_, entry| entry.expires_at_ms > now);
        let latest = codes.values().max_by_key(|c| c.expires_at_ms)?.clone();
        let settings = self.cached_settings();
        let base = self.primary_base_url(&settings);
        Some(PairingCodeInfo {
            pair_url: format!("{base}/remote/pair?code={}", latest.code),
            code: latest.code,
            expires_at_ms: latest.expires_at_ms,
        })
    }

    pub async fn ensure_pair_code(&self) -> PairingCodeInfo {
        if let Some(existing) = self.active_pair_code().await {
            return existing;
        }
        self.mint_pair_code().await
    }

    pub async fn list_targets(&self) -> Result<Vec<RemoteTargetInfo>> {
        let persisted = self.inner.store.list_remote_targets().await?;
        let tunnels = self.inner.tunnels.lock().await;
        let mut by_id: HashMap<String, RemoteTargetInfo> = HashMap::new();
        for rec in persisted {
            by_id.insert(
                rec.target_id.clone(),
                RemoteTargetInfo {
                    target_id: rec.target_id,
                    display_name: rec.display_name,
                    agent_host_version: rec.agent_host_version,
                    online: false,
                    connected_at_ms: None,
                    enrollment_generation: rec.enrollment_generation,
                },
            );
        }
        for tunnel in tunnels.values() {
            let entry = by_id
                .entry(tunnel.target_id.clone())
                .or_insert_with(|| RemoteTargetInfo {
                    target_id: tunnel.target_id.clone(),
                    display_name: tunnel.display_name.clone(),
                    agent_host_version: tunnel.agent_host_version.clone(),
                    online: true,
                    connected_at_ms: Some(tunnel.connected_at_ms),
                    enrollment_generation: 1,
                });
            entry.online = true;
            entry.connected_at_ms = Some(tunnel.connected_at_ms);
            if !tunnel.display_name.is_empty() {
                entry.display_name = tunnel.display_name.clone();
            }
            if !tunnel.agent_host_version.is_empty() {
                entry.agent_host_version = tunnel.agent_host_version.clone();
            }
        }
        let mut list: Vec<_> = by_id.into_values().collect();
        list.sort_by(|a, b| {
            b.online
                .cmp(&a.online)
                .then_with(|| b.connected_at_ms.cmp(&a.connected_at_ms))
                .then_with(|| a.display_name.cmp(&b.display_name))
        });
        Ok(list)
    }

    pub async fn default_online_target_id(&self) -> Option<String> {
        let tunnels = self.inner.tunnels.lock().await;
        tunnels
            .values()
            .max_by_key(|t| t.connected_at_ms)
            .map(|t| t.target_id.clone())
    }

    pub async fn resolve_target_id(&self, requested: Option<&str>) -> Result<String> {
        if let Some(id) = requested.map(str::trim).filter(|s| !s.is_empty()) {
            let tunnels = self.inner.tunnels.lock().await;
            if tunnels.contains_key(id) {
                return Ok(id.to_owned());
            }
            return Err(Error::Provider(format!(
                "Cursor desktop target '{id}' is offline"
            )));
        }
        self.default_online_target_id().await.ok_or_else(|| {
            Error::Provider("no Cursor desktop Remote Control target is currently connected".into())
        })
    }

    pub async fn list_devices(&self) -> Result<Vec<RemoteDeviceInfo>> {
        let persisted = self.inner.store.list_remote_controllers().await?;
        let mut devices: Vec<RemoteDeviceInfo> = persisted
            .into_iter()
            .map(|c| RemoteDeviceInfo {
                id: c.controller_id,
                label: c.label,
                verification_code: c.verification_code,
                created_at_ms: c.created_at_ms,
                last_used_at_ms: c.last_used_at_ms,
                status: c.status,
            })
            .collect();
        let challenges = self.inner.pending_challenges.lock().await;
        for ch in challenges.values() {
            if ch.status == ChallengeState::Pending {
                devices.push(RemoteDeviceInfo {
                    id: ch.challenge_id.clone(),
                    label: ch.label.clone(),
                    verification_code: ch.verification_code.clone(),
                    created_at_ms: ch.created_at_ms,
                    last_used_at_ms: ch.created_at_ms,
                    status: "pending".into(),
                });
            }
        }
        devices.sort_by_key(|d| std::cmp::Reverse(d.created_at_ms));
        Ok(devices)
    }

    pub async fn authenticate_token(&self, token: &str) -> Result<Option<RemoteControllerRecord>> {
        let trimmed = token.trim();
        if trimmed.is_empty() {
            return Ok(None);
        }
        let hash = hash_token(trimmed);
        let record = self
            .inner
            .store
            .remote_controller_by_token_hash(&hash)
            .await?;
        if let Some(ref rec) = record {
            let _ = self
                .inner
                .store
                .touch_remote_controller(&rec.controller_id)
                .await;
        }
        Ok(record)
    }

    pub async fn start_phone_pairing(
        &self,
        code: &str,
        label: &str,
        target_id: Option<&str>,
    ) -> Result<PairStartOutcome> {
        let normalized_code = normalize_pair_code(code);
        let now = now_ms();
        {
            let mut codes = self.inner.pending_pair_codes.lock().await;
            codes.retain(|_, entry| entry.expires_at_ms > now);
            if codes.remove(&normalized_code).is_none() {
                return Err(Error::Config("invalid or expired pairing code".into()));
            }
        }
        let clean_label = if label.trim().is_empty() {
            "Phone Browser".to_owned()
        } else {
            label.trim().chars().take(64).collect()
        };
        let resolved_target = match target_id.map(str::trim).filter(|s| !s.is_empty()) {
            Some(id) => id.to_owned(),
            None => self.default_online_target_id().await.unwrap_or_default(),
        };
        let thumbprint = generate_thumbprint();
        let verification_code = verification_code_from_thumbprint(&thumbprint);
        let settings = self.cached_settings();

        if settings.auto_approve_qr_pairing {
            let token = generate_device_token();
            let record = RemoteControllerRecord {
                controller_id: thumbprint.clone(),
                label: clean_label,
                token_hash: hash_token(&token),
                verification_code: verification_code.clone(),
                status: "trusted".into(),
                paired_target_ids: if resolved_target.is_empty() {
                    Vec::new()
                } else {
                    vec![resolved_target]
                },
                created_at_ms: now,
                last_used_at_ms: now,
            };
            self.inner.store.upsert_remote_controller(&record).await?;
            return Ok(PairStartOutcome {
                status: "trusted".into(),
                device_id: Some(record.controller_id),
                token: Some(token),
                challenge_id: None,
                poll_token: None,
                verification_code,
            });
        }

        let challenge_id = format!("ch-{}", uuid::Uuid::new_v4());
        let challenge = URL_SAFE_NO_PAD.encode(uuid::Uuid::new_v4().as_bytes());
        let poll_token = generate_device_token();
        let pending = PendingChallenge {
            challenge_id: challenge_id.clone(),
            challenge,
            poll_token: poll_token.clone(),
            label: clean_label,
            thumbprint,
            verification_code: verification_code.clone(),
            target_id: resolved_target.clone(),
            created_at_ms: now,
            status: ChallengeState::Pending,
            issued_token: None,
            issued_device_id: None,
        };
        self.inner
            .pending_challenges
            .lock()
            .await
            .insert(challenge_id.clone(), pending);

        self.notify_controller_challenges_changed(if resolved_target.is_empty() {
            None
        } else {
            Some(resolved_target.as_str())
        })
        .await;

        Ok(PairStartOutcome {
            status: "pending".into(),
            device_id: None,
            token: None,
            challenge_id: Some(challenge_id),
            poll_token: Some(poll_token),
            verification_code,
        })
    }

    pub async fn poll_phone_pairing(
        &self,
        challenge_id: &str,
        poll_token: &str,
    ) -> Result<PairPollOutcome> {
        let challenges = self.inner.pending_challenges.lock().await;
        let Some(entry) = challenges.get(challenge_id) else {
            return Err(Error::RunNotFound(format!(
                "pairing challenge {challenge_id}"
            )));
        };
        if entry.poll_token != poll_token {
            return Err(Error::Config("invalid poll token".into()));
        }
        match entry.status {
            ChallengeState::Pending => Ok(PairPollOutcome {
                status: "pending".into(),
                device_id: None,
                token: None,
            }),
            ChallengeState::Trusted => Ok(PairPollOutcome {
                status: "trusted".into(),
                device_id: entry.issued_device_id.clone(),
                token: entry.issued_token.clone(),
            }),
            ChallengeState::Rejected => Ok(PairPollOutcome {
                status: "rejected".into(),
                device_id: None,
                token: None,
            }),
        }
    }

    pub async fn create_native_trust_challenge(
        &self,
        thumbprint: String,
        label: String,
        target_id: String,
    ) -> Result<(ControllerTrustStatus, Option<String>, String)> {
        let verification_code = verification_code_from_thumbprint(&thumbprint);
        let existing = self.inner.store.list_remote_controllers().await?;
        if let Some(found) = existing
            .into_iter()
            .find(|c| c.controller_id == thumbprint && c.status == "trusted")
        {
            return Ok((
                ControllerTrustStatus::Trusted,
                None,
                found.verification_code,
            ));
        }

        let challenge_id = format!("ch-{}", uuid::Uuid::new_v4());
        let challenge = URL_SAFE_NO_PAD.encode(uuid::Uuid::new_v4().as_bytes());
        let poll_token = generate_device_token();
        let now = now_ms();
        self.inner.pending_challenges.lock().await.insert(
            challenge_id.clone(),
            PendingChallenge {
                challenge_id: challenge_id.clone(),
                challenge,
                poll_token,
                label: if label.trim().is_empty() {
                    "Remote Controller".into()
                } else {
                    label
                },
                thumbprint,
                verification_code: verification_code.clone(),
                target_id: target_id.clone(),
                created_at_ms: now,
                status: ChallengeState::Pending,
                issued_token: None,
                issued_device_id: None,
            },
        );
        self.notify_controller_challenges_changed(if target_id.is_empty() {
            None
        } else {
            Some(target_id.as_str())
        })
        .await;
        Ok((
            ControllerTrustStatus::Pending,
            Some(challenge_id),
            verification_code,
        ))
    }

    pub async fn get_native_trust_status(
        &self,
        thumbprint: &str,
        target_id: &str,
    ) -> Result<(ControllerTrustStatus, Option<String>, String)> {
        let existing = self.inner.store.list_remote_controllers().await?;
        if let Some(found) = existing
            .into_iter()
            .find(|c| c.controller_id == thumbprint && c.status == "trusted")
        {
            return Ok((
                ControllerTrustStatus::Trusted,
                None,
                found.verification_code,
            ));
        }
        let challenges = self.inner.pending_challenges.lock().await;
        if let Some(ch) = challenges.values().find(|c| {
            c.thumbprint == thumbprint && (target_id.is_empty() || c.target_id == target_id)
        }) {
            let status = match ch.status {
                ChallengeState::Pending => ControllerTrustStatus::Pending,
                ChallengeState::Trusted => ControllerTrustStatus::Trusted,
                ChallengeState::Rejected => ControllerTrustStatus::Rejected,
            };
            return Ok((
                status,
                Some(ch.challenge_id.clone()),
                ch.verification_code.clone(),
            ));
        }
        Ok((
            ControllerTrustStatus::None,
            None,
            verification_code_from_thumbprint(thumbprint),
        ))
    }

    pub async fn list_pending_approvals(&self, target_id: &str) -> Vec<PendingControllerApproval> {
        let challenges = self.inner.pending_challenges.lock().await;
        challenges
            .values()
            .filter(|ch| {
                ch.status == ChallengeState::Pending
                    && (target_id.is_empty()
                        || ch.target_id.is_empty()
                        || ch.target_id == target_id)
            })
            .map(|ch| PendingControllerApproval {
                challenge_id: ch.challenge_id.clone(),
                challenge: ch.challenge.clone(),
                label: ch.label.clone(),
                thumbprint: ch.thumbprint.clone(),
                created_at_unix: (ch.created_at_ms / 1000).max(0) as u32,
                verification_code: ch.verification_code.clone(),
                target_id: if ch.target_id.is_empty() {
                    target_id.to_owned()
                } else {
                    ch.target_id.clone()
                },
                pairing_proof: None,
            })
            .collect()
    }

    pub async fn approve_challenge(&self, challenge_id: &str) -> Result<RemoteDeviceInfo> {
        let mut challenges = self.inner.pending_challenges.lock().await;
        let Some(entry) = challenges.get_mut(challenge_id) else {
            return Err(Error::RunNotFound(format!(
                "pairing challenge {challenge_id}"
            )));
        };
        let now = now_ms();
        let token = entry
            .issued_token
            .clone()
            .unwrap_or_else(generate_device_token);
        let record = RemoteControllerRecord {
            controller_id: entry.thumbprint.clone(),
            label: entry.label.clone(),
            token_hash: hash_token(&token),
            verification_code: entry.verification_code.clone(),
            status: "trusted".into(),
            paired_target_ids: if entry.target_id.is_empty() {
                Vec::new()
            } else {
                vec![entry.target_id.clone()]
            },
            created_at_ms: entry.created_at_ms,
            last_used_at_ms: now,
        };
        self.inner.store.upsert_remote_controller(&record).await?;
        entry.status = ChallengeState::Trusted;
        entry.issued_token = Some(token);
        entry.issued_device_id = Some(record.controller_id.clone());
        Ok(RemoteDeviceInfo {
            id: record.controller_id,
            label: record.label,
            verification_code: record.verification_code,
            created_at_ms: record.created_at_ms,
            last_used_at_ms: record.last_used_at_ms,
            status: record.status,
        })
    }

    pub async fn reject_challenge(&self, challenge_id: &str) -> Result<()> {
        let mut challenges = self.inner.pending_challenges.lock().await;
        let Some(entry) = challenges.get_mut(challenge_id) else {
            return Err(Error::RunNotFound(format!(
                "pairing challenge {challenge_id}"
            )));
        };
        entry.status = ChallengeState::Rejected;
        Ok(())
    }

    pub async fn revoke_device(&self, id: &str) -> Result<()> {
        let removed_challenge = self
            .inner
            .pending_challenges
            .lock()
            .await
            .remove(id)
            .is_some();
        let removed_controller = self.inner.store.revoke_remote_controller(id).await?;
        if !removed_challenge && !removed_controller {
            return Err(Error::RunNotFound(format!("remote device {id}")));
        }
        Ok(())
    }

    pub async fn list_trusted_controllers(
        &self,
        target_id: &str,
    ) -> Result<Vec<TrustedController>> {
        let controllers = self.inner.store.list_remote_controllers().await?;
        Ok(controllers
            .into_iter()
            .filter(|c| {
                c.status == "trusted"
                    && (target_id.is_empty()
                        || c.paired_target_ids.is_empty()
                        || c.paired_target_ids.iter().any(|id| id == target_id))
            })
            .map(|c| TrustedController {
                thumbprint: c.controller_id,
                label: c.label,
                created_at_unix: (c.created_at_ms / 1000).max(0) as u32,
                last_used_at_unix: (c.last_used_at_ms / 1000).max(0) as u32,
                paired_target_ids: c.paired_target_ids,
            })
            .collect())
    }

    pub async fn notify_controller_challenges_changed(&self, target_id: Option<&str>) {
        let frame = RemoteAgentHostFrame {
            id: String::new(),
            method: METHOD_CONTROLLER_CHALLENGES_CHANGED.into(),
            data: Vec::new(),
            kind: RemoteAgentHostFrameKind::Response as i32,
            error: String::new(),
        };
        let Ok(encoded) = connect::encode_message(&frame) else {
            return;
        };
        let tunnels = self.inner.tunnels.lock().await;
        for (id, tunnel) in tunnels.iter() {
            if target_id.is_none_or(|wanted| wanted == id) {
                let _ = tunnel.outbound.try_send(encoded.clone());
            }
        }
    }

    /// Handles Cursor's full-duplex HTTP/2 ConnectRPC `ConnectTarget` stream directly inside
    /// `CursorRelay::handle_request` (bypassing Hudsucker's HTTP/1.1 downgrade).
    pub async fn handle_connect_target(
        &self,
        request: Request<HudsuckerBody>,
    ) -> Response<HudsuckerBody> {
        let headers = request.headers();
        let target_id = headers
            .get("x-cursor-agent-host-target-id")
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| format!("target-{}", uuid::Uuid::new_v4()));
        let display_name = headers
            .get("x-cursor-agent-host-display-name-utf8")
            .and_then(|v| v.to_str().ok())
            .map(percent_decode_utf8)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| target_id.clone());
        let agent_host_version = headers
            .get("x-cursor-agent-host-version")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("1.0.0")
            .to_owned();

        let (outbound_tx, outbound_rx) = mpsc::channel::<Bytes>(256);
        let pending_calls: Arc<Mutex<HashMap<String, PendingCall>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let generation = self.inner.next_generation.fetch_add(1, Ordering::Relaxed);
        let connected_at_ms = now_ms();

        // Send mandatory frame #1: TunnelSettings.
        let settings_payload = RemoteAgentHostTunnelSettings {
            protocol_revision: 1,
            initial_window_bytes: INITIAL_WINDOW_BYTES,
            initial_window_frames: INITIAL_WINDOW_FRAMES,
            pushes_controller_challenges_on_connect: true,
        }
        .encode_to_vec();
        let settings_frame = RemoteAgentHostFrame {
            id: String::new(),
            method: METHOD_TUNNEL_SETTINGS.into(),
            data: settings_payload,
            kind: RemoteAgentHostFrameKind::Response as i32,
            error: String::new(),
        };
        if let Ok(bytes) = connect::encode_message(&settings_frame) {
            let _ = outbound_tx.try_send(bytes);
        }

        // Persist target record if not already present.
        let existing_gen = self
            .inner
            .store
            .get_remote_target(&target_id)
            .await
            .ok()
            .flatten()
            .map(|r| r.enrollment_generation)
            .unwrap_or(1);
        let _ = self
            .inner
            .store
            .upsert_remote_target(&RemoteTargetRecord {
                target_id: target_id.clone(),
                display_name: display_name.clone(),
                agent_host_version: agent_host_version.clone(),
                public_key_jwk: None,
                enrollment_generation: existing_gen,
                registration_state: "enabled".into(),
                updated_at_ms: connected_at_ms,
            })
            .await;

        {
            let mut tunnels = self.inner.tunnels.lock().await;
            tunnels.insert(
                target_id.clone(),
                ActiveTunnel {
                    generation,
                    target_id: target_id.clone(),
                    display_name: display_name.clone(),
                    agent_host_version: agent_host_version.clone(),
                    connected_at_ms,
                    outbound: outbound_tx.clone(),
                    pending_calls: pending_calls.clone(),
                },
            );
        }

        tracing::info!(
            target_id = %target_id,
            display_name = %display_name,
            version = %agent_host_version,
            "Cursor Remote Control ConnectTarget tunnel connected"
        );

        let hub = self.clone();
        let inbound_target_id = target_id.clone();
        let inbound_tx = outbound_tx.clone();
        let inbound_pending = pending_calls.clone();
        let body = request.into_body();

        tokio::spawn(async move {
            let mut body = body;
            let mut buffer = BytesMut::new();
            while let Some(frame_res) = std::future::poll_fn(|cx| {
                hudsucker::hyper::body::Body::poll_frame(std::pin::Pin::new(&mut body), cx)
            })
            .await
            {
                let Ok(frame) = frame_res else {
                    break;
                };
                let Ok(bytes) = frame.into_data() else {
                    continue;
                };
                buffer.extend_from_slice(&bytes);
                while let Some((flags, payload)) = try_pop_connect_frame(&mut buffer) {
                    if flags & connect::END_STREAM_FLAG != 0 {
                        continue;
                    }
                    let decoded_payload = if flags & 0x01 != 0 {
                        match gunzip_bytes(&payload) {
                            Ok(uncompressed) => uncompressed,
                            Err(error) => {
                                tracing::warn!(%error, "failed to gunzip ConnectTarget frame");
                                continue;
                            }
                        }
                    } else {
                        payload.to_vec()
                    };
                    let Ok(frame) = RemoteAgentHostFrame::decode(decoded_payload.as_slice()) else {
                        tracing::warn!("failed to decode RemoteAgentHostFrame");
                        continue;
                    };
                    handle_inbound_frame(&inbound_tx, &inbound_pending, frame).await;
                }
            }

            // Cleanup tunnel on disconnect.
            {
                let mut tunnels = hub.inner.tunnels.lock().await;
                if tunnels
                    .get(&inbound_target_id)
                    .is_some_and(|t| t.generation == generation)
                {
                    tunnels.remove(&inbound_target_id);
                }
            }
            let mut pending = inbound_pending.lock().await;
            for (_, call) in pending.drain() {
                match call {
                    PendingCall::Unary(tx) => {
                        let _ = tx.send(Err("Cursor desktop tunnel disconnected".into()));
                    }
                    PendingCall::Stream(tx) => {
                        let _ = tx
                            .send(Err("Cursor desktop tunnel disconnected".into()))
                            .await;
                    }
                }
            }
            tracing::info!(
                target_id = %inbound_target_id,
                "Cursor Remote Control ConnectTarget tunnel disconnected"
            );
        });

        let response_stream = ReceiverStream::new(outbound_rx).map(Ok::<Bytes, std::io::Error>);
        let mut response = Response::new(HudsuckerBody::from_stream(response_stream));
        *response.status_mut() = StatusCode::OK;
        response.headers_mut().insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/connect+proto"),
        );
        response
            .headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
        response
    }

    pub async fn call_unary(
        &self,
        target_id: &str,
        method_path: &str,
        request_payload: Vec<u8>,
    ) -> Result<Vec<u8>> {
        let call_id = format!(
            "c-{}",
            self.inner.next_call_id.fetch_add(1, Ordering::Relaxed)
        );
        let (tx, rx) = oneshot::channel();
        let (outbound, pending_calls) = {
            let tunnels = self.inner.tunnels.lock().await;
            let Some(tunnel) = tunnels.get(target_id) else {
                return Err(Error::Provider(format!(
                    "Cursor desktop target '{target_id}' is offline"
                )));
            };
            (tunnel.outbound.clone(), tunnel.pending_calls.clone())
        };
        pending_calls
            .lock()
            .await
            .insert(call_id.clone(), PendingCall::Unary(tx));

        let frame = RemoteAgentHostFrame {
            id: call_id.clone(),
            method: method_path.to_owned(),
            data: request_payload,
            kind: RemoteAgentHostFrameKind::Request as i32,
            error: String::new(),
        };
        let encoded = connect::encode_message(&frame)?;
        if outbound.send(encoded).await.is_err() {
            pending_calls.lock().await.remove(&call_id);
            return Err(Error::Provider(
                "Cursor desktop tunnel closed while sending request".into(),
            ));
        }

        match tokio::time::timeout(UNARY_CALL_TIMEOUT, rx).await {
            Ok(Ok(Ok(bytes))) => Ok(bytes),
            Ok(Ok(Err(message))) => Err(Error::Provider(message)),
            Ok(Err(_)) => Err(Error::Provider(
                "Cursor desktop tunnel closed before response".into(),
            )),
            Err(_) => {
                pending_calls.lock().await.remove(&call_id);
                self.cancel_tunnel_call(target_id, &call_id).await;
                Err(Error::Provider(format!(
                    "timed out waiting for Cursor desktop response to {method_path}"
                )))
            }
        }
    }

    pub async fn call_stream(
        &self,
        target_id: &str,
        method_path: &str,
        request_payload: Vec<u8>,
    ) -> Result<TunnelStreamGuard> {
        let call_id = format!(
            "s-{}",
            self.inner.next_call_id.fetch_add(1, Ordering::Relaxed)
        );
        let (tx, rx) = mpsc::channel(128);
        let (outbound, pending_calls) = {
            let tunnels = self.inner.tunnels.lock().await;
            let Some(tunnel) = tunnels.get(target_id) else {
                return Err(Error::Provider(format!(
                    "Cursor desktop target '{target_id}' is offline"
                )));
            };
            (tunnel.outbound.clone(), tunnel.pending_calls.clone())
        };
        pending_calls
            .lock()
            .await
            .insert(call_id.clone(), PendingCall::Stream(tx));

        let frame = RemoteAgentHostFrame {
            id: call_id.clone(),
            method: method_path.to_owned(),
            data: request_payload,
            kind: RemoteAgentHostFrameKind::Request as i32,
            error: String::new(),
        };
        let encoded = connect::encode_message(&frame)?;
        if outbound.send(encoded).await.is_err() {
            pending_calls.lock().await.remove(&call_id);
            return Err(Error::Provider(
                "Cursor desktop tunnel closed while starting stream".into(),
            ));
        }
        Ok(TunnelStreamGuard {
            hub: self.clone(),
            target_id: target_id.to_owned(),
            call_id,
            cancelled: false,
            rx,
        })
    }

    pub async fn cancel_tunnel_call(&self, target_id: &str, call_id: &str) {
        let tunnel = {
            let tunnels = self.inner.tunnels.lock().await;
            tunnels
                .get(target_id)
                .map(|t| (t.outbound.clone(), t.pending_calls.clone()))
        };
        if let Some((outbound, pending)) = tunnel {
            pending.lock().await.remove(call_id);
            let frame = RemoteAgentHostFrame {
                id: call_id.to_owned(),
                method: METHOD_CANCEL_REQUEST.into(),
                data: Vec::new(),
                kind: RemoteAgentHostFrameKind::Response as i32,
                error: String::new(),
            };
            if let Ok(encoded) = connect::encode_message(&frame) {
                let _ = outbound.try_send(encoded);
            }
        }
    }

    pub async fn call_agent_host_proto<Req: Message, Resp: Message + Default>(
        &self,
        target_id: &str,
        method_path: &str,
        req: &Req,
    ) -> Result<Resp> {
        let bytes = self
            .call_unary(target_id, method_path, req.encode_to_vec())
            .await?;
        Ok(Resp::decode(bytes.as_slice())?)
    }
}

async fn handle_inbound_frame(
    outbound: &mpsc::Sender<Bytes>,
    pending_calls: &Arc<Mutex<HashMap<String, PendingCall>>>,
    frame: RemoteAgentHostFrame,
) {
    let kind = RemoteAgentHostFrameKind::try_from(frame.kind)
        .unwrap_or(RemoteAgentHostFrameKind::Unspecified);

    // Heartbeat ping from desktop -> immediate ack.
    if frame.method == METHOD_HEARTBEAT && kind == RemoteAgentHostFrameKind::Request {
        let ack = RemoteAgentHostFrame {
            id: frame.id,
            method: METHOD_HEARTBEAT.into(),
            data: Vec::new(),
            kind: RemoteAgentHostFrameKind::Response as i32,
            error: String::new(),
        };
        if let Ok(encoded) = connect::encode_message(&ack) {
            let _ = outbound.send(encoded).await;
        }
        return;
    }

    if frame.id.is_empty() {
        return;
    }

    let data_len = frame.data.len();

    // Send flow-control window replenishment for non-empty response frames.
    if kind == RemoteAgentHostFrameKind::Response && data_len > 0 {
        let update = RemoteAgentHostWindowUpdate {
            bytes: data_len as u32,
            frames: 1,
        };
        let window_frame = RemoteAgentHostFrame {
            id: frame.id.clone(),
            method: METHOD_WINDOW_UPDATE.into(),
            data: update.encode_to_vec(),
            kind: RemoteAgentHostFrameKind::Response as i32,
            error: String::new(),
        };
        if let Ok(encoded) = connect::encode_message(&window_frame) {
            let _ = outbound.try_send(encoded);
        }
    }

    let mut pending = pending_calls.lock().await;
    match kind {
        RemoteAgentHostFrameKind::Response => {
            let is_unary = matches!(pending.get(&frame.id), Some(PendingCall::Unary(_)));
            if is_unary {
                if let Some(PendingCall::Unary(tx)) = pending.remove(&frame.id) {
                    let _ = tx.send(Ok(frame.data));
                }
            } else if let Some(PendingCall::Stream(tx)) = pending.get(&frame.id) {
                if frame.data.is_empty() {
                    // Empty RESPONSE data signals end-of-stream for server-streaming calls.
                    pending.remove(&frame.id);
                } else {
                    let tx = tx.clone();
                    drop(pending);
                    if tx.send(Ok(frame.data)).await.is_err() {
                        pending_calls.lock().await.remove(&frame.id);
                    }
                }
            }
        }
        RemoteAgentHostFrameKind::Error => {
            let msg = if frame.error.is_empty() {
                "remote agent host error".to_owned()
            } else {
                frame.error
            };
            if let Some(call) = pending.remove(&frame.id) {
                match call {
                    PendingCall::Unary(tx) => {
                        let _ = tx.send(Err(msg));
                    }
                    PendingCall::Stream(tx) => {
                        drop(pending);
                        let _ = tx.send(Err(msg)).await;
                    }
                }
            }
        }
        _ => {}
    }
}

pub fn try_pop_connect_frame(buffer: &mut BytesMut) -> Option<(u8, Bytes)> {
    if buffer.len() < 5 {
        return None;
    }
    let flags = buffer[0];
    let len = u32::from_be_bytes([buffer[1], buffer[2], buffer[3], buffer[4]]) as usize;
    if buffer.len() < 5 + len {
        return None;
    }
    let _ = buffer.split_to(5);
    let payload = buffer.split_to(len).freeze();
    Some((flags, payload))
}

fn gunzip_bytes(data: &[u8]) -> std::io::Result<Vec<u8>> {
    let mut decoder = GzDecoder::new(data);
    let mut out = Vec::new();
    decoder.read_to_end(&mut out)?;
    Ok(out)
}

pub fn hash_token(token: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(token.as_bytes());
    hex::encode(hasher.finalize())
}

pub fn thumbprint_from_jwk(jwk_json: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(jwk_json.as_bytes());
    URL_SAFE_NO_PAD.encode(hasher.finalize())
}

pub fn verification_code_from_thumbprint(thumbprint: &str) -> String {
    let bytes = URL_SAFE_NO_PAD
        .decode(thumbprint)
        .unwrap_or_else(|_| Sha256::digest(thumbprint.as_bytes()).to_vec());
    let num = if bytes.len() >= 4 {
        u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) % 100_000_000
    } else {
        0
    };
    format!("{:04}-{:04}", num / 10_000, num % 10_000)
}

fn generate_thumbprint() -> String {
    let mut hasher = Sha256::new();
    hasher.update(uuid::Uuid::new_v4().as_bytes());
    hasher.update(uuid::Uuid::new_v4().as_bytes());
    URL_SAFE_NO_PAD.encode(hasher.finalize())
}

fn generate_device_token() -> String {
    let mut buf = BytesMut::with_capacity(32);
    buf.put_slice(uuid::Uuid::new_v4().as_bytes());
    buf.put_slice(uuid::Uuid::new_v4().as_bytes());
    URL_SAFE_NO_PAD.encode(buf)
}

fn generate_pair_code() -> String {
    const ALPHABET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
    let bytes = uuid::Uuid::new_v4();
    let raw = bytes.as_bytes();
    let mut out = String::with_capacity(9);
    for (idx, b) in raw.iter().take(8).enumerate() {
        if idx == 4 {
            out.push('-');
        }
        out.push(ALPHABET[(*b as usize) % ALPHABET.len()] as char);
    }
    out
}

fn normalize_pair_code(input: &str) -> String {
    let clean: String = input
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_uppercase())
        .collect();
    if clean.len() == 8 {
        format!("{}-{}", &clean[..4], &clean[4..])
    } else {
        input.trim().to_ascii_uppercase()
    }
}

fn percent_decode_utf8(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                out.push((hi << 4) | lo);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| input.to_owned())
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Discovers local non-loopback IPv4 addresses suitable for LAN phone access.
pub fn discover_lan_ipv4_addresses() -> Vec<Ipv4Addr> {
    let mut found = Vec::new();
    let mut seen = HashSet::new();

    // Primary outbound interface via UDP connect probe (no packets actually transmitted).
    for target in ["192.168.1.1:80", "10.0.0.1:80", "1.1.1.1:80", "8.8.8.8:80"] {
        if let Ok(socket) = UdpSocket::bind("0.0.0.0:0") {
            if socket.connect(target).is_ok() {
                if let Ok(local) = socket.local_addr() {
                    if let IpAddr::V4(ip) = local.ip() {
                        if is_usable_lan_ipv4(ip) && seen.insert(ip) {
                            found.push(ip);
                        }
                    }
                }
            }
        }
    }

    // Also include host DNS resolution results on platforms that return LAN IPs.
    if let Ok(hostname) = std::env::var("COMPUTERNAME").or_else(|_| std::env::var("HOSTNAME")) {
        if let Ok(addrs) = std::net::ToSocketAddrs::to_socket_addrs(&(hostname.as_str(), 0)) {
            for addr in addrs {
                if let IpAddr::V4(ip) = addr.ip() {
                    if is_usable_lan_ipv4(ip) && seen.insert(ip) {
                        found.push(ip);
                    }
                }
            }
        }
    }

    found
}

fn is_usable_lan_ipv4(ip: Ipv4Addr) -> bool {
    !ip.is_loopback() && !ip.is_unspecified() && !ip.is_link_local() && !ip.is_multicast()
}

pub(crate) fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}
