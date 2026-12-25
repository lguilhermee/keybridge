//! Assembles server dependencies and starts the application services.
use std::{future::IntoFuture, net::SocketAddr, time::Duration};

use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

use crate::{
    api,
    config::{Config, ConsoleSource},
    control,
    cursor::{
        prompting::{PromptAssets, PromptCompiler},
        transport::TransportRegistry,
    },
    local_app::{CodexHarness, CursorHarness},
    protocol::ProtocolRouter,
    provider::{ProviderRegistry, ProviderRuntime},
    remote::{RemoteHub, RemoteListenerRuntime},
    search::WebCache,
    store::Store,
    tunnel::ApiTunnelRuntime,
    Result,
};

pub struct App {
    config: Config,
    router: axum::Router,
    registry: TransportRegistry,
    harness: CursorHarness,
    codex: CodexHarness,
    claude_code: crate::local_app::ClaudeCodeHarness,
    antigravity: crate::local_app::AntigravityHarness,
    devin: crate::local_app::DevinHarness,
    headroom: crate::headroom::HeadroomRuntime,
    remote: RemoteListenerRuntime,
    api_tunnel: ApiTunnelRuntime,
    store: Store,
}

impl App {
    pub async fn new(mut config: Config) -> Result<Self> {
        let store = Store::connect(&config.database_url).await?;
        if config.use_persisted_ports {
            config
                .listen_addr
                .set_port(store.port_settings().await?.service_port);
        }
        let assets = PromptAssets::embedded()?;
        let compiler = PromptCompiler::new(assets);
        // Moves the legacy `plugins/` data tree before any provider directory is created.
        crate::provider::migrate_legacy_plugin_dir()?;
        let provider_runtime = ProviderRuntime::managed()?;
        let clients = crate::network::NetworkClients::new(store.clone());
        let headroom = crate::headroom::HeadroomRuntime::new(store.clone(), clients.clone());
        let providers = ProviderRegistry::managed_with_clients(
            store.clone(),
            provider_runtime.clone(),
            config.app_version.clone(),
            headroom.clone(),
            clients.clone(),
        )?;
        let protocol = std::sync::Arc::new(ProtocolRouter::new(
            store.clone(),
            providers.clone(),
            clients.clone(),
            headroom.clone(),
            config.protocol_request_timeout,
            config.protocol_stream_idle_timeout,
        ));
        let native_forwarder = api::byok::NativeForwarder::new(
            store.clone(),
            clients.clone(),
            headroom.clone(),
            config.protocol_request_timeout,
            config.protocol_stream_idle_timeout,
        );
        let byok = if config.console.is_some() {
            api::byok::router_with_v1(
                store.clone(),
                providers.clone(),
                protocol.clone(),
                Some(native_forwarder.clone()),
            )
        } else {
            api::byok::router(
                store.clone(),
                providers.clone(),
                protocol.clone(),
                Some(native_forwarder.clone()),
            )
        };
        let byok_tunnel_router = api::byok::tunnel_router(
            store.clone(),
            providers.clone(),
            protocol.clone(),
            Some(native_forwarder),
        );
        let devin_api = api::devin::router(store.clone(), providers.clone(), protocol.clone());
        let registry = TransportRegistry::with_providers(
            store.clone(),
            protocol.clone(),
            compiler,
            WebCache::managed()?,
            providers.clone(),
            crate::config::managed_data_dir()?.join("rules"),
        );
        let remote_hub = RemoteHub::new(store.clone(), Some(providers.clone()));
        let remote = RemoteListenerRuntime::new(remote_hub.clone());
        let api_tunnel = ApiTunnelRuntime::new(store.clone(), clients.clone(), byok_tunnel_router)?;
        let control = control::ControlService::with_runtimes(
            store.clone(),
            protocol,
            provider_runtime,
            providers,
            clients.clone(),
            headroom.clone(),
            remote.clone(),
            api_tunnel.clone(),
        )?;
        let harness = control.cursor_harness().clone();
        let codex = control.codex_harness().clone();
        let claude_code = control.claude_code_harness().clone();
        let antigravity = control.antigravity_harness().clone();
        let devin = control.devin_harness().clone();
        let mut router = api::router_with_remote(registry.clone(), clients, remote_hub)?
            .merge(byok)
            .merge(devin_api);
        router = match &config.console {
            Some(ConsoleSource::Directory(directory)) => {
                router.merge(control::web_router_with_auth(
                    control.clone(),
                    directory,
                    config.admin_token.clone(),
                ))
            }
            Some(ConsoleSource::Proxy(target)) => {
                router.merge(control::proxy_web_router_with_auth(
                    control.clone(),
                    target.clone(),
                    config.admin_token.clone(),
                ))
            }
            None => router.merge(control::api_router_with_auth(
                control.clone(),
                config.admin_token.clone(),
            )),
        };
        Ok(Self {
            router,
            registry,
            harness,
            codex,
            claude_code,
            antigravity,
            devin,
            headroom,
            remote,
            api_tunnel,
            store,
            config,
        })
    }

    pub fn merge_router(mut self, router: axum::Router) -> Self {
        self.router = self.router.merge(router);
        self
    }

    pub async fn bind(&self) -> Result<TcpListener> {
        let requested = self.config.listen_addr;
        let listener = bind_service_listener(requested, self.config.use_persisted_ports).await?;
        if self.config.use_persisted_ports {
            self.store
                .set_service_port(listener.local_addr()?.port())
                .await?;
        }
        Ok(listener)
    }

    pub fn harness(&self) -> CursorHarness {
        self.harness.clone()
    }

    pub fn store(&self) -> Store {
        self.store.clone()
    }

    pub async fn serve(self) -> Result<()> {
        let listener = self.bind().await?;
        let shutdown = CancellationToken::new();
        let signal_shutdown = shutdown.clone();
        let running = self.serve_on(listener, shutdown);
        tokio::pin!(running);
        tokio::select! {
            result = &mut running => result,
            () = shutdown_signal() => {
                tracing::info!("shutdown signal received; cancelling active runs");
                signal_shutdown.cancel();
                running.await
            }
        }
    }

    pub async fn serve_on(self, listener: TcpListener, shutdown: CancellationToken) -> Result<()> {
        let address = listener.local_addr()?;
        self.harness.set_backend_addr(address);
        self.codex.set_backend_addr(address);
        self.claude_code.set_backend_addr(address);
        self.antigravity.set_backend_addr(address);
        self.devin.set_backend_addr(address);
        tracing::info!(%address, "cursor server listening");
        // The service port can differ between runs, so local harnesses are pointed at this one.
        self.codex.refresh().await;
        self.claude_code.refresh().await;
        self.antigravity.refresh().await;
        self.devin.refresh().await;
        if let Err(error) = self.remote.start_from_persisted().await {
            tracing::warn!(%error, "failed to initialize phone remote control listener");
        }
        if let Err(error) = self.api_tunnel.start_from_persisted().await {
            tracing::warn!(%error, "failed to initialize public API tunnel");
        }
        let registry = self.registry;
        let harness = self.harness;
        let codex = self.codex;
        let claude_code = self.claude_code;
        let antigravity = self.antigravity;
        let devin = self.devin;
        let remote = self.remote;
        let api_tunnel = self.api_tunnel;
        let graceful = shutdown.clone();
        let server = axum::serve(listener, self.router)
            .with_graceful_shutdown(async move {
                graceful.cancelled().await;
            })
            .into_future();
        tokio::pin!(server);

        let headroom = self.headroom;
        tokio::select! {
            result = &mut server => {
                api_tunnel.shutdown().await;
                remote.shutdown().await;
                headroom.shutdown().await;
                if let Err(error) = harness.disable().await {
                    tracing::warn!(%error, "failed to disable Cursor harness after server stop");
                }
                if let Err(error) = codex.release().await {
                    tracing::warn!(%error, "failed to release the Codex config after server stop");
                }
                if let Err(error) = claude_code.release().await {
                    tracing::warn!(%error, "failed to release the Claude Code settings after server stop");
                }
                if let Err(error) = antigravity.release().await {
                    tracing::warn!(%error, "failed to release the Antigravity config after server stop");
                }
                if let Err(error) = devin.release().await {
                    tracing::warn!(%error, "failed to release the Devin config after server stop");
                }
                result?
            },
            () = shutdown.cancelled() => {
                api_tunnel.shutdown().await;
                remote.shutdown().await;
                headroom.shutdown().await;
                if let Err(error) = harness.disable().await {
                    tracing::warn!(%error, "failed to disable Cursor harness during shutdown");
                }
                if let Err(error) = codex.release().await {
                    tracing::warn!(%error, "failed to release the Codex config during shutdown");
                }
                if let Err(error) = claude_code.release().await {
                    tracing::warn!(%error, "failed to release the Claude Code settings during shutdown");
                }
                if let Err(error) = antigravity.release().await {
                    tracing::warn!(%error, "failed to release the Antigravity config during shutdown");
                }
                if let Err(error) = devin.release().await {
                    tracing::warn!(%error, "failed to release the Devin config during shutdown");
                }
                registry.shutdown().await;
                match tokio::time::timeout(Duration::from_secs(10), &mut server).await {
                    Ok(result) => result?,
                    Err(_) => tracing::warn!("graceful shutdown timed out; forcing server close"),
                }
            }
        }
        Ok(())
    }
}

async fn bind_service_listener(
    requested: SocketAddr,
    allow_random_fallback: bool,
) -> Result<TcpListener> {
    match TcpListener::bind(requested).await {
        Ok(listener) => Ok(listener),
        Err(error) if allow_random_fallback && requested.port() != 0 => {
            tracing::warn!(%requested, %error, "configured service port unavailable; selecting a random port");
            Ok(TcpListener::bind(SocketAddr::new(requested.ip(), 0)).await?)
        }
        Err(error) => Err(error.into()),
    }
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        if let Ok(mut signal) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            signal.recv().await;
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! { _ = ctrl_c => {}, _ = terminate => {} }
}
