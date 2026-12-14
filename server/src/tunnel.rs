//! Manages an opt-in Cloudflare Quick Tunnel (`cloudflared`) exposing ONLY the
//! API-key-authenticated external `/v1/*` and `/byok/v1/*` endpoints over a
//! dedicated loopback-only listener so the local management plane is never exposed.
use std::{
    net::SocketAddr,
    path::{Path, PathBuf},
    process::Stdio,
    sync::Arc,
    time::Duration,
};

use futures_util::StreamExt;
use parking_lot::RwLock;
use regex::Regex;
use serde::Serialize;
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
    process::Child,
    sync::Mutex,
};
use tokio_util::sync::CancellationToken;

use crate::{
    config,
    network::NetworkClients,
    store::{ApiTunnelSettings, ExternalApiSettings, Store},
    Error, Result,
};

const TUNNEL_STARTUP_TIMEOUT: Duration = Duration::from_secs(45);
const CLOUDFLARED_DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(300);
/// App-owned `cloudflared` config passed via `--config`. Without it, `cloudflared`
/// loads the user's `~/.cloudflared/config.yml`, whose named-tunnel ingress rules
/// override `--url` and answer every Quick Tunnel request with their catch-all.
const QUICK_TUNNEL_CONFIG_NAME: &str = "cloudflared-quick-tunnel.yml";
const QUICK_TUNNEL_CONFIG: &str = "no-autoupdate: true\n";

/// Public status reported to the desktop UI.
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct ApiTunnelStatus {
    pub enabled: bool,
    pub state: &'static str,
    pub provider: &'static str,
    pub public_url: Option<String>,
    pub api_base_url: Option<String>,
    pub detail: Option<String>,
    pub downloaded_bytes: u64,
    pub total_bytes: Option<u64>,
}

impl ApiTunnelStatus {
    fn disabled() -> Self {
        Self {
            enabled: false,
            state: "disabled",
            provider: "cloudflare",
            public_url: None,
            api_base_url: None,
            detail: None,
            downloaded_bytes: 0,
            total_bytes: None,
        }
    }
}

struct ActiveTunnel {
    cancellation: CancellationToken,
    child: Arc<Mutex<Option<Child>>>,
}

struct TunnelInner {
    store: Store,
    clients: NetworkClients,
    api_router: axum::Router,
    bin_dir: PathBuf,
    status: RwLock<ApiTunnelStatus>,
    active: Mutex<Option<ActiveTunnel>>,
    next_generation: std::sync::atomic::AtomicU64,
}

/// Lifecycle manager for the one-click Cloudflare Quick Tunnel.
#[derive(Clone)]
pub struct ApiTunnelRuntime {
    inner: Arc<TunnelInner>,
}

impl ApiTunnelRuntime {
    pub fn new(store: Store, clients: NetworkClients, api_router: axum::Router) -> Result<Self> {
        let bin_dir = config::managed_data_dir()?.join("bin");
        Ok(Self::with_bin_dir(store, clients, api_router, bin_dir))
    }

    pub fn with_bin_dir(
        store: Store,
        clients: NetworkClients,
        api_router: axum::Router,
        bin_dir: PathBuf,
    ) -> Self {
        Self {
            inner: Arc::new(TunnelInner {
                store,
                clients,
                api_router,
                bin_dir,
                status: RwLock::new(ApiTunnelStatus::disabled()),
                active: Mutex::new(None),
                next_generation: std::sync::atomic::AtomicU64::new(1),
            }),
        }
    }

    pub fn status(&self) -> ApiTunnelStatus {
        self.inner.status.read().clone()
    }

    /// Restores the tunnel on server boot if the user left it enabled.
    pub async fn start_from_persisted(&self) -> Result<()> {
        let settings = self.inner.store.api_tunnel_settings().await?;
        if settings.enabled {
            let _ = self.apply(settings).await?;
        }
        Ok(())
    }

    /// Enables or disables the public API tunnel.
    ///
    /// Enabling automatically ensures the External API is turned on with a
    /// generated API key if none is configured yet, then starts binary download
    /// (when needed) and `cloudflared` in the background so the control request
    /// returns immediately while the UI polls status until the public URL is live.
    pub async fn apply(&self, settings: ApiTunnelSettings) -> Result<ApiTunnelStatus> {
        self.inner.store.set_api_tunnel_settings(settings).await?;
        if !settings.enabled {
            self.stop_active().await;
            *self.inner.status.write() = ApiTunnelStatus::disabled();
            return Ok(self.status());
        }

        self.ensure_external_api_ready().await?;

        // If a tunnel is already running or starting, return its current status.
        {
            let current = self.inner.status.read().clone();
            if current.enabled && matches!(current.state, "downloading" | "starting" | "running") {
                return Ok(current);
            }
        }

        self.stop_active().await;

        let generation = self
            .inner
            .next_generation
            .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        let cancellation = CancellationToken::new();
        let child = Arc::new(Mutex::new(None));
        {
            let mut active = self.inner.active.lock().await;
            *active = Some(ActiveTunnel {
                cancellation: cancellation.clone(),
                child: child.clone(),
            });
        }

        *self.inner.status.write() = ApiTunnelStatus {
            enabled: true,
            state: "starting",
            provider: "cloudflare",
            public_url: None,
            api_base_url: None,
            detail: Some("Preparing Cloudflare Quick Tunnel...".into()),
            downloaded_bytes: 0,
            total_bytes: None,
        };

        let runtime = self.clone();
        tokio::spawn(async move {
            runtime
                .run_tunnel_task(generation, cancellation, child)
                .await;
        });

        Ok(self.status())
    }

    /// Stops any active tunnel and loopback listener during server shutdown.
    pub async fn shutdown(&self) {
        self.stop_active().await;
    }

    async fn ensure_external_api_ready(&self) -> Result<()> {
        let mut ext = self.inner.store.external_api_settings().await?;
        let mut changed = false;
        if ext.api_key.trim().is_empty() {
            ext.api_key = generate_api_key();
            changed = true;
        }
        if !ext.enabled {
            ext.enabled = true;
            changed = true;
        }
        if changed {
            let _: ExternalApiSettings = self.inner.store.set_external_api_settings(ext).await?;
        }
        Ok(())
    }

    async fn stop_active(&self) {
        let previous = self.inner.active.lock().await.take();
        if let Some(active) = previous {
            active.cancellation.cancel();
            if let Some(mut child) = active.child.lock().await.take() {
                let _ = child.kill().await;
                let _ = child.wait().await;
            }
        }
    }

    fn is_current(&self, generation: u64, cancellation: &CancellationToken) -> bool {
        if cancellation.is_cancelled() {
            return false;
        }
        self.inner
            .next_generation
            .load(std::sync::atomic::Ordering::Acquire)
            == generation + 1
    }

    fn update_status(
        &self,
        generation: u64,
        cancellation: &CancellationToken,
        mutate: impl FnOnce(&mut ApiTunnelStatus),
    ) {
        if !self.is_current(generation, cancellation) {
            return;
        }
        let mut status = self.inner.status.write();
        mutate(&mut status);
    }

    async fn run_tunnel_task(
        self,
        generation: u64,
        cancellation: CancellationToken,
        child_slot: Arc<Mutex<Option<Child>>>,
    ) {
        let binary = match self.ensure_cloudflared(generation, &cancellation).await {
            Ok(path) => path,
            Err(error) => {
                if !cancellation.is_cancelled() {
                    tracing::warn!(%error, "cloudflared preparation failed");
                    self.update_status(generation, &cancellation, |status| {
                        status.state = "failed";
                        status.detail = Some(error.to_string());
                    });
                }
                return;
            }
        };

        if cancellation.is_cancelled() {
            return;
        }

        // Bind a dedicated loopback-only listener serving ONLY the authenticated API routes.
        let listener = match TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0))).await {
            Ok(listener) => listener,
            Err(error) => {
                self.update_status(generation, &cancellation, |status| {
                    status.state = "failed";
                    status.detail = Some(format!("Failed to bind local tunnel bridge: {error}"));
                });
                return;
            }
        };
        let local_addr = match listener.local_addr() {
            Ok(addr) => addr,
            Err(error) => {
                self.update_status(generation, &cancellation, |status| {
                    status.state = "failed";
                    status.detail = Some(format!("Failed to read local tunnel address: {error}"));
                });
                return;
            }
        };

        let config_path = self.inner.bin_dir.join(QUICK_TUNNEL_CONFIG_NAME);
        let written = async {
            tokio::fs::create_dir_all(&self.inner.bin_dir).await?;
            tokio::fs::write(&config_path, QUICK_TUNNEL_CONFIG).await
        };
        if let Err(error) = written.await {
            self.update_status(generation, &cancellation, |status| {
                status.state = "failed";
                status.detail = Some(format!("Failed to write cloudflared config: {error}"));
            });
            return;
        }

        let server_cancel = cancellation.clone();
        let router = self.inner.api_router.clone();
        let server_task = tokio::spawn(async move {
            let _ = axum::serve(listener, router)
                .with_graceful_shutdown(async move {
                    server_cancel.cancelled().await;
                })
                .await;
        });

        self.update_status(generation, &cancellation, |status| {
            status.state = "starting";
            status.detail = Some("Connecting to Cloudflare edge...".into());
        });

        let mut command = tokio::process::Command::new(&binary);
        command
            .arg("tunnel")
            .arg("--config")
            .arg(&config_path)
            .args([
                "--no-autoupdate",
                "--protocol",
                "http2",
                "--url",
                &format!("http://{local_addr}"),
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        #[cfg(windows)]
        command.creation_flags(0x0800_0000);

        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(error) => {
                server_task.abort();
                self.update_status(generation, &cancellation, |status| {
                    status.state = "failed";
                    status.detail = Some(format!("Failed to start cloudflared: {error}"));
                });
                return;
            }
        };

        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        *child_slot.lock().await = Some(child);

        let (url_tx, mut url_rx) = tokio::sync::mpsc::channel::<String>(4);
        let last_log = Arc::new(Mutex::new(None::<String>));

        let spawn_reader = |reader_stream: Option<Box<dyn tokio::io::AsyncRead + Unpin + Send>>,
                            tx: tokio::sync::mpsc::Sender<String>,
                            log_slot: Arc<Mutex<Option<String>>>| {
            tokio::spawn(async move {
                let Some(stream) = reader_stream else {
                    return;
                };
                let mut lines = BufReader::new(stream).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    let trimmed = line.trim();
                    if !trimmed.is_empty() {
                        *log_slot.lock().await = Some(trimmed.chars().take(240).collect());
                    }
                    if let Some(url) = extract_trycloudflare_url(&line) {
                        let _ = tx.send(url).await;
                    }
                }
            });
        };

        spawn_reader(
            stdout.map(|s| Box::new(s) as Box<dyn tokio::io::AsyncRead + Unpin + Send>),
            url_tx.clone(),
            last_log.clone(),
        );
        spawn_reader(
            stderr.map(|s| Box::new(s) as Box<dyn tokio::io::AsyncRead + Unpin + Send>),
            url_tx,
            last_log.clone(),
        );

        let startup = tokio::select! {
            () = cancellation.cancelled() => None,
            res = tokio::time::timeout(TUNNEL_STARTUP_TIMEOUT, url_rx.recv()) => {
                match res {
                    Ok(Some(url)) => Some(Ok(url)),
                    Ok(None) => Some(Err("cloudflared exited before returning a tunnel URL".to_owned())),
                    Err(_) => Some(Err("Timed out waiting for Cloudflare Quick Tunnel URL".to_owned())),
                }
            }
        };

        match startup {
            None => {
                server_task.abort();
                return;
            }
            Some(Err(reason)) => {
                let detail = match last_log.lock().await.clone() {
                    Some(log) if !log.is_empty() => format!("{reason}: {log}"),
                    _ => reason,
                };
                if let Some(mut proc) = child_slot.lock().await.take() {
                    let _ = proc.kill().await;
                    let _ = proc.wait().await;
                }
                server_task.abort();
                self.update_status(generation, &cancellation, |status| {
                    status.state = "failed";
                    status.public_url = None;
                    status.api_base_url = None;
                    status.detail = Some(detail);
                });
                return;
            }
            Some(Ok(public_url)) => {
                let api_base_url = format!("{public_url}/v1");
                tracing::info!(%public_url, %local_addr, "Cloudflare API tunnel is running");
                self.update_status(generation, &cancellation, |status| {
                    status.state = "running";
                    status.public_url = Some(public_url);
                    status.api_base_url = Some(api_base_url);
                    status.detail = None;
                });
            }
        }

        // Keep monitoring the child process until cancelled or exited.
        loop {
            tokio::select! {
                () = cancellation.cancelled() => {
                    if let Some(mut proc) = child_slot.lock().await.take() {
                        let _ = proc.kill().await;
                        let _ = proc.wait().await;
                    }
                    server_task.abort();
                    return;
                }
                () = tokio::time::sleep(Duration::from_secs(2)) => {
                    let exited = {
                        let mut guard = child_slot.lock().await;
                        match guard.as_mut() {
                            Some(proc) => match proc.try_wait() {
                                Ok(Some(exit_status)) => {
                                    *guard = None;
                                    Some(format!("cloudflared exited ({exit_status})"))
                                }
                                Ok(None) => None,
                                Err(error) => {
                                    *guard = None;
                                    Some(format!("cloudflared process error: {error}"))
                                }
                            },
                            None => Some("cloudflared stopped unexpectedly".into()),
                        }
                    };
                    if let Some(reason) = exited {
                        server_task.abort();
                        let detail = match last_log.lock().await.clone() {
                            Some(log) if !log.is_empty() => format!("{reason}: {log}"),
                            _ => reason,
                        };
                        tracing::warn!(%detail, "Cloudflare API tunnel exited unexpectedly");
                        self.update_status(generation, &cancellation, |status| {
                            status.state = "failed";
                            status.public_url = None;
                            status.api_base_url = None;
                            status.detail = Some(detail);
                        });
                        return;
                    }
                }
            }
        }
    }

    async fn ensure_cloudflared(
        &self,
        generation: u64,
        cancellation: &CancellationToken,
    ) -> Result<PathBuf> {
        let managed_path = self.inner.bin_dir.join(cloudflared_binary_name());
        if is_executable_file(&managed_path) {
            return Ok(managed_path);
        }
        if let Some(system_bin) = find_in_path(cloudflared_binary_name()) {
            return Ok(system_bin);
        }

        let asset = cloudflared_asset().ok_or_else(|| {
            Error::Config(format!(
                "automatic cloudflared download is not supported on {}/{}",
                std::env::consts::OS,
                std::env::consts::ARCH
            ))
        })?;

        self.update_status(generation, cancellation, |status| {
            status.state = "downloading";
            status.detail = Some("Downloading cloudflared...".into());
            status.downloaded_bytes = 0;
            status.total_bytes = None;
        });

        tokio::fs::create_dir_all(&self.inner.bin_dir).await?;
        let client = self.inner.clients.default_client().await?;
        let response = client
            .get(asset.url)
            .timeout(CLOUDFLARED_DOWNLOAD_TIMEOUT)
            .send()
            .await?;
        if !response.status().is_success() {
            return Err(Error::Provider(format!(
                "failed to download cloudflared (HTTP {})",
                response.status()
            )));
        }
        let total = response.content_length();
        self.update_status(generation, cancellation, |status| {
            status.total_bytes = total;
        });

        let download_path = self
            .inner
            .bin_dir
            .join(format!("cloudflared-download-{}.tmp", uuid::Uuid::new_v4()));
        let mut file = tokio::fs::File::create(&download_path).await?;
        let mut stream = response.bytes_stream();
        let mut downloaded: u64 = 0;

        while let Some(chunk) = tokio::select! {
            () = cancellation.cancelled() => {
                drop(file);
                let _ = tokio::fs::remove_file(&download_path).await;
                return Err(Error::Cancelled);
            }
            item = stream.next() => item,
        } {
            let chunk = chunk?;
            file.write_all(&chunk).await?;
            downloaded = downloaded.saturating_add(chunk.len() as u64);
            self.update_status(generation, cancellation, |status| {
                status.downloaded_bytes = downloaded;
            });
        }
        file.flush().await?;
        drop(file);

        if downloaded < 1024 * 1024 {
            let _ = tokio::fs::remove_file(&download_path).await;
            return Err(Error::Provider(
                "downloaded cloudflared binary appears incomplete".into(),
            ));
        }

        if asset.is_tgz {
            let extract_dir = self
                .inner
                .bin_dir
                .join(format!("cloudflared-extract-{}", uuid::Uuid::new_v4()));
            tokio::fs::create_dir_all(&extract_dir).await?;
            let status = tokio::process::Command::new("tar")
                .args(["-xzf"])
                .arg(&download_path)
                .arg("-C")
                .arg(&extract_dir)
                .status()
                .await;
            let _ = tokio::fs::remove_file(&download_path).await;
            let status = status?;
            if !status.success() {
                let _ = tokio::fs::remove_dir_all(&extract_dir).await;
                return Err(Error::Provider(format!(
                    "failed to extract cloudflared archive ({status})"
                )));
            }
            let extracted_bin = extract_dir.join("cloudflared");
            if !extracted_bin.is_file() {
                let _ = tokio::fs::remove_dir_all(&extract_dir).await;
                return Err(Error::Provider(
                    "cloudflared binary missing from downloaded archive".into(),
                ));
            }
            let _ = tokio::fs::remove_file(&managed_path).await;
            tokio::fs::rename(&extracted_bin, &managed_path).await?;
            let _ = tokio::fs::remove_dir_all(&extract_dir).await;
        } else {
            let _ = tokio::fs::remove_file(&managed_path).await;
            tokio::fs::rename(&download_path, &managed_path).await?;
        }

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = tokio::fs::metadata(&managed_path).await?.permissions();
            perms.set_mode(0o755);
            tokio::fs::set_permissions(&managed_path, perms).await?;
        }

        tracing::info!(path = %managed_path.display(), bytes = downloaded, "cloudflared downloaded");
        Ok(managed_path)
    }
}

struct CloudflaredAsset {
    url: &'static str,
    is_tgz: bool,
}

fn cloudflared_asset() -> Option<CloudflaredAsset> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("windows", "x86_64" | "aarch64") => Some(CloudflaredAsset {
            url: "https://github.com/cloudflare/cloudflared/releases/latest/download/cloudflared-windows-amd64.exe",
            is_tgz: false,
        }),
        ("windows", "x86") => Some(CloudflaredAsset {
            url: "https://github.com/cloudflare/cloudflared/releases/latest/download/cloudflared-windows-386.exe",
            is_tgz: false,
        }),
        ("linux", "x86_64") => Some(CloudflaredAsset {
            url: "https://github.com/cloudflare/cloudflared/releases/latest/download/cloudflared-linux-amd64",
            is_tgz: false,
        }),
        ("linux", "aarch64") => Some(CloudflaredAsset {
            url: "https://github.com/cloudflare/cloudflared/releases/latest/download/cloudflared-linux-arm64",
            is_tgz: false,
        }),
        ("macos", "aarch64") => Some(CloudflaredAsset {
            url: "https://github.com/cloudflare/cloudflared/releases/latest/download/cloudflared-darwin-arm64.tgz",
            is_tgz: true,
        }),
        ("macos", "x86_64") => Some(CloudflaredAsset {
            url: "https://github.com/cloudflare/cloudflared/releases/latest/download/cloudflared-darwin-amd64.tgz",
            is_tgz: true,
        }),
        _ => None,
    }
}

fn cloudflared_binary_name() -> &'static str {
    if cfg!(windows) {
        "cloudflared.exe"
    } else {
        "cloudflared"
    }
}

fn is_executable_file(path: &Path) -> bool {
    path.metadata()
        .map(|meta| meta.is_file() && meta.len() > 0)
        .unwrap_or(false)
}

fn find_in_path(binary: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(binary);
        if is_executable_file(&candidate) {
            return Some(candidate);
        }
    }
    None
}

fn generate_api_key() -> String {
    let mut bytes = [0_u8; 24];
    let first = uuid::Uuid::new_v4();
    let second = uuid::Uuid::new_v4();
    bytes[..16].copy_from_slice(first.as_bytes());
    bytes[16..].copy_from_slice(&second.as_bytes()[..8]);
    format!("kb-{}", hex::encode(bytes))
}

pub fn extract_trycloudflare_url(line: &str) -> Option<String> {
    static PATTERN: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    let regex = PATTERN.get_or_init(|| {
        Regex::new(r"https://[a-zA-Z0-9-]+\.trycloudflare\.com").expect("valid trycloudflare regex")
    });
    regex
        .find(line)
        .map(|matched| matched.as_str().trim_end_matches('/').to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_trycloudflare_url_from_banner_output() {
        let banner =
            "2026-12-09T14:00:00Z INF |  https://bright-solar-ridge-42.trycloudflare.com  |";
        assert_eq!(
            extract_trycloudflare_url(banner).as_deref(),
            Some("https://bright-solar-ridge-42.trycloudflare.com")
        );
        assert_eq!(extract_trycloudflare_url("no url here"), None);
        assert_eq!(
            extract_trycloudflare_url("https://example.com/trycloudflare"),
            None
        );
    }

    #[test]
    fn generates_distinct_prefixed_api_keys() {
        let first = generate_api_key();
        let second = generate_api_key();
        assert!(first.starts_with("kb-"));
        assert_eq!(first.len(), 3 + 48);
        assert_ne!(first, second);
    }

    #[tokio::test]
    async fn enabling_tunnel_auto_enables_external_api_and_generates_key() {
        let dir = tempfile::tempdir().unwrap();
        let url = format!("sqlite://{}", dir.path().join("tunnel.db").display());
        let store = Store::connect(&url).await.unwrap();
        let clients = NetworkClients::new(store.clone());
        let runtime = ApiTunnelRuntime::with_bin_dir(
            store.clone(),
            clients,
            axum::Router::new(),
            dir.path().join("bin"),
        );

        assert!(!store.external_api_settings().await.unwrap().enabled);
        runtime.ensure_external_api_ready().await.unwrap();
        let ext = store.external_api_settings().await.unwrap();
        assert!(ext.enabled);
        assert!(ext.api_key.starts_with("kb-"));
    }
}
