//! Implements desktop management endpoints for Phone Remote Control (`/__byok-api__/api/remote/*`).
use axum::{
    extract::{Path, State},
    http::StatusCode,
    Json,
};
use serde::Serialize;

use crate::{
    remote::{PairingCodeInfo, RemoteDeviceInfo, RemoteStatus},
    store::RemoteSettings,
    Result,
};

use super::ControlService;

#[derive(Serialize)]
pub struct DevicesResponse {
    pub devices: Vec<RemoteDeviceInfo>,
}

pub async fn status(State(service): State<ControlService>) -> Result<Json<RemoteStatus>> {
    Ok(Json(service.remote_status().await?))
}

pub async fn get_settings(State(service): State<ControlService>) -> Result<Json<RemoteSettings>> {
    Ok(Json(service.remote_settings().await?))
}

pub async fn update_settings(
    State(service): State<ControlService>,
    Json(settings): Json<RemoteSettings>,
) -> Result<Json<RemoteStatus>> {
    Ok(Json(service.set_remote_settings(settings).await?))
}

pub async fn mint_pair_code(
    State(service): State<ControlService>,
) -> Result<Json<PairingCodeInfo>> {
    Ok(Json(service.mint_remote_pair_code().await?))
}

pub async fn list_devices(State(service): State<ControlService>) -> Result<Json<DevicesResponse>> {
    Ok(Json(DevicesResponse {
        devices: service.remote_devices().await?,
    }))
}

pub async fn revoke_device(
    State(service): State<ControlService>,
    Path(device_id): Path<String>,
) -> Result<StatusCode> {
    service.revoke_remote_device(&device_id).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn approve_device(
    State(service): State<ControlService>,
    Path(device_id): Path<String>,
) -> Result<Json<RemoteDeviceInfo>> {
    Ok(Json(service.approve_remote_device(&device_id).await?))
}

pub async fn reject_device(
    State(service): State<ControlService>,
    Path(device_id): Path<String>,
) -> Result<StatusCode> {
    service.reject_remote_device(&device_id).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn open_agents_window(State(service): State<ControlService>) -> Result<StatusCode> {
    service.open_cursor_agents_window()?;
    Ok(StatusCode::NO_CONTENT)
}
