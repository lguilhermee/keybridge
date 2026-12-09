//! Encodes Tool execution requests sent to Cursor.
use serde_json::{Map, Value};

use crate::{
    cursor::{
        protocol::proto::agent::v1 as pb,
        tools::{
            edit::{self, EditWrite},
            runtime::{ExecContext, McpRoute},
        },
    },
    model::ToolCall,
    Error, Result,
};

pub fn request(id: u32, call: &ToolCall, context: &ExecContext) -> Result<pb::AgentServerMessage> {
    use pb::exec_server_message::Message;
    let string = |name: &str| {
        call.arguments
            .get(name)
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| Error::Protocol(format!("{} is missing {name}", call.name)))
    };
    // Claude-family models often emit aliased parameters in Claude Code style (e.g. file_path); fall back one by one for compatibility.
    let string_aliased = |names: &[&str]| -> Result<String> {
        for name in names {
            if let Some(value) = call.arguments.get(name).and_then(Value::as_str) {
                return Ok(value.to_string());
            }
        }
        Err(Error::Protocol(format!(
            "{} is missing {}",
            call.name, names[0]
        )))
    };
    let optional_string = |name: &str| {
        call.arguments
            .get(name)
            .and_then(Value::as_str)
            .map(str::to_string)
    };
    let int = |name: &str| {
        call.arguments
            .get(name)
            .and_then(Value::as_i64)
            .map(|v| v as i32)
    };
    let message = match normalize(&call.name).as_str() {
        "shell" | "bash" => {
            let command = string("command")?;
            let (simple_commands, parsing_result) = shell_command_metadata(&command);
            Message::ShellStreamArgs(pb::ShellArgs {
                command,
                working_directory: optional_string("working_directory").unwrap_or_default(),
                timeout: shell_timeout(call)?,
                tool_call_id: call.call_id.clone(),
                simple_commands,
                parsing_result,
                file_output_threshold_bytes: Some(40_000),
                timeout_behavior: pb::TimeoutBehavior::Background as i32,
                hard_timeout: Some(86_400_000),
                description: optional_string("description"),
                output_notification: shell_notification(call)?,
                smart_mode_approval: smart_mode_approval(
                    call,
                    "request_smart_mode_approval",
                    "smart_mode_block_reason",
                )?,
                requested_sandbox_policy: shell_sandbox_policy(call),
                close_stdin: true,
                conversation_id: Some(context.conversation_id.clone()),
                admin_command_denylist: context.admin_command_denylist.clone(),
                ..Default::default()
            })
        }
        "read" => Message::ReadArgs(pb::ReadArgs {
            path: string_aliased(&["path", "file_path", "filePath"])?,
            tool_call_id: call.call_id.clone(),
            offset: int("offset"),
            limit: call
                .arguments
                .get("limit")
                .and_then(Value::as_u64)
                .map(|v| v as u32),
            encoding_hint: optional_string("encoding_hint"),
            ..Default::default()
        }),
        "delete" => Message::DeleteArgs(pb::DeleteArgs {
            path: string_aliased(&["path", "file_path", "filePath"])?,
            tool_call_id: call.call_id.clone(),
        }),
        "grep" => Message::GrepArgs(pb::GrepArgs {
            pattern: string("pattern")?,
            path: optional_string("path"),
            glob: optional_string("glob"),
            output_mode: optional_string("output_mode"),
            context_before: int("-B"),
            context_after: int("-A"),
            context: int("-C"),
            case_insensitive: call.arguments.get("-i").and_then(Value::as_bool),
            r#type: optional_string("type"),
            head_limit: int("head_limit"),
            multiline: call.arguments.get("multiline").and_then(Value::as_bool),
            sort: optional_string("sort"),
            sort_ascending: call
                .arguments
                .get("sort_ascending")
                .and_then(Value::as_bool),
            tool_call_id: call.call_id.clone(),
            sandbox_policy: None,
            offset: int("offset"),
        }),
        "glob" => Message::GrepArgs(pb::GrepArgs {
            pattern: String::new(),
            path: optional_string("target_directory"),
            glob: optional_string("glob_pattern"),
            output_mode: Some("files_with_matches".into()),
            tool_call_id: call.call_id.clone(),
            ..Default::default()
        }),
        "readlints" => Message::DiagnosticsArgs(pb::DiagnosticsArgs {
            path: call
                .arguments
                .get("paths")
                .and_then(Value::as_array)
                .and_then(|paths| paths.first())
                .and_then(Value::as_str)
                .unwrap_or_default()
                .into(),
            tool_call_id: call.call_id.clone(),
        }),
        "task" => Message::SubagentArgs(pb::SubagentArgs {
            tool_call_id: call.call_id.clone(),
            subagent_type: optional_string("subagent_type").unwrap_or_default(),
            model_id: string("model")?,
            prompt: string("prompt")?,
            readonly: false,
            resume_agent_id: optional_string("resume"),
            run_in_background: call
                .arguments
                .get("run_in_background")
                .and_then(Value::as_bool),
            continuation_config: None,
            parent_conversation_id: Some(context.conversation_id.clone()),
            interrupt: call.arguments.get("interrupt").and_then(Value::as_bool),
            mode: 0,
            fork_agent_id: None,
            root_parent_conversation_id: Some(context.root_conversation_id.clone()),
            selected_context: task_attachments(call),
            direct_meta_parent_child_subagent: None,
            environment: match optional_string("environment").as_deref() {
                Some("cloud") => pb::SubagentExecutionEnvironment::Cloud as i32,
                Some("local") | None => pb::SubagentExecutionEnvironment::Local as i32,
                Some(value) => {
                    return Err(Error::Protocol(format!(
                        "unknown Task environment: {value}"
                    )))
                }
            },
            cloud_base_branch: optional_string("cloud_base_branch"),
            credentials: None,
            ..Default::default()
        }),
        "computeruse" => Message::ComputerUseArgs(pb::ComputerUseArgs {
            tool_call_id: call.call_id.clone(),
            actions: computer_use_actions(call)?,
            description: optional_string("description"),
            bind_unmapped_characters: call
                .arguments
                .get("bind_unmapped_characters")
                .and_then(Value::as_bool),
            desktop_lease_actor_id: optional_string("desktop_lease_actor_id"),
            screenshot_settle_ms: int("screenshot_settle_ms"),
            full_resolution_screenshot: call
                .arguments
                .get("full_resolution_screenshot")
                .and_then(Value::as_bool),
            mark_monitor_busy: call
                .arguments
                .get("mark_monitor_busy")
                .and_then(Value::as_bool),
            capture_name_prefix: optional_string("capture_name_prefix"),
            omit_inline_screenshot: call
                .arguments
                .get("omit_inline_screenshot")
                .and_then(Value::as_bool),
            stale_frame_check: call
                .arguments
                .get("stale_frame_check")
                .and_then(Value::as_bool),
            lossy_screenshot_quality: int("lossy_screenshot_quality"),
            ..Default::default()
        }),
        "fetchmcpresource" => Message::ReadMcpResourceExecArgs(pb::ReadMcpResourceExecArgs {
            server: string("server")?,
            uri: string("uri")?,
            download_path: optional_string("downloadPath"),
            tool_call_id: call.call_id.clone(),
            smart_mode_approval: smart_mode_approval(
                call,
                "requestSmartModeApproval",
                "smartModeBlockReason",
            )?,
        }),
        other => {
            return Err(Error::Protocol(format!(
                "tool {other} is not executed through ExecServerMessage"
            )))
        }
    };
    let accept_hook_additional_contexts =
        if matches!(&message, pb::exec_server_message::Message::SubagentArgs(_)) {
            Some(false)
        } else {
            Some(true)
        };
    Ok(server_message(
        id,
        call,
        message,
        accept_hook_additional_contexts,
    ))
}

pub(crate) fn edit_read_request(id: u32, call: &ToolCall) -> Result<pb::AgentServerMessage> {
    Ok(server_message(
        id,
        call,
        pb::exec_server_message::Message::ReadArgs(pb::ReadArgs {
            path: edit::path(call)?,
            tool_call_id: call.call_id.clone(),
            ..Default::default()
        }),
        Some(true),
    ))
}

pub(super) fn edit_write_request(
    id: u32,
    call: &ToolCall,
    write: &EditWrite,
) -> Result<pb::AgentServerMessage> {
    Ok(server_message(
        id,
        call,
        pb::exec_server_message::Message::WriteArgs(pb::WriteArgs {
            path: edit::path(call)?,
            file_text: write.after.clone(),
            tool_call_id: call.call_id.clone(),
            return_file_content_after_write: false,
            file_bytes: Vec::new(),
            encoding_hint: None,
            ..Default::default()
        }),
        Some(true),
    ))
}

pub(crate) fn semble_snapshot_request(
    id: u32,
    call: &ToolCall,
    context: &ExecContext,
    remote_root: &str,
) -> Result<pb::AgentServerMessage> {
    use crate::search::host_snapshot::{
        snapshot_shell_command, SNAPSHOT_OUTPUT_THRESHOLD_BYTES, SNAPSHOT_TIMEOUT_MS,
    };

    let command = snapshot_shell_command(remote_root);
    let (simple_commands, parsing_result) = shell_command_metadata(&command);
    Ok(server_message(
        id,
        call,
        pb::exec_server_message::Message::ShellStreamArgs(pb::ShellArgs {
            command,
            working_directory: String::new(),
            timeout: SNAPSHOT_TIMEOUT_MS,
            tool_call_id: call.call_id.clone(),
            simple_commands,
            parsing_result,
            file_output_threshold_bytes: Some(SNAPSHOT_OUTPUT_THRESHOLD_BYTES),
            timeout_behavior: pb::TimeoutBehavior::Cancel as i32,
            hard_timeout: Some(SNAPSHOT_TIMEOUT_MS),
            description: Some("Snapshot workspace for Semble search".into()),
            output_notification: None,
            smart_mode_approval: None,
            requested_sandbox_policy: None,
            close_stdin: true,
            conversation_id: Some(context.conversation_id.clone()),
            admin_command_denylist: context.admin_command_denylist.clone(),
            ..Default::default()
        }),
        Some(true),
    ))
}

fn server_message(
    id: u32,
    call: &ToolCall,
    message: pb::exec_server_message::Message,
    accept_hook_additional_contexts: Option<bool>,
) -> pb::AgentServerMessage {
    pb::AgentServerMessage {
        ttft_breakdown: None,
        message: Some(pb::agent_server_message::Message::ExecServerMessage(
            pb::ExecServerMessage {
                id,
                exec_id: call.call_id.clone(),
                span_context: None,
                accept_hook_additional_contexts,
                message: Some(message),
                ..Default::default()
            },
        )),
    }
}

pub fn mcp_request(
    id: u32,
    call: &ToolCall,
    definition: &pb::McpToolDefinition,
) -> Result<pb::AgentServerMessage> {
    let args = call
        .arguments
        .as_object()
        .map(json_object_to_prost)
        .unwrap_or_default();
    Ok(pb::AgentServerMessage {
        ttft_breakdown: None,
        message: Some(pb::agent_server_message::Message::ExecServerMessage(
            pb::ExecServerMessage {
                id,
                exec_id: call.call_id.clone(),
                span_context: None,
                accept_hook_additional_contexts: None,
                message: Some(pb::exec_server_message::Message::McpArgs(pb::McpArgs {
                    name: definition.name.clone(),
                    args,
                    tool_call_id: call.call_id.clone(),
                    provider_identifier: definition.provider_identifier.clone(),
                    tool_name: definition.tool_name.clone(),
                    smart_mode_approval: None,
                    smart_mode_approval_only: false,
                    skip_approval: false,
                    server_identifier: String::new(),
                    ..Default::default()
                })),
                ..Default::default()
            },
        )),
    })
}

pub(crate) fn mcp_meta_request(
    id: u32,
    call: &ToolCall,
    server_identifier: &str,
    route: &McpRoute,
) -> Result<pb::AgentServerMessage> {
    if route.name.is_empty() || route.provider_identifier.is_empty() || route.tool_name.is_empty() {
        return Err(Error::Protocol(format!(
            "MCP definition for {server_identifier} is incomplete"
        )));
    }
    let requested_tool = call
        .arguments
        .get("toolName")
        .and_then(Value::as_str)
        .ok_or_else(|| Error::Protocol("CallMcpTool is missing toolName".into()))?;
    if requested_tool != route.tool_name {
        return Err(Error::Protocol(format!(
            "MCP definition mismatch: requested {requested_tool}, resolved {}",
            route.tool_name
        )));
    }
    let args = call
        .arguments
        .get("arguments")
        .and_then(Value::as_object)
        .map(json_object_to_prost)
        .unwrap_or_default();
    Ok(server_message(
        id,
        call,
        pb::exec_server_message::Message::McpArgs(pb::McpArgs {
            name: route.name.clone(),
            args,
            tool_call_id: call.call_id.clone(),
            provider_identifier: route.provider_identifier.clone(),
            tool_name: route.tool_name.clone(),
            smart_mode_approval: smart_mode_approval(
                call,
                "requestSmartModeApproval",
                "smartModeBlockReason",
            )?,
            smart_mode_approval_only: false,
            skip_approval: false,
            server_identifier: server_identifier.into(),
            ..Default::default()
        }),
        Some(true),
    ))
}

pub fn mcp_state_request(id: u32, call: &ToolCall) -> pb::AgentServerMessage {
    let server_identifiers = call
        .arguments
        .get("server")
        .and_then(Value::as_str)
        .map(|server| vec![server.into()])
        .unwrap_or_default();
    server_message(
        id,
        call,
        pb::exec_server_message::Message::McpStateExecArgs(pb::McpStateExecArgs {
            server_identifiers,
            kick_only: false,
            ..Default::default()
        }),
        Some(false),
    )
}

pub fn computer_use_end_turn(id: u32, bc_id: String) -> pb::AgentServerMessage {
    pb::AgentServerMessage {
        ttft_breakdown: None,
        message: Some(pb::agent_server_message::Message::ExecServerMessage(
            pb::ExecServerMessage {
                id,
                exec_id: format!("computer-use-end-turn-{id}"),
                span_context: None,
                accept_hook_additional_contexts: Some(false),
                message: Some(pb::exec_server_message::Message::ComputerUseEndTurnArgs(
                    pb::ComputerUseEndTurnArgs { bc_id },
                )),
                ..Default::default()
            },
        )),
    }
}

pub fn abort(id: u32) -> pb::AgentServerMessage {
    pb::AgentServerMessage {
        ttft_breakdown: None,
        message: Some(pb::agent_server_message::Message::ExecServerControlMessage(
            pb::ExecServerControlMessage {
                message: Some(pb::exec_server_control_message::Message::Abort(
                    pb::ExecServerAbort { id },
                )),
            },
        )),
    }
}

fn shell_sandbox_policy(call: &ToolCall) -> Option<pb::SandboxPolicy> {
    let permissions = call.arguments.get("required_permissions")?.as_array()?;
    let perms: Vec<&str> = permissions.iter().filter_map(Value::as_str).collect();
    if perms.contains(&"all") {
        Some(pb::SandboxPolicy {
            r#type: pb::sandbox_policy::Type::InsecureNone as i32,
            network_access: Some(true),
            ..Default::default()
        })
    } else if perms.contains(&"full_network") {
        Some(pb::SandboxPolicy {
            r#type: pb::sandbox_policy::Type::WorkspaceReadwrite as i32,
            network_access: Some(true),
            ..Default::default()
        })
    } else {
        None
    }
}

fn shell_command_metadata(command: &str) -> (Vec<String>, Option<pb::ShellCommandParsingResult>) {
    let command = command.trim();
    let mut parts = command.split_whitespace();
    let Some(name) = parts.next() else {
        return (Vec::new(), None);
    };
    let args = parts
        .map(
            |value| pb::shell_command_parsing_result::ExecutableCommandArg {
                r#type: "word".into(),
                value: value.into(),
            },
        )
        .collect();
    (
        vec![command.into()],
        Some(pb::ShellCommandParsingResult {
            executable_commands: vec![pb::shell_command_parsing_result::ExecutableCommand {
                name: name.into(),
                args,
                full_text: command.into(),
            }],
            ..Default::default()
        }),
    )
}

fn shell_timeout(call: &ToolCall) -> Result<i32> {
    let value = call
        .arguments
        .get("block_until_ms")
        .map(|value| {
            value
                .as_i64()
                .ok_or_else(|| Error::Protocol("Shell block_until_ms must be an integer".into()))
        })
        .transpose()?
        .unwrap_or(30_000);
    i32::try_from(value)
        .ok()
        .filter(|value| *value >= 0)
        .ok_or_else(|| Error::Protocol("Shell block_until_ms is out of range".into()))
}

fn smart_mode_approval(
    call: &ToolCall,
    request_field: &str,
    reason_field: &str,
) -> Result<Option<pb::SmartModeApproval>> {
    if !call
        .arguments
        .get(request_field)
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        return Ok(None);
    }
    let reason = call
        .arguments
        .get(reason_field)
        .and_then(Value::as_str)
        .ok_or_else(|| Error::Protocol(format!("{} requires {reason_field}", call.name)))?;
    Ok(Some(pb::SmartModeApproval {
        request_id: call.call_id.clone(),
        reason: reason.to_string(),
    }))
}

fn shell_notification(call: &ToolCall) -> Result<Option<pb::ShellOutputNotificationConfig>> {
    let Some(value) = call.arguments.get("notify_on_output") else {
        return Ok(None);
    };
    let object = value
        .as_object()
        .ok_or_else(|| Error::Protocol("Shell notify_on_output must be an object".into()))?;
    let required = |field: &str| {
        object
            .get(field)
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| Error::Protocol(format!("Shell notify_on_output is missing {field}")))
    };
    Ok(Some(pb::ShellOutputNotificationConfig {
        pattern: required("pattern")?,
        reason: required("reason")?,
        debounce: object.get("debounce_ms").and_then(Value::as_f64),
        notification_limit: None,
    }))
}

fn task_attachments(call: &ToolCall) -> Option<pb::SelectedContext> {
    let paths = call.arguments.get("file_attachments")?.as_array()?;
    let mut context = pb::SelectedContext::default();
    for path in paths.iter().filter_map(Value::as_str) {
        let extension = std::path::Path::new(path)
            .extension()
            .and_then(std::ffi::OsStr::to_str)
            .unwrap_or_default()
            .to_ascii_lowercase();
        if matches!(extension.as_str(), "mp4" | "mov" | "webm" | "mkv") {
            context.selected_videos.push(pb::SelectedVideo {
                path: path.into(),
                filename: std::path::Path::new(path)
                    .file_name()
                    .and_then(std::ffi::OsStr::to_str)
                    .unwrap_or_default()
                    .into(),
                materialize_to_filesystem: true,
                ..Default::default()
            });
        } else {
            context.selected_images.push(pb::SelectedImage {
                path: path.into(),
                ..Default::default()
            });
        }
    }
    Some(context)
}

pub(crate) fn computer_use_actions(call: &ToolCall) -> Result<Vec<pb::ComputerUseAction>> {
    let Some(actions) = call
        .arguments
        .get("actions")
        .and_then(Value::as_array)
        .filter(|actions| !actions.is_empty())
    else {
        return Err(Error::Protocol(
            "ComputerUse is missing a non-empty actions array".into(),
        ));
    };
    actions
        .iter()
        .map(computer_use_action)
        .collect::<Result<Vec<_>>>()
        .map(|parsed| {
            parsed
                .into_iter()
                .map(|action| pb::ComputerUseAction {
                    action: Some(action),
                })
                .collect()
        })
}

fn computer_use_action(value: &Value) -> Result<pb::computer_use_action::Action> {
    use pb::computer_use_action::Action;
    let get = |name: &str| value.get(name);
    let kind = get("type").and_then(Value::as_str).unwrap_or_default();
    let coordinate = || -> Option<pb::Coordinate> {
        match (
            get("x").and_then(Value::as_i64),
            get("y").and_then(Value::as_i64),
        ) {
            (Some(x), Some(y)) => Some(pb::Coordinate {
                x: x as i32,
                y: y as i32,
            }),
            _ => get("coordinate").and_then(|c| {
                let x = c.get("x").and_then(Value::as_i64)?;
                let y = c.get("y").and_then(Value::as_i64)?;
                Some(pb::Coordinate {
                    x: x as i32,
                    y: y as i32,
                })
            }),
        }
    };
    let button = || {
        pb::MouseButton::from_str_name(&format!(
            "MOUSE_BUTTON_{}",
            get("button")
                .and_then(Value::as_str)
                .unwrap_or("left")
                .to_uppercase()
        ))
        .unwrap_or(pb::MouseButton::Left) as i32
    };
    let modifier_keys = || {
        get("modifier_keys")
            .or_else(|| get("modifiers"))
            .and_then(Value::as_str)
            .map(str::to_string)
    };
    let required = |name: &str| {
        get(name)
            .and_then(Value::as_str)
            .map(str::to_string)
            .filter(|v| !v.is_empty())
            .ok_or_else(|| Error::Protocol(format!("computer use {kind} is missing {name}")))
    };
    let int = |name: &str, default: i32| {
        get(name)
            .and_then(Value::as_i64)
            .map(|v| v as i32)
            .unwrap_or(default)
    };
    let action = match kind {
        "mouse_move" | "move" => Action::MouseMove(pb::MouseMoveAction {
            coordinate: coordinate(),
        }),
        "click" => Action::Click(pb::ClickAction {
            coordinate: coordinate(),
            button: button(),
            count: int("count", 1),
            modifier_keys: modifier_keys(),
        }),
        "mouse_down" => Action::MouseDown(pb::MouseDownAction { button: button() }),
        "mouse_up" => Action::MouseUp(pb::MouseUpAction { button: button() }),
        "drag" => Action::Drag(pb::DragAction {
            path: get("path")
                .and_then(Value::as_array)
                .map(|path| {
                    path.iter()
                        .filter_map(|point| {
                            let x = point.get("x").and_then(Value::as_i64)?;
                            let y = point.get("y").and_then(Value::as_i64)?;
                            Some(pb::Coordinate {
                                x: x as i32,
                                y: y as i32,
                            })
                        })
                        .collect()
                })
                .unwrap_or_default(),
            button: button(),
            modifier_keys: modifier_keys(),
        }),
        "scroll" => Action::Scroll(pb::ScrollAction {
            coordinate: coordinate(),
            direction: pb::ScrollDirection::from_str_name(&format!(
                "SCROLL_DIRECTION_{}",
                get("direction")
                    .and_then(Value::as_str)
                    .unwrap_or("down")
                    .to_uppercase()
            ))
            .unwrap_or(pb::ScrollDirection::Down) as i32,
            amount: int("amount", 3),
            modifier_keys: modifier_keys(),
        }),
        "type" | "type_text" | "text" => Action::Type(pb::TypeAction {
            text: required("text")?,
        }),
        "key" | "press" => Action::Key(pb::KeyAction {
            key: required("key")?,
            hold_duration_ms: get("hold_duration_ms")
                .and_then(Value::as_i64)
                .map(|v| v as i32),
            ..Default::default()
        }),
        "wait" => Action::Wait(pb::WaitAction {
            duration_ms: int("duration_ms", int("ms", 1000)),
        }),
        "screenshot" => Action::Screenshot(pb::ScreenshotAction {}),
        "cursor_position" => Action::CursorPosition(pb::CursorPositionAction {}),
        other => {
            return Err(Error::Protocol(format!(
                "unknown computer use action type: {other}"
            )))
        }
    };
    Ok(action)
}

fn normalize(value: &str) -> String {
    value
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

pub(crate) fn json_object_to_prost(
    value: &Map<String, Value>,
) -> std::collections::HashMap<String, prost_types::Value> {
    value
        .iter()
        .map(|(key, value)| (key.clone(), prost_value(value)))
        .collect()
}

fn prost_value(value: &Value) -> prost_types::Value {
    use prost_types::{value::Kind, ListValue, Struct, Value as ProstValue};
    let kind = match value {
        Value::Null => Kind::NullValue(0),
        Value::Bool(v) => Kind::BoolValue(*v),
        Value::Number(v) => Kind::NumberValue(v.as_f64().unwrap_or_default()),
        Value::String(v) => Kind::StringValue(v.clone()),
        Value::Array(v) => Kind::ListValue(ListValue {
            values: v.iter().map(prost_value).collect(),
        }),
        Value::Object(v) => Kind::StructValue(Struct {
            fields: json_object_to_prost(v).into_iter().collect(),
        }),
    };
    ProstValue { kind: Some(kind) }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::request;
    use crate::cursor::protocol::proto::agent::v1 as pb;
    use crate::cursor::tools::runtime::ExecContext;
    use crate::model::ToolCall;

    #[test]
    fn bash_is_encoded_as_a_shell_exec_request() {
        // The dispatcher routes `bash`/`Bash` to the shell executor, so the
        // request codec must encode it as a Shell stream instead of erroring
        // with `tool bash is not executed through ExecServerMessage`.
        let call = ToolCall {
            index: 0,
            call_id: "call-1".into(),
            model_call_id: "model-1".into(),
            name: "Bash".into(),
            arguments_text: String::new(),
            arguments: json!({ "command": "ls -la" }),
            argument_error: None,
        };
        let message = request(1, &call, &ExecContext::default()).unwrap();
        let Some(pb::agent_server_message::Message::ExecServerMessage(exec)) = message.message
        else {
            panic!("expected an ExecServerMessage");
        };
        let Some(pb::exec_server_message::Message::ShellStreamArgs(args)) = exec.message else {
            panic!("expected ShellStreamArgs");
        };
        assert_eq!(args.command, "ls -la");
    }

    #[test]
    fn computer_use_encodes_actions_and_optional_flags() {
        let call = ToolCall {
            index: 0,
            call_id: "cu-1".into(),
            model_call_id: "model-1".into(),
            name: "ComputerUse".into(),
            arguments_text: String::new(),
            arguments: json!({
                "description": "Click button and capture screenshot",
                "screenshot_settle_ms": 250,
                "full_resolution_screenshot": true,
                "actions": [
                    { "type": "click", "x": 120, "y": 240, "button": "left", "count": 2 },
                    { "type": "type", "text": "hello" },
                    { "type": "screenshot" }
                ]
            }),
            argument_error: None,
        };
        let message = request(7, &call, &ExecContext::default()).unwrap();
        let Some(pb::agent_server_message::Message::ExecServerMessage(exec)) = message.message
        else {
            panic!("expected an ExecServerMessage");
        };
        assert_eq!(exec.id, 7);
        assert_eq!(exec.exec_id, "cu-1");
        let Some(pb::exec_server_message::Message::ComputerUseArgs(args)) = exec.message else {
            panic!("expected ComputerUseArgs");
        };
        assert_eq!(args.tool_call_id, "cu-1");
        assert_eq!(
            args.description.as_deref(),
            Some("Click button and capture screenshot")
        );
        assert_eq!(args.screenshot_settle_ms, Some(250));
        assert_eq!(args.full_resolution_screenshot, Some(true));
        assert_eq!(args.actions.len(), 3);
        assert!(matches!(
            args.actions[0].action,
            Some(pb::computer_use_action::Action::Click(ref click))
                if click.count == 2
                    && click.coordinate == Some(pb::Coordinate { x: 120, y: 240 })
        ));
        assert!(matches!(
            args.actions[1].action,
            Some(pb::computer_use_action::Action::Type(ref typed)) if typed.text == "hello"
        ));
        assert!(matches!(
            args.actions[2].action,
            Some(pb::computer_use_action::Action::Screenshot(_))
        ));
    }

    #[test]
    fn computer_use_end_turn_encodes_exec_message() {
        let message = super::computer_use_end_turn(9, "bc-123".into());
        let Some(pb::agent_server_message::Message::ExecServerMessage(exec)) = message.message
        else {
            panic!("expected an ExecServerMessage");
        };
        assert_eq!(exec.id, 9);
        let Some(pb::exec_server_message::Message::ComputerUseEndTurnArgs(args)) = exec.message
        else {
            panic!("expected ComputerUseEndTurnArgs");
        };
        assert_eq!(args.bc_id, "bc-123");
    }
}
