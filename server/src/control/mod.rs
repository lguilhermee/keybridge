//! Exposes the local control API.
mod auth;
mod calls;
mod combos;
mod harness;
mod models;
mod overview;
mod providers;
mod refusal_fallbacks;
mod remote;
mod service;
mod settings;

use axum::{
    body::{to_bytes, Body},
    extract::State,
    http::{header, header::CONTENT_TYPE, HeaderValue, Method, Request, Response, StatusCode},
    middleware,
    response::Redirect,
    routing::{any, get, post, put},
    Router,
};
use tower_http::{
    cors::{AllowOrigin, CorsLayer},
    services::ServeDir,
};
use url::{Host, Url};

pub use auth::AdminAuth;
pub use service::{
    CallDetail, CallPage, CallSummary, ControlService, DiscoveredModels, LegacyModelImportPreview,
    LegacyModelImportResult, ModelConnectivityResult, ModelDiscoveryInput, ObservabilitySettings,
};

pub fn web_router(service: ControlService, assets: impl AsRef<std::path::Path>) -> Router {
    web_router_with_auth(service, assets, None)
}

pub fn web_router_with_auth(
    service: ControlService,
    assets: impl AsRef<std::path::Path>,
    admin_token: Option<String>,
) -> Router {
    Router::new()
        .route("/", get(|| async { Redirect::temporary("/__byok-api__/") }))
        .nest_service(
            "/__byok-api__",
            ServeDir::new(assets).append_index_html_on_directories(true),
        )
        .merge(api_router_with_auth(service, admin_token))
}

pub fn proxy_web_router(service: ControlService, target: Url) -> Router {
    proxy_web_router_with_auth(service, target, None)
}

pub fn proxy_web_router_with_auth(
    service: ControlService,
    target: Url,
    admin_token: Option<String>,
) -> Router {
    Router::new()
        .route("/", get(|| async { Redirect::temporary("/__byok-api__/") }))
        .merge(frontend_proxy_router(target))
        .merge(api_router_with_auth(service, admin_token))
}

fn frontend_proxy_router(target: Url) -> Router {
    let state = FrontendProxy {
        client: reqwest::Client::new(),
        target: target.as_str().trim_end_matches('/').to_string(),
    };
    Router::new()
        .route("/__byok-api__/", any(proxy_frontend))
        .route("/__byok-api__/{*path}", any(proxy_frontend))
        .with_state(state)
}

#[derive(Clone)]
struct FrontendProxy {
    client: reqwest::Client,
    target: String,
}

async fn proxy_frontend(
    State(proxy): State<FrontendProxy>,
    request: Request<Body>,
) -> Response<Body> {
    let (parts, body) = request.into_parts();
    let path = parts
        .uri
        .path_and_query()
        .map(|value| value.as_str())
        .unwrap_or("/__byok-api__/");
    let mut upstream = proxy
        .client
        .request(parts.method, format!("{}{path}", proxy.target));
    for (name, value) in &parts.headers {
        if name != header::HOST && name != header::CONNECTION {
            upstream = upstream.header(name, value);
        }
    }
    let body = match to_bytes(body, 64 * 1024 * 1024).await {
        Ok(body) => body,
        Err(error) => return proxy_error(error),
    };
    let upstream = match upstream.body(body).send().await {
        Ok(response) => response,
        Err(error) => return proxy_error(error),
    };
    let status = upstream.status();
    let headers = upstream.headers().clone();
    let body = match upstream.bytes().await {
        Ok(body) => body,
        Err(error) => return proxy_error(error),
    };
    let mut response = Response::new(Body::from(body));
    *response.status_mut() = status;
    for (name, value) in &headers {
        if name != header::CONNECTION
            && name != header::TRANSFER_ENCODING
            && name != header::CONTENT_LENGTH
        {
            response.headers_mut().insert(name, value.clone());
        }
    }
    response
}

fn proxy_error(error: impl std::fmt::Display) -> Response<Body> {
    tracing::warn!(%error, "frontend development proxy failed");
    Response::builder()
        .status(StatusCode::BAD_GATEWAY)
        .body(Body::from("frontend development server is unavailable"))
        .expect("static proxy error response")
}

pub fn api_router(service: ControlService) -> Router {
    api_router_with_auth(service, None)
}

pub fn api_router_with_auth(service: ControlService, admin_token: Option<String>) -> Router {
    let auth = AdminAuth::from_token(admin_token);
    let protected = Router::new()
        .route(
            "/__byok-api__/api/models",
            get(models::list)
                .post(models::create)
                .delete(models::remove),
        )
        .route(
            "/__byok-api__/api/combos",
            get(combos::list).post(combos::create),
        )
        .route(
            "/__byok-api__/api/combos/{combo_id}",
            put(combos::update).delete(combos::remove),
        )
        .route(
            "/__byok-api__/api/refusal-fallbacks",
            get(refusal_fallbacks::list).put(refusal_fallbacks::set),
        )
        .route("/__byok-api__/api/models/discover", post(models::discover))
        .route(
            "/__byok-api__/api/models/import-v0049",
            get(models::preview_v0049).post(models::import_v0049),
        )
        .route("/__byok-api__/api/models/order", put(models::reorder))
        .route("/__byok-api__/api/overview", get(overview::get))
        .route(
            "/__byok-api__/api/models/{model_hash}",
            put(models::update),
        )
        .route(
            "/__byok-api__/api/models/{model_hash}/test/{test_id}",
            post(models::test).delete(models::cancel),
        )
        .route("/__byok-api__/api/llm-calls", get(calls::list))
        .route("/__byok-api__/api/llm-calls/{call_id}", get(calls::detail))
        .route("/__byok-api__/api/providers", get(providers::list))
        .route(
            "/__byok-api__/api/providers/runtime",
            get(providers::runtime_status)
                .post(providers::initialize_runtime)
                .delete(providers::cancel_runtime_initialization),
        )
        .route(
            "/__byok-api__/api/providers/oauth/{session_id}/poll",
            post(providers::oauth_poll),
        )
        .route(
            "/__byok-api__/api/providers/{provider_id}",
            axum::routing::delete(providers::remove),
        )
        .route(
            "/__byok-api__/api/providers/{provider_id}/resources/{resource_type}/add/{method_id}/begin",
            post(providers::oauth_begin),
        )
        .route(
            "/__byok-api__/api/providers/{provider_id}/resources/{resource_type}/import",
            post(providers::import),
        )
        .route(
            "/__byok-api__/api/providers/{provider_id}/resources/{resource_type}/export",
            get(providers::export_resources),
        )
        .route(
            "/__byok-api__/api/providers/{provider_id}/resources/{resource_type}/{resource_id}",
            axum::routing::delete(providers::delete_resource),
        )
        .route(
            "/__byok-api__/api/providers/{provider_id}/resources/{resource_type}/{resource_id}/actions/{action_id}",
            post(providers::action),
        )
        .route(
            "/__byok-api__/api/providers/{provider_id}/resources/{resource_type}/{resource_id}/refresh",
            post(providers::refresh_resource),
        )
        .route(
            "/__byok-api__/api/providers/{provider_id}/channels/{channel_id}/models/sync",
            post(providers::sync_models),
        )
        .route(
            "/__byok-api__/api/providers/{provider_id}/channels/{channel_id}/models/enabled",
            put(providers::set_model_enabled),
        )
        .route(
            "/__byok-api__/api/settings/observability",
            get(settings::get).put(settings::update),
        )
        .route(
            "/__byok-api__/api/settings/ports",
            get(settings::get_ports).put(settings::update_ports),
        )
        .route(
            "/__byok-api__/api/settings/external-api",
            get(settings::get_external_api).put(settings::update_external_api),
        )
        .route(
            "/__byok-api__/api/settings/api-tunnel",
            get(settings::get_api_tunnel).put(settings::update_api_tunnel),
        )
        .route(
            "/__byok-api__/api/settings/headroom",
            get(settings::get_headroom).put(settings::update_headroom),
        )
        .route(
            "/__byok-api__/api/settings/headroom/install",
            post(settings::install_headroom),
        )
        .route(
            "/__byok-api__/api/settings/storage/statistics",
            get(settings::get_storage).delete(settings::clear_storage),
        )
        .route(
            "/__byok-api__/api/settings/proxy",
            get(settings::get_proxy).put(settings::update_proxy),
        )
        .route(
            "/__byok-api__/api/settings/tab",
            get(settings::get_tab).put(settings::update_tab),
        )
        .route(
            "/__byok-api__/api/settings/desktop",
            get(settings::get_desktop).put(settings::update_desktop),
        )
        .route(
            "/__byok-api__/api/settings/commit",
            get(settings::get_commit).put(settings::update_commit),
        )
        .route(
            "/__byok-api__/api/settings/image-generation",
            get(settings::get_image_generation).put(settings::update_image_generation),
        )
        .route(
            "/__byok-api__/api/settings/pricing",
            get(settings::get_pricing_settings).put(settings::update_pricing_settings),
        )
        .route(
            "/__byok-api__/api/harness/cursor/status",
            get(harness::status),
        )
        .route(
            "/__byok-api__/api/harness/cursor/ca/initialize",
            post(harness::initialize_ca),
        )
        .route(
            "/__byok-api__/api/harness/cursor/enabled",
            put(harness::set_enabled),
        )
        .route(
            "/__byok-api__/api/harness/codex/status",
            get(harness::codex_status),
        )
        .route(
            "/__byok-api__/api/harness/codex/enabled",
            put(harness::set_codex_enabled),
        )
        .route(
            "/__byok-api__/api/harness/claude-code/status",
            get(harness::claude_code_status),
        )
        .route(
            "/__byok-api__/api/harness/claude-code/enabled",
            put(harness::set_claude_code_enabled),
        )
        .route(
            "/__byok-api__/api/harness/antigravity/status",
            get(harness::antigravity_status),
        )
        .route(
            "/__byok-api__/api/harness/antigravity/enabled",
            put(harness::set_antigravity_enabled),
        )
        .route(
            "/__byok-api__/api/harness/antigravity/models",
            put(harness::set_antigravity_models),
        )
        .route(
            "/__byok-api__/api/harness/devin/status",
            get(harness::devin_status),
        )
        .route(
            "/__byok-api__/api/harness/devin/enabled",
            put(harness::set_devin_enabled),
        )
        .route("/__byok-api__/api/remote/status", get(remote::status))
        .route(
            "/__byok-api__/api/remote/settings",
            get(remote::get_settings).put(remote::update_settings),
        )
        .route(
            "/__byok-api__/api/remote/pair/mint",
            post(remote::mint_pair_code),
        )
        .route(
            "/__byok-api__/api/remote/pair-code",
            post(remote::mint_pair_code),
        )
        .route(
            "/__byok-api__/api/remote/devices",
            get(remote::list_devices),
        )
        .route(
            "/__byok-api__/api/remote/devices/{device_id}",
            axum::routing::delete(remote::revoke_device),
        )
        .route(
            "/__byok-api__/api/remote/devices/{device_id}/approve",
            post(remote::approve_device),
        )
        .route(
            "/__byok-api__/api/remote/devices/{device_id}/reject",
            post(remote::reject_device),
        )
        .route(
            "/__byok-api__/api/remote/approvals/{device_id}/approve",
            post(remote::approve_device),
        )
        .route(
            "/__byok-api__/api/remote/approvals/{device_id}/reject",
            post(remote::reject_device),
        )
        .route(
            "/__byok-api__/api/remote/open-agents-window",
            post(remote::open_agents_window),
        )
        .with_state(service)
        .route_layer(middleware::from_fn_with_state(
            auth.clone(),
            auth::require_admin,
        ));
    auth::router(auth).merge(protected).layer(desktop_cors())
}

fn desktop_cors() -> CorsLayer {
    CorsLayer::new()
        .allow_origin(AllowOrigin::predicate(|origin, _| local_origin(origin)))
        .allow_methods([Method::GET, Method::POST, Method::PUT, Method::DELETE])
        .allow_headers([CONTENT_TYPE, header::ACCEPT_LANGUAGE, header::AUTHORIZATION])
}

fn local_origin(origin: &HeaderValue) -> bool {
    let Ok(origin) = origin.to_str() else {
        return false;
    };
    if origin.eq_ignore_ascii_case("tauri://localhost") {
        return true;
    }
    let Ok(origin) = Url::parse(origin) else {
        return false;
    };
    if !matches!(origin.scheme(), "http" | "https")
        || !origin.username().is_empty()
        || origin.password().is_some()
        || origin.path() != "/"
        || origin.query().is_some()
        || origin.fragment().is_some()
    {
        return false;
    }
    match origin.host() {
        Some(Host::Domain(host)) => {
            host.eq_ignore_ascii_case("localhost") || host.eq_ignore_ascii_case("tauri.localhost")
        }
        Some(Host::Ipv4(address)) => {
            address.is_loopback() || address.is_private() || address.is_link_local()
        }
        Some(Host::Ipv6(address)) => {
            address.is_loopback() || address.is_unique_local() || address.is_unicast_link_local()
        }
        None => false,
    }
}
