//! Minimal prost protobuf definitions for Devin's Connect-RPC (`exa.*`) wire protocol.
//!
//! Field numbers and wire types are verified against Devin Desktop 3.16.16
//! (`extensions/windsurf/dist/extension.js`) and live `devin.exe` v3000.16.16 captures.
use prost::Message;

pub const CHAT_MESSAGE_SOURCE_USER: i32 = 1;
/// In Codeium/Windsurf protobufs, `CHAT_MESSAGE_SOURCE_SYSTEM = 2` carries assistant/model turns.
pub const CHAT_MESSAGE_SOURCE_ASSISTANT: i32 = 2;
pub const CHAT_MESSAGE_SOURCE_TOOL: i32 = 4;
pub const CHAT_MESSAGE_SOURCE_SYSTEM_PROMPT: i32 = 5;

pub const STOP_REASON_STOP_PATTERN: i32 = 2;
pub const STOP_REASON_MAX_TOKENS: i32 = 3;
pub const STOP_REASON_FUNCTION_CALL: i32 = 10;
pub const STOP_REASON_CONTENT_FILTER: i32 = 11;

pub const MODEL_TYPE_CHAT: i32 = 2;

pub const MODEL_PROVIDER_OPENAI: i32 = 2;
pub const MODEL_PROVIDER_ANTHROPIC: i32 = 3;
pub const MODEL_PROVIDER_GOOGLE: i32 = 4;
pub const MODEL_PROVIDER_XAI: i32 = 5;
pub const MODEL_PROVIDER_DEEPSEEK: i32 = 6;
pub const MODEL_PROVIDER_MOONSHOT: i32 = 7;
pub const MODEL_PROVIDER_QWEN: i32 = 8;
pub const MODEL_PROVIDER_ZAI: i32 = 9;
pub const MODEL_PROVIDER_MINIMAX: i32 = 10;

pub const API_PROVIDER_OPENAI: i32 = 2;
pub const API_PROVIDER_ANTHROPIC: i32 = 4;
pub const API_PROVIDER_OPENAI_COMPATIBLE_EXTERNAL: i32 = 10;
pub const API_PROVIDER_XAI: i32 = 18;
pub const API_PROVIDER_GOOGLE_GEMINI: i32 = 24;

pub const TEAMS_TIER_DEVIN_PRO: i32 = 16;

pub const CONTROL_TYPE_SELECT: i32 = 1;
pub const VERDICT_PROMPT: i32 = 2;

#[derive(Clone, PartialEq, Message)]
pub struct Metadata {
    #[prost(string, tag = "1")]
    pub ide_name: String,
    #[prost(string, tag = "2")]
    pub extension_version: String,
    #[prost(string, tag = "3")]
    pub api_key: String,
    #[prost(string, tag = "10")]
    pub session_id: String,
    #[prost(string, tag = "20")]
    pub user_id: String,
    #[prost(string, tag = "32")]
    pub team_id: String,
}

#[derive(Clone, PartialEq, Message)]
pub struct GetCliModelConfigsRequest {
    #[prost(message, optional, tag = "1")]
    pub metadata: Option<Metadata>,
}

#[derive(Clone, PartialEq, Message)]
pub struct GetCliModelConfigsResponse {
    #[prost(message, repeated, tag = "1")]
    pub client_model_configs: Vec<ClientModelConfig>,
    #[prost(message, optional, tag = "3")]
    pub default_override_model_config: Option<DefaultOverrideModelConfig>,
    #[prost(string, tag = "4")]
    pub subagent_default_model_uid: String,
}

#[derive(Clone, PartialEq, Message)]
pub struct DefaultOverrideModelConfig {
    #[prost(string, tag = "2")]
    pub version_id: String,
    #[prost(string, tag = "3")]
    pub model_uid: String,
}

#[derive(Clone, PartialEq, Message)]
pub struct ModelOrAlias {
    #[prost(string, tag = "3")]
    pub model_uid: String,
}

#[derive(Clone, PartialEq, Message)]
pub struct ModelInfo {
    #[prost(int32, tag = "3")]
    pub model_type: i32,
    #[prost(int32, tag = "4")]
    pub max_tokens: i32,
    #[prost(int32, tag = "7")]
    pub api_provider: i32,
    #[prost(string, tag = "8")]
    pub model_name: String,
    #[prost(bool, tag = "9")]
    pub supports_context: bool,
    #[prost(string, tag = "12")]
    pub chat_model_name: String,
    #[prost(int32, tag = "13")]
    pub max_output_tokens: i32,
    #[prost(string, tag = "17")]
    pub model_uid: String,
    #[prost(string, repeated, tag = "20")]
    pub harness_uids: Vec<String>,
    #[prost(string, tag = "23")]
    pub model_family_uid: String,
    #[prost(bool, tag = "25")]
    pub is_model_router: bool,
    #[prost(string, repeated, tag = "27")]
    pub aliases: Vec<String>,
}

#[derive(Clone, PartialEq, Message)]
pub struct ModelFamilyMetadataValue {
    #[prost(int32, tag = "1")]
    pub order: i32,
    #[prost(string, tag = "2")]
    pub name: String,
    #[prost(int32, tag = "3")]
    pub control_type: i32,
}

#[derive(Clone, PartialEq, Message)]
pub struct ModelFamilyMetadataEntry {
    #[prost(string, tag = "1")]
    pub key: String,
    #[prost(message, optional, tag = "2")]
    pub value: Option<ModelFamilyMetadataValue>,
}

#[derive(Clone, PartialEq, Message)]
pub struct ModelFamilyMetadata {
    #[prost(string, tag = "1")]
    pub model_family_label: String,
    #[prost(message, repeated, tag = "2")]
    pub entries: Vec<ModelFamilyMetadataEntry>,
    #[prost(bool, tag = "3")]
    pub is_default_model_in_family: bool,
}

#[derive(Clone, PartialEq, Message)]
pub struct ClientModelConfig {
    #[prost(string, tag = "1")]
    pub label: String,
    #[prost(message, optional, tag = "2")]
    pub model_or_alias: Option<ModelOrAlias>,
    #[prost(bool, tag = "4")]
    pub disabled: bool,
    #[prost(bool, tag = "5")]
    pub supports_images: bool,
    #[prost(int32, tag = "10")]
    pub provider: i32,
    #[prost(int32, tag = "14")]
    pub api_provider: i32,
    #[prost(int32, tag = "18")]
    pub max_tokens: i32,
    #[prost(string, tag = "22")]
    pub model_uid: String,
    #[prost(message, optional, tag = "23")]
    pub model_info: Option<ModelInfo>,
    #[prost(string, optional, tag = "27")]
    pub description: Option<String>,
    #[prost(message, optional, tag = "30")]
    pub model_family_metadata: Option<ModelFamilyMetadata>,
    #[prost(bool, tag = "31")]
    pub is_default_model_in_family: bool,
}

#[derive(Clone, PartialEq, Message)]
pub struct GetUserStatusRequest {
    #[prost(message, optional, tag = "1")]
    pub metadata: Option<Metadata>,
}

#[derive(Clone, PartialEq, Message)]
pub struct GetUserStatusResponse {
    #[prost(message, optional, tag = "1")]
    pub user_status: Option<UserStatus>,
    #[prost(message, optional, tag = "2")]
    pub plan_info: Option<PlanInfo>,
}

#[derive(Clone, PartialEq, Message)]
pub struct UserStatus {
    #[prost(bool, tag = "1")]
    pub pro: bool,
    #[prost(bool, tag = "2")]
    pub disable_telemetry: bool,
    #[prost(string, tag = "3")]
    pub name: String,
    #[prost(string, tag = "7")]
    pub email: String,
    #[prost(int32, tag = "10")]
    pub teams_tier: i32,
    #[prost(string, tag = "36")]
    pub user_id: String,
}

#[derive(Clone, PartialEq, Message)]
pub struct PlanInfo {
    #[prost(int32, tag = "1")]
    pub teams_tier: i32,
    #[prost(string, tag = "2")]
    pub plan_name: String,
    #[prost(bool, tag = "32")]
    pub has_paid_features: bool,
    #[prost(message, optional, tag = "33")]
    pub devin_info: Option<DevinPlanInfo>,
    #[prost(bool, tag = "34")]
    pub is_devin: bool,
}

#[derive(Clone, PartialEq, Message)]
pub struct DevinPlanInfo {
    #[prost(bool, tag = "1")]
    pub can_use_cascade: bool,
    #[prost(bool, tag = "2")]
    pub can_use_cli: bool,
    #[prost(string, tag = "4")]
    pub org_id: String,
    #[prost(string, tag = "8")]
    pub account_display_name: String,
}

#[derive(Clone, PartialEq, Message)]
pub struct GetCliTeamSettingsRequest {
    #[prost(message, optional, tag = "1")]
    pub metadata: Option<Metadata>,
}

#[derive(Clone, PartialEq, Message)]
pub struct GetCliTeamSettingsResponse {
    #[prost(bool, tag = "1")]
    pub allow_mcp_servers: bool,
    #[prost(string, repeated, tag = "7")]
    pub allowed_model_uids: Vec<String>,
    #[prost(bool, tag = "12")]
    pub allow_bundling_devin_cli: bool,
    #[prost(bool, tag = "22")]
    pub devin_terminal_acp_enabled: bool,
    #[prost(string, tag = "26")]
    pub default_model_uid: String,
    #[prost(string, tag = "30")]
    pub subagent_default_model_uid: String,
    #[prost(bool, tag = "41")]
    pub run_local_telemetry: bool,
}

#[derive(Clone, PartialEq, Message)]
pub struct AssignModelRequest {
    #[prost(message, optional, tag = "1")]
    pub metadata: Option<Metadata>,
    #[prost(string, tag = "2")]
    pub model_router_uid: String,
    #[prost(string, tag = "3")]
    pub cascade_id: String,
    #[prost(string, tag = "6")]
    pub fusion_lead_router_uid: String,
}

#[derive(Clone, PartialEq, Message)]
pub struct ModelAssignment {
    #[prost(string, tag = "1")]
    pub assignment_jwt: String,
    #[prost(string, tag = "2")]
    pub model_uid: String,
    #[prost(string, repeated, tag = "3")]
    pub harness_uids: Vec<String>,
}

#[derive(Clone, PartialEq, Message)]
pub struct AssignModelResponse {
    #[prost(message, optional, tag = "1")]
    pub assignment: Option<ModelAssignment>,
}

#[derive(Clone, PartialEq, Message)]
pub struct JudgeToolCallRequest {
    #[prost(message, optional, tag = "1")]
    pub metadata: Option<Metadata>,
}

#[derive(Clone, PartialEq, Message)]
pub struct Judgment {
    #[prost(int32, tag = "1")]
    pub verdict: i32,
    #[prost(string, tag = "2")]
    pub reason: String,
}

#[derive(Clone, PartialEq, Message)]
pub struct JudgeToolCallResponse {
    #[prost(message, optional, tag = "1")]
    pub judgment: Option<Judgment>,
    #[prost(string, tag = "2")]
    pub model_request_id: String,
}

#[derive(Clone, PartialEq, Message)]
pub struct CompletionConfiguration {
    #[prost(uint64, tag = "2")]
    pub max_tokens: u64,
    #[prost(double, tag = "5")]
    pub temperature: f64,
    #[prost(double, tag = "8")]
    pub top_p: f64,
    #[prost(string, repeated, tag = "9")]
    pub stop_patterns: Vec<String>,
    #[prost(string, tag = "17")]
    pub service_tier: String,
}

#[derive(Clone, PartialEq, Message)]
pub struct ImageData {
    #[prost(string, tag = "1")]
    pub base64_data: String,
    #[prost(string, tag = "2")]
    pub mime_type: String,
    #[prost(string, tag = "3")]
    pub caption: String,
}

#[derive(Clone, PartialEq, Message)]
pub struct ChatToolDefinition {
    #[prost(string, tag = "1")]
    pub name: String,
    #[prost(string, tag = "2")]
    pub description: String,
    #[prost(string, tag = "3")]
    pub json_schema_string: String,
    #[prost(string, tag = "6")]
    pub server_name: String,
    #[prost(bool, optional, tag = "9")]
    pub is_custom_tool: Option<bool>,
}

#[derive(Clone, PartialEq, Message)]
pub struct ChatToolCall {
    #[prost(string, tag = "1")]
    pub id: String,
    #[prost(string, tag = "2")]
    pub name: String,
    #[prost(string, tag = "3")]
    pub arguments_json: String,
    #[prost(string, tag = "4")]
    pub invalid_json_str: String,
    #[prost(string, tag = "5")]
    pub invalid_json_err: String,
    #[prost(bool, tag = "6")]
    pub is_custom_tool_call: bool,
}

#[derive(Clone, PartialEq, Message)]
pub struct ChatMessagePrompt {
    #[prost(string, tag = "1")]
    pub message_id: String,
    #[prost(int32, tag = "2")]
    pub source: i32,
    #[prost(string, tag = "3")]
    pub prompt: String,
    #[prost(message, repeated, tag = "6")]
    pub tool_calls: Vec<ChatToolCall>,
    #[prost(string, tag = "7")]
    pub tool_call_id: String,
    #[prost(bool, tag = "9")]
    pub tool_result_is_error: bool,
    #[prost(message, repeated, tag = "10")]
    pub images: Vec<ImageData>,
    #[prost(string, tag = "11")]
    pub thinking: String,
    #[prost(string, tag = "12")]
    pub signature: String,
    #[prost(bool, tag = "13")]
    pub thinking_redacted: bool,
    #[prost(bytes = "vec", tag = "17")]
    pub gemini_thought_signature: Vec<u8>,
    #[prost(string, tag = "18")]
    pub signature_type: String,
    #[prost(message, repeated, tag = "25")]
    pub tools: Vec<ChatToolDefinition>,
}

#[derive(Clone, PartialEq, Message)]
pub struct GetChatMessageRequest {
    #[prost(message, optional, tag = "1")]
    pub metadata: Option<Metadata>,
    #[prost(string, tag = "2")]
    pub prompt: String,
    #[prost(message, repeated, tag = "3")]
    pub chat_message_prompts: Vec<ChatMessagePrompt>,
    #[prost(message, optional, tag = "8")]
    pub configuration: Option<CompletionConfiguration>,
    #[prost(message, repeated, tag = "10")]
    pub tools: Vec<ChatToolDefinition>,
    #[prost(string, tag = "14")]
    pub chat_model_name: String,
    #[prost(string, tag = "16")]
    pub cascade_id: String,
    #[prost(string, tag = "17")]
    pub prompt_id: String,
    #[prost(string, tag = "21")]
    pub chat_model_uid: String,
    #[prost(string, tag = "22")]
    pub execution_id: String,
    #[prost(string, tag = "27")]
    pub prompt_cache_key: String,
    #[prost(string, tag = "28")]
    pub session_id: String,
}

#[derive(Clone, PartialEq, Message)]
pub struct ModelUsageStats {
    #[prost(uint64, tag = "2")]
    pub input_tokens: u64,
    #[prost(uint64, tag = "3")]
    pub output_tokens: u64,
    #[prost(uint64, tag = "4")]
    pub cache_write_tokens: u64,
    #[prost(uint64, tag = "5")]
    pub cache_read_tokens: u64,
    #[prost(int32, tag = "6")]
    pub api_provider: i32,
    #[prost(string, tag = "7")]
    pub message_id: String,
    #[prost(string, tag = "9")]
    pub model_uid: String,
    #[prost(bool, tag = "12")]
    pub provider_refusal: bool,
}

#[derive(Clone, PartialEq, Message)]
pub struct GetChatMessageResponse {
    #[prost(string, tag = "1")]
    pub message_id: String,
    #[prost(string, tag = "3")]
    pub delta_text: String,
    #[prost(int32, tag = "5")]
    pub stop_reason: i32,
    #[prost(message, repeated, tag = "6")]
    pub delta_tool_calls: Vec<ChatToolCall>,
    #[prost(message, optional, tag = "7")]
    pub usage: Option<ModelUsageStats>,
    #[prost(string, tag = "9")]
    pub delta_thinking: String,
    #[prost(string, tag = "10")]
    pub delta_signature: String,
    #[prost(bool, tag = "11")]
    pub thinking_redacted: bool,
    #[prost(bytes = "vec", tag = "20")]
    pub gemini_thought_signature: Vec<u8>,
    #[prost(string, tag = "21")]
    pub delta_signature_type: String,
    #[prost(string, optional, tag = "23")]
    pub actual_model_uid: Option<String>,
    #[prost(bool, tag = "32")]
    pub thinking_started: bool,
}
