//! Connects the local Antigravity desktop app and CLI to Keybridge models via
//! Antigravity's native LLM gateway (`~/.gemini/config/config.json`).
//!
//! While connected and running, Antigravity routes chat, tools, `/swarm`, skills,
//! and subagents through Keybridge's OpenAI-compatible external API without
//! disturbing Antigravity's own plugins, skills, sidecars, or user settings.
mod catalog;
mod config;

pub(crate) use catalog::resolve_builtin_model;

use std::{net::SocketAddr, path::PathBuf, sync::Arc};

use parking_lot::RwLock;
use serde::Serialize;
use tokio::sync::Mutex;

use crate::{
    api::byok::{public_models, PublicModel},
    provider::ProviderRegistry,
    store::{AntigravityTakeover, Store},
    Error, Result,
};

use super::IntegrationState;

#[derive(Clone, Debug, Serialize)]
pub struct AntigravityHarnessStatus {
    pub integration: IntegrationState,
    /// Whether an Antigravity / `~/.gemini/config` directory exists on this machine.
    pub installed: bool,
    pub config_path: String,
    pub configured_models: usize,
    pub offered_models: usize,
    pub used_slots: usize,
    pub max_models: usize,
    pub selected_models: Vec<String>,
    /// Default model configured in Antigravity while connected.
    pub model: Option<String>,
}

#[derive(Clone)]
pub struct AntigravityHarness {
    inner: Arc<Inner>,
}

struct Inner {
    store: Store,
    providers: ProviderRegistry,
    config_path: PathBuf,
    backend_addr: RwLock<Option<SocketAddr>>,
    edits: Mutex<()>,
}

struct Target {
    base_url: String,
    api_key: String,
    models: Vec<PublicModel>,
}

impl AntigravityHarness {
    pub fn managed(store: Store, providers: ProviderRegistry) -> Result<Self> {
        Ok(Self::new(store, providers, config::path()?))
    }

    pub fn new(store: Store, providers: ProviderRegistry, config_path: PathBuf) -> Self {
        Self {
            inner: Arc::new(Inner {
                store,
                providers,
                config_path,
                backend_addr: RwLock::new(None),
                edits: Mutex::new(()),
            }),
        }
    }

    pub fn set_backend_addr(&self, addr: SocketAddr) {
        *self.inner.backend_addr.write() = Some(addr);
    }

    pub async fn status(&self) -> Result<AntigravityHarnessStatus> {
        let _edits = self.inner.edits.lock().await;
        if let Err(error) = self.apply().await {
            tracing::warn!(%error, "could not bring the Antigravity config up to date");
        }
        let takeover = self.inner.store.antigravity_takeover().await?;
        let models = public_models(&self.inner.store, &self.inner.providers).await?;
        let configured_models = models.len();
        let rendered = catalog::render(&models, &takeover.selected_models, None);
        let offered_models = rendered.offered_models;
        let used_slots = rendered.used_slots;
        let mut model = None;
        let integration = if !takeover.enabled {
            IntegrationState::Disabled
        } else if let Some(target) = self.target().await? {
            let document = config::load(&self.inner.config_path)?;
            if config::matches(
                &document,
                &target.base_url,
                &target.api_key,
                &target.models,
                &takeover.selected_models,
            ) {
                model = config::selected_model(&document);
                IntegrationState::Enabled
            } else {
                IntegrationState::Degraded
            }
        } else {
            IntegrationState::Degraded
        };
        Ok(AntigravityHarnessStatus {
            integration,
            installed: self
                .inner
                .config_path
                .parent()
                .is_some_and(|dir| dir.is_dir()),
            config_path: self.inner.config_path.to_string_lossy().into_owned(),
            configured_models,
            offered_models,
            used_slots,
            max_models: catalog::MAX_GATEWAY_MODELS,
            selected_models: takeover.selected_models,
            model,
        })
    }

    pub async fn set_models(
        &self,
        selected_models: Vec<String>,
    ) -> Result<AntigravityHarnessStatus> {
        {
            let _edits = self.inner.edits.lock().await;
            let mut takeover = self.inner.store.antigravity_takeover().await?;
            takeover.selected_models = selected_models;
            self.inner.store.set_antigravity_takeover(&takeover).await?;
            self.apply().await?;
        }
        self.status().await
    }

    pub async fn set_enabled(&self, enabled: bool) -> Result<AntigravityHarnessStatus> {
        {
            let _edits = self.inner.edits.lock().await;
            if enabled {
                if public_models(&self.inner.store, &self.inner.providers)
                    .await?
                    .is_empty()
                {
                    return Err(Error::Config(
                        "add a model before connecting Antigravity".into(),
                    ));
                }
                let mut api = self.inner.store.external_api_settings().await?;
                if api.api_key.is_empty() {
                    api.api_key = format!("kb-{}", uuid::Uuid::new_v4().simple());
                }
                api.enabled = true;
                self.inner.store.set_external_api_settings(api).await?;
            }
            let mut takeover = self.inner.store.antigravity_takeover().await?;
            takeover.enabled = enabled;
            self.inner.store.set_antigravity_takeover(&takeover).await?;
            self.apply().await?;
        }
        self.status().await
    }

    /// Re-syncs Antigravity's config after models, ports, or external API settings change.
    pub async fn refresh(&self) {
        let _edits = self.inner.edits.lock().await;
        if let Err(error) = self.apply().await {
            tracing::warn!(%error, "could not bring the Antigravity config up to date");
        }
    }

    /// Restores Antigravity's original config while Keybridge is stopped; keeps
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
        let api = self.inner.store.external_api_settings().await?;
        if !api.enabled || api.api_key.is_empty() {
            return Ok(None);
        }
        let models = public_models(&self.inner.store, &self.inner.providers).await?;
        if models.is_empty() {
            return Ok(None);
        }
        Ok(Some(Target {
            base_url: format!("http://127.0.0.1:{}/byok/v1", addr.port()),
            api_key: api.api_key,
            models,
        }))
    }

    async fn apply(&self) -> Result<()> {
        let mut takeover = self.inner.store.antigravity_takeover().await?;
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

    async fn connect(&self, takeover: &mut AntigravityTakeover, target: &Target) -> Result<()> {
        let mut document = config::load(&self.inner.config_path)?;
        if takeover.previous.is_none() || !config::selects_keybridge(&document) {
            takeover.previous = Some(config::selection(&document));
            self.inner.store.set_antigravity_takeover(takeover).await?;
        }
        config::connect(
            &mut document,
            &target.base_url,
            &target.api_key,
            &target.models,
            &takeover.selected_models,
        )?;
        config::save(&self.inner.config_path, &document)
    }

    async fn disconnect(&self, takeover: &mut AntigravityTakeover) -> Result<()> {
        if self.inner.config_path.exists() {
            let mut document = config::load(&self.inner.config_path)?;
            if config::selects_keybridge(&document) {
                config::disconnect(
                    &mut document,
                    &takeover.previous.clone().unwrap_or_default(),
                );
                config::save(&self.inner.config_path, &document)?;
            }
        }
        takeover.previous = None;
        self.inner.store.set_antigravity_takeover(takeover).await
    }
}
