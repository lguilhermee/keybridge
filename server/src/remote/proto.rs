//! Wire-accurate protobuf definitions for `aiserver.v1.RemoteAgentHostPresenceService`
//! extracted from Cursor 3.33.34 ("Grok Build").
use prost::{Enumeration, Message};

pub const METHOD_TUNNEL_SETTINGS: &str = "/cursor.remote-agent-host/TunnelSettings";
pub const METHOD_WINDOW_UPDATE: &str = "/cursor.remote-agent-host/WindowUpdate";
pub const METHOD_HEARTBEAT: &str = "/cursor.remote-agent-host/Heartbeat";
pub const METHOD_CANCEL_REQUEST: &str = "/cursor.remote-agent-host/CancelRequest";
pub const METHOD_CONTROLLER_CHALLENGES_CHANGED: &str =
    "/cursor.remote-agent-host/ControllerChallengesChanged";
pub const METHOD_GO_AWAY: &str = "/cursor.remote-agent-host/GoAway";

pub const PRESENCE_SERVICE_PREFIX: &str = "/aiserver.v1.RemoteAgentHostPresenceService/";
pub const CONNECT_TARGET_PATH: &str = "/aiserver.v1.RemoteAgentHostPresenceService/ConnectTarget";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Enumeration)]
#[repr(i32)]
pub enum RemoteAgentHostFrameKind {
    Unspecified = 0,
    Request = 1,
    Response = 2,
    Error = 3,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Enumeration)]
#[repr(i32)]
pub enum RemoteAgentHostControllerMethod {
    Unspecified = 0,
    ListSessions = 1,
    WatchSessions = 2,
    AttachSession = 3,
    GetSessionBlobs = 4,
    SendMessage = 5,
    InterruptTurn = 6,
    CancelQueuedTurn = 7,
    CreateSession = 8,
    RespondToInteraction = 9,
    ListWorkspaces = 10,
    SendAction = 12,
    ReadFile = 13,
    ListSkills = 14,
    ReorderQueuedTurns = 15,
    EditQueuedTurn = 16,
}

impl RemoteAgentHostControllerMethod {
    pub fn agent_host_rpc_path(self) -> Option<&'static str> {
        match self {
            Self::ListSessions => Some("/agent.v1.AgentHostService/ListSessions"),
            Self::WatchSessions => Some("/agent.v1.AgentHostService/WatchSessions"),
            Self::AttachSession => Some("/agent.v1.AgentHostService/AttachSession"),
            Self::GetSessionBlobs => Some("/agent.v1.AgentHostService/GetSessionBlobs"),
            Self::SendMessage => Some("/agent.v1.AgentHostService/SendMessage"),
            Self::InterruptTurn => Some("/agent.v1.AgentHostService/InterruptTurn"),
            Self::CancelQueuedTurn => Some("/agent.v1.AgentHostService/CancelQueuedTurn"),
            Self::CreateSession => Some("/agent.v1.AgentHostService/CreateSession"),
            Self::RespondToInteraction => Some("/agent.v1.AgentHostService/RespondToInteraction"),
            Self::ListWorkspaces => Some("/agent.v1.AgentHostService/ListWorkspaces"),
            Self::SendAction => Some("/agent.v1.AgentHostService/SendAction"),
            Self::ReadFile => Some("/agent.v1.AgentHostService/ReadFile"),
            Self::ListSkills => Some("/agent.v1.AgentHostService/ListSkills"),
            Self::ReorderQueuedTurns => Some("/agent.v1.AgentHostService/ReorderQueuedTurns"),
            Self::EditQueuedTurn => Some("/agent.v1.AgentHostService/EditQueuedTurn"),
            Self::Unspecified => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Enumeration)]
#[repr(i32)]
pub enum RemoteAgentHostTargetPresence {
    Unspecified = 0,
    Online = 1,
    Offline = 2,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Enumeration)]
#[repr(i32)]
pub enum RemoteAgentHostControllerPairing {
    Unspecified = 0,
    Paired = 1,
    Pending = 2,
    Unpaired = 3,
    Revoked = 4,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Enumeration)]
#[repr(i32)]
pub enum RemoteControlV2RegistrationState {
    Unspecified = 0,
    NotEnrolled = 1,
    Enabled = 2,
    Disabled = 3,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Enumeration)]
#[repr(i32)]
pub enum RemoteControlV2RegistrationReason {
    Unspecified = 0,
    Manual = 1,
    Automatic = 2,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Enumeration)]
#[repr(i32)]
pub enum RemoteAgentHostDisabledReason {
    Unspecified = 0,
    Disabled = 1,
    KeyMismatch = 2,
    Keyless = 3,
    Retired = 4,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Enumeration)]
#[repr(i32)]
pub enum ControllerTrustStatus {
    Unspecified = 0,
    Pending = 1,
    Trusted = 2,
    Revoked = 3,
    Rejected = 4,
    None = 5,
}

#[derive(Clone, PartialEq, Message)]
pub struct RemoteControlV2Policy {
    #[prost(bool, optional, tag = "1")]
    pub enabled: Option<bool>,
    #[prost(bool, optional, tag = "2")]
    pub automatic_registration_enabled: Option<bool>,
    #[prost(bool, optional, tag = "3")]
    pub available: Option<bool>,
    #[prost(bool, optional, tag = "4")]
    pub automatic_registration_released: Option<bool>,
    #[prost(string, optional, tag = "5")]
    pub remote_control_denying_org_name: Option<String>,
    #[prost(string, optional, tag = "6")]
    pub automatic_registration_denying_org_name: Option<String>,
}

#[derive(Clone, PartialEq, Message)]
pub struct RemoteControlV2UserSettings {
    #[prost(bool, optional, tag = "2")]
    pub automatic_registration_enabled: Option<bool>,
}

#[derive(Clone, PartialEq, Message)]
pub struct GetRemoteControlV2UserSettingsRequest {}

#[derive(Clone, PartialEq, Message)]
pub struct GetRemoteControlV2UserSettingsResponse {
    #[prost(message, optional, tag = "1")]
    pub settings: Option<RemoteControlV2UserSettings>,
    #[prost(message, optional, tag = "2")]
    pub policy: Option<RemoteControlV2Policy>,
}

#[derive(Clone, PartialEq, Message)]
pub struct UpdateRemoteControlV2UserSettingsRequest {
    #[prost(message, optional, tag = "1")]
    pub settings: Option<RemoteControlV2UserSettings>,
}

#[derive(Clone, PartialEq, Message)]
pub struct UpdateRemoteControlV2UserSettingsResponse {
    #[prost(message, optional, tag = "1")]
    pub settings: Option<RemoteControlV2UserSettings>,
    #[prost(message, optional, tag = "2")]
    pub policy: Option<RemoteControlV2Policy>,
}

#[derive(Clone, PartialEq, Message)]
pub struct RemoteAgentHostFrame {
    #[prost(string, tag = "1")]
    pub id: String,
    #[prost(string, tag = "2")]
    pub method: String,
    #[prost(bytes = "vec", tag = "3")]
    pub data: Vec<u8>,
    #[prost(int32, tag = "4")]
    pub kind: i32,
    #[prost(string, tag = "5")]
    pub error: String,
}

#[derive(Clone, PartialEq, Message)]
pub struct RemoteAgentHostTunnelSettings {
    #[prost(uint32, tag = "1")]
    pub protocol_revision: u32,
    #[prost(uint32, tag = "2")]
    pub initial_window_bytes: u32,
    #[prost(uint32, tag = "3")]
    pub initial_window_frames: u32,
    #[prost(bool, tag = "4")]
    pub pushes_controller_challenges_on_connect: bool,
}

#[derive(Clone, PartialEq, Message)]
pub struct RemoteAgentHostWindowUpdate {
    #[prost(uint32, tag = "1")]
    pub bytes: u32,
    #[prost(uint32, tag = "2")]
    pub frames: u32,
}

#[derive(Clone, PartialEq, Message)]
pub struct SharedRemoteAgentHostTarget {
    #[prost(string, tag = "1")]
    pub target_id: String,
    #[prost(string, tag = "2")]
    pub display_name: String,
    #[prost(string, tag = "3")]
    pub agent_host_version: String,
    #[prost(int32, tag = "4")]
    pub presence: i32,
    #[prost(int32, tag = "5")]
    pub enrollment_generation: i32,
    #[prost(int32, tag = "6")]
    pub controller_pairing: i32,
    #[prost(int64, optional, tag = "7")]
    pub reset_at_ms: Option<i64>,
}

#[derive(Clone, PartialEq, Message)]
pub struct ListSharedTargetsRequest {
    #[prost(int32, tag = "1")]
    pub page_size: i32,
    #[prost(string, tag = "2")]
    pub page_token: String,
    #[prost(string, tag = "3")]
    pub controller_thumbprint: String,
}

#[derive(Clone, PartialEq, Message)]
pub struct ListSharedTargetsResponse {
    #[prost(message, repeated, tag = "1")]
    pub targets: Vec<SharedRemoteAgentHostTarget>,
    #[prost(string, tag = "2")]
    pub next_page_token: String,
    #[prost(message, repeated, tag = "3")]
    pub recently_reset_targets: Vec<SharedRemoteAgentHostTarget>,
}

#[derive(Clone, PartialEq, Message)]
pub struct EnableSharedTargetRequest {
    #[prost(string, tag = "1")]
    pub target_id: String,
    #[prost(string, tag = "2")]
    pub display_name: String,
    #[prost(string, tag = "3")]
    pub agent_host_version: String,
    #[prost(int32, optional, tag = "4")]
    pub registration_reason: Option<i32>,
    #[prost(string, optional, tag = "5")]
    pub public_key_jwk: Option<String>,
}

#[derive(Clone, PartialEq, Message)]
pub struct EnableSharedTargetResponse {
    #[prost(int32, tag = "1")]
    pub enrollment_generation: i32,
    #[prost(string, optional, tag = "2")]
    pub display_name: Option<String>,
}

#[derive(Clone, PartialEq, Message)]
pub struct RevokeSharedTargetRequest {
    #[prost(string, tag = "1")]
    pub target_id: String,
    #[prost(int32, optional, tag = "2")]
    pub expected_enrollment_generation: Option<i32>,
}

#[derive(Clone, PartialEq, Message)]
pub struct RevokeSharedTargetResponse {
    #[prost(int32, tag = "1")]
    pub affected_generation: i32,
    #[prost(int32, tag = "2")]
    pub current_generation: i32,
}

#[derive(Clone, PartialEq, Message)]
pub struct GetSharedTargetRegistrationStateRequest {
    #[prost(string, tag = "1")]
    pub target_id: String,
}

#[derive(Clone, PartialEq, Message)]
pub struct GetSharedTargetRegistrationStateResponse {
    #[prost(int32, tag = "1")]
    pub state: i32,
    #[prost(int32, optional, tag = "2")]
    pub enrollment_generation: Option<i32>,
    #[prost(bool, optional, tag = "3")]
    pub has_enrollment_history: Option<bool>,
}

#[derive(Clone, PartialEq, Message)]
pub struct TrustControllerRequest {
    #[prost(string, tag = "1")]
    pub public_key_jwk: String,
    #[prost(string, tag = "2")]
    pub label: String,
    #[prost(string, tag = "3")]
    pub target_id: String,
    #[prost(string, optional, tag = "5")]
    pub pairing_proof: Option<String>,
}

#[derive(Clone, PartialEq, Message)]
pub struct TrustControllerResponse {
    #[prost(int32, tag = "1")]
    pub status: i32,
    #[prost(string, tag = "2")]
    pub thumbprint: String,
    #[prost(string, optional, tag = "3")]
    pub challenge_id: Option<String>,
    #[prost(string, tag = "4")]
    pub verification_code: String,
}

#[derive(Clone, PartialEq, Message)]
pub struct GetControllerTrustStatusRequest {
    #[prost(oneof = "get_controller_trust_status_request::Key", tags = "1, 2")]
    pub key: Option<get_controller_trust_status_request::Key>,
    #[prost(string, tag = "3")]
    pub target_id: String,
}

pub mod get_controller_trust_status_request {
    #[derive(Clone, PartialEq, prost::Oneof)]
    pub enum Key {
        #[prost(string, tag = "1")]
        PublicKeyJwk(String),
        #[prost(string, tag = "2")]
        Thumbprint(String),
    }
}

#[derive(Clone, PartialEq, Message)]
pub struct GetControllerTrustStatusResponse {
    #[prost(int32, tag = "1")]
    pub status: i32,
    #[prost(string, tag = "2")]
    pub thumbprint: String,
    #[prost(string, optional, tag = "3")]
    pub challenge_id: Option<String>,
    #[prost(string, tag = "4")]
    pub verification_code: String,
}

#[derive(Clone, PartialEq, Message)]
pub struct ListPendingControllerApprovalsRequest {
    #[prost(string, tag = "1")]
    pub target_id: String,
}

#[derive(Clone, PartialEq, Message)]
pub struct PendingControllerApproval {
    #[prost(string, tag = "1")]
    pub challenge_id: String,
    #[prost(string, tag = "2")]
    pub challenge: String,
    #[prost(string, tag = "3")]
    pub label: String,
    #[prost(string, tag = "4")]
    pub thumbprint: String,
    #[prost(uint32, tag = "5")]
    pub created_at_unix: u32,
    #[prost(string, tag = "6")]
    pub verification_code: String,
    #[prost(string, tag = "7")]
    pub target_id: String,
    #[prost(string, optional, tag = "8")]
    pub pairing_proof: Option<String>,
}

#[derive(Clone, PartialEq, Message)]
pub struct ListPendingControllerApprovalsResponse {
    #[prost(message, repeated, tag = "1")]
    pub approvals: Vec<PendingControllerApproval>,
}

#[derive(Clone, PartialEq, Message)]
pub struct ApproveControllerRequest {
    #[prost(string, tag = "1")]
    pub challenge_id: String,
    #[prost(string, tag = "2")]
    pub signature: String,
}

#[derive(Clone, PartialEq, Message)]
pub struct ApproveControllerResponse {
    #[prost(message, optional, tag = "1")]
    pub controller: Option<TrustedController>,
}

#[derive(Clone, PartialEq, Message)]
pub struct RejectControllerRequest {
    #[prost(string, tag = "1")]
    pub challenge_id: String,
    #[prost(string, tag = "2")]
    pub signature: String,
}

#[derive(Clone, PartialEq, Message)]
pub struct RejectControllerResponse {}

#[derive(Clone, PartialEq, Message)]
pub struct TrustedController {
    #[prost(string, tag = "1")]
    pub thumbprint: String,
    #[prost(string, tag = "2")]
    pub label: String,
    #[prost(uint32, tag = "3")]
    pub created_at_unix: u32,
    #[prost(uint32, tag = "4")]
    pub last_used_at_unix: u32,
    #[prost(string, repeated, tag = "5")]
    pub paired_target_ids: Vec<String>,
}

#[derive(Clone, PartialEq, Message)]
pub struct ListControllersRequest {
    #[prost(string, tag = "1")]
    pub target_id: String,
}

#[derive(Clone, PartialEq, Message)]
pub struct ListControllersResponse {
    #[prost(message, repeated, tag = "1")]
    pub controllers: Vec<TrustedController>,
}

#[derive(Clone, PartialEq, Message)]
pub struct RevokeControllerRequest {
    #[prost(string, tag = "1")]
    pub thumbprint: String,
}

#[derive(Clone, PartialEq, Message)]
pub struct RevokeControllerResponse {}

#[derive(Clone, PartialEq, Message)]
pub struct UnpairControllerRequest {
    #[prost(string, tag = "1")]
    pub thumbprint: String,
    #[prost(string, tag = "2")]
    pub target_id: String,
}

#[derive(Clone, PartialEq, Message)]
pub struct UnpairControllerResponse {}

#[derive(Clone, PartialEq, Message)]
pub struct CallAgentHostRequest {
    #[prost(string, tag = "1")]
    pub target_id: String,
    #[prost(int32, tag = "2")]
    pub method: i32,
    #[prost(bytes = "vec", tag = "3")]
    pub data: Vec<u8>,
}

#[derive(Clone, PartialEq, Message)]
pub struct CallAgentHostResponse {
    #[prost(bytes = "vec", tag = "1")]
    pub data: Vec<u8>,
}

#[derive(Clone, PartialEq, Message)]
pub struct StreamAgentHostRequest {
    #[prost(string, tag = "1")]
    pub target_id: String,
    #[prost(int32, tag = "2")]
    pub method: i32,
    #[prost(bytes = "vec", tag = "3")]
    pub data: Vec<u8>,
}

#[derive(Clone, PartialEq, Message)]
pub struct StreamAgentHostResponse {
    #[prost(bytes = "vec", tag = "1")]
    pub data: Vec<u8>,
    #[prost(bool, tag = "2")]
    pub keepalive: bool,
}
