//! Implements local application control endpoints.
use axum::{extract::State, Json};

use crate::{
    local_app::{
        AntigravityHarnessStatus, ClaudeCodeHarnessStatus, CodexHarnessStatus, CursorHarnessStatus,
        DevinHarnessStatus, SetEnabled,
    },
    Result,
};

use super::ControlService;

pub async fn codex_status(
    State(service): State<ControlService>,
) -> Result<Json<CodexHarnessStatus>> {
    Ok(Json(service.codex_harness().status().await?))
}

pub async fn set_codex_enabled(
    State(service): State<ControlService>,
    Json(input): Json<SetEnabled>,
) -> Result<Json<CodexHarnessStatus>> {
    Ok(Json(
        service.codex_harness().set_enabled(input.enabled).await?,
    ))
}

pub async fn claude_code_status(
    State(service): State<ControlService>,
) -> Result<Json<ClaudeCodeHarnessStatus>> {
    Ok(Json(service.claude_code_harness().status().await?))
}

pub async fn set_claude_code_enabled(
    State(service): State<ControlService>,
    Json(input): Json<SetEnabled>,
) -> Result<Json<ClaudeCodeHarnessStatus>> {
    Ok(Json(
        service
            .claude_code_harness()
            .set_enabled(input.enabled)
            .await?,
    ))
}

pub async fn antigravity_status(
    State(service): State<ControlService>,
) -> Result<Json<AntigravityHarnessStatus>> {
    Ok(Json(service.antigravity_harness().status().await?))
}

pub async fn set_antigravity_enabled(
    State(service): State<ControlService>,
    Json(input): Json<SetEnabled>,
) -> Result<Json<AntigravityHarnessStatus>> {
    Ok(Json(
        service
            .antigravity_harness()
            .set_enabled(input.enabled)
            .await?,
    ))
}

#[derive(serde::Deserialize)]
pub struct SetAntigravityModels {
    pub selected_models: Vec<String>,
}

pub async fn set_antigravity_models(
    State(service): State<ControlService>,
    Json(input): Json<SetAntigravityModels>,
) -> Result<Json<AntigravityHarnessStatus>> {
    Ok(Json(
        service
            .antigravity_harness()
            .set_models(input.selected_models)
            .await?,
    ))
}

pub async fn devin_status(
    State(service): State<ControlService>,
) -> Result<Json<DevinHarnessStatus>> {
    Ok(Json(service.devin_harness().status().await?))
}

pub async fn set_devin_enabled(
    State(service): State<ControlService>,
    Json(input): Json<SetEnabled>,
) -> Result<Json<DevinHarnessStatus>> {
    Ok(Json(
        service.devin_harness().set_enabled(input.enabled).await?,
    ))
}

pub async fn status(State(service): State<ControlService>) -> Result<Json<CursorHarnessStatus>> {
    Ok(Json(service.cursor_harness().status().await?))
}

pub async fn initialize_ca(
    State(service): State<ControlService>,
) -> Result<Json<CursorHarnessStatus>> {
    Ok(Json(service.cursor_harness().initialize_ca().await?))
}

pub async fn set_enabled(
    State(service): State<ControlService>,
    Json(input): Json<SetEnabled>,
) -> Result<Json<CursorHarnessStatus>> {
    Ok(Json(
        service.cursor_harness().set_enabled(input.enabled).await?,
    ))
}
