//! Connects the local Devin Desktop app (`Devin.exe`) and standalone Devin CLI (`devin.exe`)
//! to Keybridge models over Devin's native Connect-RPC transport (`WINDSURF_API_SERVER_URL`).
//!
//! While connected and running, Devin routes chat, tools, MCP, subagents, summarizer, and
//! codemaps through Keybridge's local `/exa.*` Connect-RPC server over plain loopback HTTP —
//! zero MITM proxy, zero Root CA, and zero binary/JS patching.
mod config;

use std::{net::SocketAddr, path::PathBuf, sync::Arc};

use parking_lot::RwLock;
use serde::Serialize;
use tokio::sync::Mutex;

use crate::{
    api::byok::public_models,
    provider::ProviderRegistry,
    store::{DevinTakeover, Store},
    Error, Result,
};

use super::IntegrationState;
use config::DevinPaths;

#[derive(Clone, Debug, Serialize)]
pub struct DevinHarnessStatus {
    pub integration: IntegrationState,
    /// Whether a Devin Desktop or CLI config directory exists on this machine.
    pub installed: bool,
    pub config_path: String,
    pub credentials_path: String,
    pub configured_models: usize,
    pub endpoint_url: Option<String>,
}

#[derive(Clone)]
pub struct DevinHarness {
    inner: Arc<Inner>,
}

struct Inner {
    store: Store,
    providers: ProviderRegistry,
    paths: DevinPaths,
    backend_addr: RwLock<Option<SocketAddr>>,
    edits: Mutex<()>,
}

struct Target {
    endpoint_url: String,
    fallback_api_key: String,
}

impl DevinHarness {
    pub fn managed(store: Store, providers: ProviderRegistry) -> Result<Self> {
        Ok(Self::new_with_paths(
            store,
            providers,
            DevinPaths::managed()?,
        ))
    }

    pub fn new(
        store: Store,
        providers: ProviderRegistry,
        settings_path: PathBuf,
        credentials_path: PathBuf,
    ) -> Self {
        Self::new_with_paths(
            store,
            providers,
            DevinPaths {
                settings_path,
                credentials_path,
            },
        )
    }

    fn new_with_paths(store: Store, providers: ProviderRegistry, paths: DevinPaths) -> Self {
        Self {
            inner: Arc::new(Inner {
                store,
                providers,
                paths,
                backend_addr: RwLock::new(None),
                edits: Mutex::new(()),
            }),
        }
    }

    pub fn set_backend_addr(&self, addr: SocketAddr) {
        *self.inner.backend_addr.write() = Some(addr);
    }

    pub async fn status(&self) -> Result<DevinHarnessStatus> {
        let _edits = self.inner.edits.lock().await;
        if let Err(error) = self.apply().await {
            tracing::warn!(%error, "could not bring the Devin config up to date");
        }
        let takeover = self.inner.store.devin_takeover().await?;
        let configured_models = public_models(&self.inner.store, &self.inner.providers)
            .await?
            .len();
        let mut endpoint_url = None;
        let integration = if !takeover.enabled {
            IntegrationState::Disabled
        } else if let Some(target) = self.target().await? {
            let settings = config::load_settings(&self.inner.paths.settings_path)?;
            let credentials = config::load_credentials(&self.inner.paths.credentials_path)?;
            if config::matches(&settings, &credentials, &target.endpoint_url) {
                endpoint_url = Some(target.endpoint_url);
                IntegrationState::Enabled
            } else {
                IntegrationState::Degraded
            }
        } else {
            IntegrationState::Degraded
        };

        Ok(DevinHarnessStatus {
            integration,
            installed: self.inner.paths.installed(),
            config_path: self
                .inner
                .paths
                .settings_path
                .to_string_lossy()
                .into_owned(),
            credentials_path: self
                .inner
                .paths
                .credentials_path
                .to_string_lossy()
                .into_owned(),
            configured_models,
            endpoint_url,
        })
    }

    pub async fn set_enabled(&self, enabled: bool) -> Result<DevinHarnessStatus> {
        {
            let _edits = self.inner.edits.lock().await;
            if enabled
                && public_models(&self.inner.store, &self.inner.providers)
                    .await?
                    .is_empty()
            {
                return Err(Error::Config("add a model before connecting Devin".into()));
            }
            let mut takeover = self.inner.store.devin_takeover().await?;
            takeover.enabled = enabled;
            self.inner.store.set_devin_takeover(&takeover).await?;
            self.apply().await?;
        }
        self.status().await
    }

    /// Re-syncs Devin's config after models or ports change.
    pub async fn refresh(&self) {
        let _edits = self.inner.edits.lock().await;
        if let Err(error) = self.apply().await {
            tracing::warn!(%error, "could not bring the Devin config up to date");
        }
    }

    /// Restores Devin's original settings while Keybridge is stopped; keeps
    /// `takeover.enabled` so the next Keybridge start reconnects automatically.
    pub async fn release(&self) -> Result<()> {
        let _edits = self.inner.edits.lock().await;
        *self.inner.backend_addr.write() = None;
        self.apply().await
    }

    async fn target(&self) -> Result<Option<Target>> {
        let Some(addr) = *self.inner.backend_addr.read() else {
            return Ok(None);
        };
        if public_models(&self.inner.store, &self.inner.providers)
            .await?
            .is_empty()
        {
            return Ok(None);
        }
        let external = self.inner.store.external_api_settings().await?;
        Ok(Some(Target {
            endpoint_url: format!("http://127.0.0.1:{}", addr.port()),
            fallback_api_key: external.api_key,
        }))
    }

    async fn apply(&self) -> Result<()> {
        let mut takeover = self.inner.store.devin_takeover().await?;
        let target = if takeover.enabled {
            self.target().await?
        } else {
            None
        };
        match target {
            Some(target) => self.connect(&mut takeover, &target).await,
            None if takeover.previous.is_some() => self.disconnect(&mut takeover).await,
            None => Ok(()),
        }
    }

    async fn connect(&self, takeover: &mut DevinTakeover, target: &Target) -> Result<()> {
        let mut settings = config::load_settings(&self.inner.paths.settings_path)?;
        let credentials_existed = self.inner.paths.credentials_path.exists();
        let mut credentials = config::load_credentials(&self.inner.paths.credentials_path)?;
        if takeover.previous.is_none() || !config::selects_keybridge(&settings, &credentials) {
            takeover.previous = Some(config::selection(
                &settings,
                &credentials,
                credentials_existed,
            ));
            self.inner.store.set_devin_takeover(takeover).await?;
        }
        config::connect(
            &mut settings,
            &mut credentials,
            &target.endpoint_url,
            &target.fallback_api_key,
        )?;
        config::save_settings(&self.inner.paths.settings_path, &settings)?;
        config::save_credentials(&self.inner.paths.credentials_path, &credentials)?;
        Ok(())
    }

    async fn disconnect(&self, takeover: &mut DevinTakeover) -> Result<()> {
        let previous = takeover.previous.clone().unwrap_or_default();
        if self.inner.paths.settings_path.exists() || self.inner.paths.credentials_path.exists() {
            let mut settings = config::load_settings(&self.inner.paths.settings_path)?;
            let mut credentials = config::load_credentials(&self.inner.paths.credentials_path)?;
            if config::selects_keybridge(&settings, &credentials) {
                config::disconnect(&mut settings, &mut credentials, &previous);
                if self.inner.paths.settings_path.exists() {
                    config::save_settings(&self.inner.paths.settings_path, &settings)?;
                }
                if previous.credentials_existed {
                    config::save_credentials(&self.inner.paths.credentials_path, &credentials)?;
                } else if self.inner.paths.credentials_path.exists() {
                    let trimmed = credentials.to_string();
                    if trimmed.trim().is_empty() {
                        let _ = std::fs::remove_file(&self.inner.paths.credentials_path);
                    } else {
                        config::save_credentials(&self.inner.paths.credentials_path, &credentials)?;
                    }
                }
            }
        }
        takeover.previous = None;
        self.inner.store.set_devin_takeover(takeover).await
    }
}
