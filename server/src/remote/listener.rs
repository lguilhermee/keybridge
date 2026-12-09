//! Manages the opt-in dedicated LAN HTTP listener (`0.0.0.0:<port>`) serving ONLY `/remote/*`.
//! Completely isolated from Keybridge's loopback `/__byok-api__` management API.
use std::{net::SocketAddr, sync::Arc};

use serde::Serialize;
use tokio::{net::TcpListener, sync::Mutex, task::JoinHandle};
use tokio_util::sync::CancellationToken;

use crate::{
    remote::{
        hub::{PairingCodeInfo, RemoteDeviceInfo, RemoteHub, RemoteTargetInfo},
        mobile_api,
    },
    store::RemoteSettings,
    Result,
};

#[derive(Clone)]
pub struct RemoteListenerRuntime {
    hub: RemoteHub,
    state: Arc<Mutex<ListenerState>>,
}

#[derive(Default)]
struct ListenerState {
    bound_addr: Option<SocketAddr>,
    last_error: Option<String>,
    shutdown: Option<CancellationToken>,
    task: Option<JoinHandle<()>>,
}

impl ListenerState {
    fn running(&self) -> bool {
        self.task.as_ref().is_some_and(|t| !t.is_finished())
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct RemoteStatus {
    pub settings: RemoteSettings,
    pub running: bool,
    pub listen_addr: Option<String>,
    pub last_error: Option<String>,
    pub lan_urls: Vec<String>,
    pub pairing: Option<PairingCodeInfo>,
    pub targets: Vec<RemoteTargetInfo>,
    pub devices: Vec<RemoteDeviceInfo>,
}

impl RemoteListenerRuntime {
    pub fn new(hub: RemoteHub) -> Self {
        Self {
            hub,
            state: Arc::new(Mutex::new(ListenerState::default())),
        }
    }

    pub fn hub(&self) -> &RemoteHub {
        &self.hub
    }

    pub async fn start_from_persisted(&self) -> Result<()> {
        let settings = self.hub.load_settings().await?;
        if settings.enabled {
            let _ = self.reconcile(settings).await;
        }
        Ok(())
    }

    pub async fn apply_settings(&self, settings: RemoteSettings) -> Result<RemoteStatus> {
        let saved = self.hub.store().set_remote_settings(settings).await?;
        self.hub.set_cached_settings(saved.clone());
        self.reconcile(saved).await;
        self.status().await
    }

    async fn reconcile(&self, settings: RemoteSettings) {
        let mut state = self.state.lock().await;
        if !settings.enabled {
            stop_locked(&mut state).await;
            state.last_error = None;
            return;
        }
        let wanted_addr = SocketAddr::from(([0, 0, 0, 0], settings.port));
        if state.running() && state.bound_addr == Some(wanted_addr) {
            state.last_error = None;
            return;
        }
        stop_locked(&mut state).await;

        match TcpListener::bind(wanted_addr).await {
            Ok(listener) => {
                let actual_addr = listener.local_addr().unwrap_or(wanted_addr);
                let token = CancellationToken::new();
                let graceful = token.clone();
                let router = mobile_api::router(self.hub.clone());
                let task = tokio::spawn(async move {
                    let server = axum::serve(listener, router).with_graceful_shutdown(async move {
                        graceful.cancelled().await;
                    });
                    if let Err(error) = server.await {
                        tracing::error!(%error, "phone remote control listener stopped unexpectedly");
                    }
                });
                state.bound_addr = Some(actual_addr);
                state.last_error = None;
                state.shutdown = Some(token);
                state.task = Some(task);
                tracing::info!(%actual_addr, "phone remote control LAN listener started");
            }
            Err(error) => {
                let msg = format!("failed to bind {wanted_addr}: {error}");
                tracing::warn!(%msg, "phone remote control listener failed to start");
                state.bound_addr = None;
                state.last_error = Some(msg);
            }
        }
    }

    pub async fn status(&self) -> Result<RemoteStatus> {
        let settings = self.hub.load_settings().await?;
        let (running, listen_addr, last_error) = {
            let state = self.state.lock().await;
            let running = state.running();
            let listen_addr = if running {
                state.bound_addr.map(|a| a.to_string())
            } else {
                None
            };
            (running, listen_addr, state.last_error.clone())
        };
        let lan_urls = self.hub.lan_urls(&settings);
        let pairing = if settings.enabled {
            Some(self.hub.ensure_pair_code().await)
        } else {
            None
        };
        let targets = self.hub.list_targets().await?;
        let devices = self.hub.list_devices().await?;
        Ok(RemoteStatus {
            settings,
            running,
            listen_addr,
            last_error,
            lan_urls,
            pairing,
            targets,
            devices,
        })
    }

    pub async fn shutdown(&self) {
        let mut state = self.state.lock().await;
        stop_locked(&mut state).await;
    }
}

async fn stop_locked(state: &mut ListenerState) {
    if let Some(token) = state.shutdown.take() {
        token.cancel();
    }
    if let Some(task) = state.task.take() {
        let _ = tokio::time::timeout(std::time::Duration::from_secs(3), task).await;
    }
    state.bound_addr = None;
}
