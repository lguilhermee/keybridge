//! Compiles an AgentRunRequest into a PreparedRun.
use std::collections::BTreeMap;

use uuid::Uuid;

use crate::{
    cursor::prompting::{Mode, PromptCompiler},
    cursor::{
        checkpoint::messages,
        checkpoint::CheckpointBuilder,
        protocol::proto::agent::v1 as pb,
        services::blob_sync::BlobSynchronizer,
        services::context_sync::RequestContextSynchronizer,
        tools::runtime::{ExecContext, SubagentModel},
    },
    model::{
        CanonicalMessage, ContentPart, ConversationId, MessageContent, Origin, PreparedRun,
        PromptSpec, Role, RunAction, RunId, RunKind,
    },
    store::{BlobId, Store},
    Error, Result,
};

use super::{break_messages, context, insert_messages, model};

struct ActionProjection {
    mode: i32,
    turn_user: Option<pb::UserMessage>,
    action_context: String,
    event_id: Option<String>,
    input_id: Option<String>,
    starts_turn: bool,
    compacting: bool,
    background_completion: bool,
}

pub struct CursorRunContext {
    pub request_id: String,
    pub mode: i32,
    pub turn_user: Option<pb::UserMessage>,
    pub exec: ExecContext,
    pub dynamic_tools: BTreeMap<String, pb::McpToolDefinition>,
    pub checkpoint_prompt: PromptSpec,
    pub compacting: bool,
    pub background_completion: bool,
    pub client_supports_routed_model_update: bool,
    pub emit_model_call_usage: bool,
    pub initial_model_display_name: Option<String>,
    pub next_interaction_query_id: Option<u32>,
}

pub(crate) struct PrepareDependencies<'a> {
    pub compiler: &'a PromptCompiler,
    pub store: &'a Store,
    pub checkpoint: &'a CheckpointBuilder,
    pub blob_sync: &'a BlobSynchronizer,
    pub context_sync: &'a RequestContextSynchronizer,
    pub local_rules_dir: Option<&'a std::path::Path>,
    pub image_generation_enabled: bool,
}

pub(crate) async fn prepare(
    request_id: &str,
    request: &pb::AgentRunRequest,
    dependencies: PrepareDependencies<'_>,
) -> Result<(PreparedRun, CursorRunContext)> {
    let PrepareDependencies {
        compiler,
        store,
        checkpoint,
        blob_sync,
        context_sync,
        local_rules_dir,
        image_generation_enabled,
    } = dependencies;
    checkpoint
        .import_prefetched(&request.pre_fetched_blobs)
        .await?;
    let conversation_id = ConversationId::new(
        request
            .conversation_id
            .clone()
            .unwrap_or_else(|| request_id.into()),
    );
    let run_id = execution_run_id(request_id);
    let mut base_messages = if request.conversation_state.is_some() {
        Some(
            checkpoint
                .hydrate_messages(request.conversation_state.as_ref())
                .await?,
        )
    } else {
        None
    };
    if let Some(trace) = blob_sync.trace() {
        let hydrated_messages = base_messages.as_deref().unwrap_or_default();
        let hydrated_images = hydrated_messages
            .iter()
            .map(|message| match &message.content {
                MessageContent::Parts { parts } => parts
                    .iter()
                    .filter(|part| matches!(part, ContentPart::Image { .. }))
                    .count(),
                _ => 0,
            })
            .sum::<usize>();
        let history = request
            .action
            .as_ref()
            .and_then(|action| action.action.as_ref())
            .and_then(|action| match action {
                pb::conversation_action::Action::UserMessageAction(action) => {
                    action.conversation_history.as_ref()
                }
                _ => None,
            });
        let summary = serde_json::json!({
            "checkpoint_root_count": request.conversation_state.as_ref().map_or(0, |state| state.root_prompt_messages_json.len()),
            "checkpoint_turn_count": request.conversation_state.as_ref().map_or(0, |state| state.turns.len()),
            "conversation_history_message_count": history.map_or(0, |history| history.messages.len()),
            "hydrated_message_count": hydrated_messages.len(),
            "hydrated_image_count": hydrated_images,
            "selected_source": "root_prompt_messages_json",
        });
        let encoded = serde_json::to_vec(&summary)?;
        trace.artifact("history_projection", "byok_server", &encoded, summary);
    }
    let mut request_context = context::hydrate(request, context_sync).await?;
    if let Some(rules_dir) = local_rules_dir {
        context::merge_local_rules(&mut request_context, rules_dir);
    }
    let request_context = request_context;
    let ActionProjection {
        mode: mode_number,
        mut turn_user,
        action_context,
        mut event_id,
        input_id,
        starts_turn,
        compacting,
        background_completion,
    } = action(request)?;
    let checkpoint_mode = if request.subagent_type_name.is_some() {
        Mode::Subagent
    } else {
        mode_from_proto(mode_number)?
    };
    let mut model = model::requested_model(request)?;
    if let Some(configured_model) = store.model(&model.model_id).await? {
        configured_model.configure(&mut model);
    }
    if image_generation_enabled {
        model.supports_image_generation = true;
    }
    let dynamic = context::dynamic_mcp(request, &request_context)?;
    let subagent_model_overrides = model::overrides(request)?;
    let subagents_disabled = subagent_model_overrides
        .first()
        .is_some_and(|(_, selection)| {
            matches!(selection, crate::model::SubagentModelOverride::Disabled)
        });
    let mut checkpoint_prompt = compiler.prompt_spec(
        checkpoint_mode,
        &model,
        &dynamic
            .values()
            .map(|(_, definition)| definition.clone())
            .collect::<Vec<_>>(),
        request.suppress_subagent_progress_update_tool == Some(true),
    )?;
    if subagents_disabled {
        checkpoint_prompt.tools.retain(|tool| tool.name != "Task");
    }
    apply_system_prompt_overrides(
        &mut checkpoint_prompt.instructions,
        request.system_prompt_spec.as_ref(),
        request_context.system_prompt_override.as_ref(),
    );
    let prompt = if compacting {
        compiler.prompt_spec(Mode::Compaction, &model, &[], false)?
    } else {
        checkpoint_prompt.clone()
    };
    let proposed_base_checkpoint_id = match base_messages.as_mut() {
        Some(messages) if !messages.is_empty() => {
            validate_prompt_root(messages)?;
            messages.retain(|message| {
                !(message.role == Role::System && message.origin == Origin::Prompt)
            });
            store.import_checkpoint(&conversation_id, messages).await?
        }
        Some(_) | None => store.ensure_conversation(&conversation_id).await?,
    };
    let base_checkpoint_id = match input_id.as_deref() {
        Some(input_id) => {
            store
                .anchor_input(&conversation_id, input_id, proposed_base_checkpoint_id)
                .await?
        }
        None => proposed_base_checkpoint_id,
    };
    let mut projected_user_context = if input_id.is_some() && !compacting && !background_completion
    {
        break_messages::compile_request_context(
            "identity",
            &request_context,
            base_messages.as_deref().unwrap_or_default(),
        )?
    } else {
        None
    };
    if event_id.is_none() {
        if let (Some(input_id), Some(user)) = (input_id.as_deref(), turn_user.as_ref()) {
            event_id = Some(
                break_messages::user_event_id(
                    input_id,
                    checkpoint_mode,
                    user,
                    &request_context,
                    &action_context,
                    projected_user_context
                        .as_ref()
                        .map(|message| &message.content),
                    compiler,
                    blob_sync,
                )
                .await?,
            );
        }
    }
    let existing_runtime = match event_id.as_deref() {
        Some(event_id) => {
            store
                .message(&conversation_id, &format!("runtime:{event_id}"))
                .await?
        }
        _ => None,
    };
    let request_context_message = match event_id.as_deref() {
        Some(event_id) if !compacting && !background_completion => {
            let message_id = format!("request-context:{event_id}");
            match store.message(&conversation_id, &message_id).await? {
                Some(message) => Some(message),
                None if input_id.is_some() => projected_user_context.take().map(|mut message| {
                    message.message_id = message_id;
                    message
                }),
                None => break_messages::compile_request_context(
                    event_id,
                    &request_context,
                    base_messages.as_deref().unwrap_or_default(),
                )?,
            }
        }
        _ => None,
    };
    let mut initial_messages = if compacting {
        Vec::new()
    } else {
        match (turn_user.clone(), event_id) {
            (Some(mut user), Some(event_id)) if background_completion => {
                let (message, text) = match existing_runtime {
                    Some(message) => {
                        let text = runtime_message_text(&message)?;
                        (message, text)
                    }
                    None => {
                        break_messages::compile_background(
                            event_id,
                            &user,
                            &request_context,
                            &action_context,
                            blob_sync,
                        )
                        .await?
                    }
                };
                user.text = text;
                turn_user = Some(user);
                vec![message]
            }
            (Some(user), Some(event_id)) => {
                let runtime = match existing_runtime {
                    Some(message) => message,
                    None => {
                        break_messages::compile(
                            event_id,
                            checkpoint_mode,
                            &user,
                            &request_context,
                            &action_context,
                            compiler,
                            blob_sync,
                        )
                        .await?
                    }
                };
                request_context_message
                    .into_iter()
                    .chain(std::iter::once(runtime))
                    .collect()
            }
            (None, None) => Vec::new(),
            _ => {
                return Err(Error::Protocol(
                    "Cursor action has an incomplete runtime event".into(),
                ))
            }
        }
    };
    let (base_checkpoint_id, reused) = store
        .match_checkpoint_prefix(&conversation_id, base_checkpoint_id, &initial_messages)
        .await?;
    initial_messages.drain(..reused);
    let action = if compacting {
        RunAction::Compact
    } else if starts_turn {
        RunAction::Start
    } else {
        let pending_tool_round = match request
            .conversation_state
            .as_ref()
            .map(|state| state.pending_tool_calls.as_slice())
            .unwrap_or_default()
        {
            [] => None,
            [pending] => Some(messages::decode_pending(pending)?),
            pending => {
                return Err(Error::Protocol(format!(
                    "Cursor resume contains {} pending assistant messages",
                    pending.len()
                )))
            }
        };
        RunAction::Resume { pending_tool_round }
    };
    let exec = exec_context(
        request,
        &request_context,
        &conversation_id,
        &model.model_id,
        subagents_disabled,
        &subagent_model_overrides,
    );
    let initial_model_display_name = model.display_name.clone();
    Ok((
        PreparedRun {
            run_id,
            cursor_request_id: Some(request_id.into()),
            conversation_id,
            kind: RunKind::Root,
            model,
            prompt,
            initial_messages,
            action,
            base_checkpoint_id,
        },
        CursorRunContext {
            request_id: request_id.into(),
            mode: mode_number,
            turn_user,
            exec,
            dynamic_tools: dynamic
                .into_iter()
                .map(|(name, (wire, _))| (name, wire))
                .collect(),
            checkpoint_prompt,
            compacting,
            background_completion,
            client_supports_routed_model_update: request.client_supports_routed_model_update
                == Some(true),
            emit_model_call_usage: request.emit_model_call_usage == Some(true),
            initial_model_display_name,
            next_interaction_query_id: request.next_interaction_query_id,
        },
    ))
}

fn apply_system_prompt_overrides(
    instructions: &mut String,
    request_spec: Option<&pb::SystemPromptSpec>,
    context_override: Option<&pb::SystemPromptSpec>,
) {
    // Apply RequestContext.system_prompt_override first, then AgentRunRequest.system_prompt_spec
    // so an explicit per-request spec takes precedence while remaining deterministic across turns.
    for spec in [context_override, request_spec].into_iter().flatten() {
        apply_system_prompt_spec(instructions, spec);
    }
}

fn apply_system_prompt_spec(instructions: &mut String, spec: &pb::SystemPromptSpec) {
    match spec.spec.as_ref() {
        Some(pb::system_prompt_spec::Spec::Replace(replacement)) => {
            *instructions = replacement.clone();
        }
        Some(pb::system_prompt_spec::Spec::Append(suffix)) => {
            if suffix.is_empty() {
                return;
            }
            if !instructions.is_empty() && !instructions.ends_with('\n') {
                instructions.push_str("\n\n");
            }
            instructions.push_str(suffix);
        }
        None => {}
    }
}

fn runtime_message_text(message: &CanonicalMessage) -> Result<String> {
    let MessageContent::Parts { parts } = &message.content else {
        return Err(Error::Protocol(
            "stored runtime message does not contain parts".into(),
        ));
    };
    let Some(ContentPart::Text { text }) = parts.first() else {
        return Err(Error::Protocol(
            "stored runtime message does not start with text".into(),
        ));
    };
    Ok(text.clone())
}

fn validate_prompt_root(messages: &[CanonicalMessage]) -> Result<()> {
    let prompts = messages
        .iter()
        .filter(|message| message.role == Role::System && message.origin == Origin::Prompt)
        .collect::<Vec<_>>();
    let [prompt] = prompts.as_slice() else {
        return Err(Error::Protocol(format!(
            "Cursor history contains {} system prompt roots",
            prompts.len()
        )));
    };
    let MessageContent::Parts { parts } = &prompt.content else {
        return Err(Error::Protocol(
            "Cursor system prompt root is not textual content".into(),
        ));
    };
    let [ContentPart::Text { .. }] = parts.as_slice() else {
        return Err(Error::Protocol(
            "Cursor system prompt root is not one text part".into(),
        ));
    };
    Ok(())
}

fn execution_run_id(request_id: &str) -> RunId {
    let execution_id = Uuid::new_v4().simple().to_string();
    RunId::new(format!("{request_id}:{}", &execution_id[..8]))
}

fn action(request: &pb::AgentRunRequest) -> Result<ActionProjection> {
    let conversation_mode = request
        .conversation_state
        .as_ref()
        .and_then(|state| state.mode);
    let mode = conversation_mode.unwrap_or(pb::AgentMode::Agent as i32);
    let Some(action) = request
        .action
        .as_ref()
        .and_then(|action| action.action.as_ref())
    else {
        return Ok(ActionProjection {
            mode,
            turn_user: None,
            action_context: String::new(),
            event_id: None,
            input_id: None,
            starts_turn: false,
            compacting: false,
            background_completion: false,
        });
    };
    match action {
        pb::conversation_action::Action::UserMessageAction(action) => {
            let mut user = action.user_message.clone().ok_or_else(|| {
                Error::Protocol("Cursor user message action has no UserMessage".into())
            })?;
            break_messages::ensure_user_message_id(&mut user);
            let mode = if user.mode == pb::AgentMode::Unspecified as i32 {
                conversation_mode.unwrap_or(user.mode)
            } else {
                user.mode
            };
            if user.text.trim() == "/summarize" {
                return Ok(ActionProjection {
                    mode,
                    turn_user: Some(user.clone()),
                    action_context: String::new(),
                    event_id: None,
                    input_id: None,
                    starts_turn: false,
                    compacting: true,
                    background_completion: false,
                });
            }
            let mut context = action
                .prepend_user_messages
                .iter()
                .map(|message| message.text.trim())
                .filter(|text| !text.is_empty())
                .map(str::to_string)
                .collect::<Vec<_>>();
            context.extend(
                user.subagent_system_reminder
                    .iter()
                    .filter(|text| !text.is_empty())
                    .cloned(),
            );
            context.extend(goal_directive(&user.text));
            let input_id = format!("cursor:user:{}", user.message_id);
            Ok(ActionProjection {
                mode,
                turn_user: Some(user.clone()),
                action_context: context.join("\n\n"),
                event_id: None,
                input_id: Some(input_id),
                starts_turn: true,
                compacting: false,
                background_completion: false,
            })
        }
        pb::conversation_action::Action::BackgroundTaskCompletionAction(action) => {
            let projection = insert_messages::project(action, mode)?;
            let event_id = projection.turn_user.message_id.clone();
            Ok(ActionProjection {
                mode,
                action_context: projection.context,
                event_id: Some(event_id),
                input_id: None,
                turn_user: Some(projection.turn_user),
                starts_turn: true,
                compacting: false,
                background_completion: true,
            })
        }
        pb::conversation_action::Action::ExecutePlanAction(action) => execute_plan(action),
        pb::conversation_action::Action::GoalContinuationAction(_) => {
            goal_continuation(request, mode)
        }
        pb::conversation_action::Action::SummarizeAction(_) => Ok(ActionProjection {
            mode,
            turn_user: None,
            action_context: String::new(),
            event_id: None,
            input_id: None,
            starts_turn: false,
            compacting: true,
            background_completion: false,
        }),
        _ => Ok(ActionProjection {
            mode,
            turn_user: None,
            action_context: String::new(),
            event_id: None,
            input_id: None,
            starts_turn: false,
            compacting: false,
            background_completion: false,
        }),
    }
}

fn goal_directive(text: &str) -> Option<String> {
    let text = text.trim();
    let objective = text
        .strip_prefix("/goal")
        .filter(|rest| rest.starts_with(char::is_whitespace))
        .or_else(|| {
            text.strip_suffix("/goal")
                .filter(|rest| rest.ends_with(char::is_whitespace))
        })?
        .trim();
    if objective.is_empty() {
        return None;
    }
    Some(format!(
        "<goal_command>\nThe user invoked the /goal command with the objective: {objective}\nCall the CreateGoal tool with this objective, then work toward it autonomously until it is met. When the objective is fully achieved call UpdateGoal with status \"complete\"; call UpdateGoal with status \"cleared\" if the goal should be abandoned.\n</goal_command>"
    ))
}

fn goal_continuation(request: &pb::AgentRunRequest, mode: i32) -> Result<ActionProjection> {
    let empty = || {
        Ok(ActionProjection {
            mode,
            turn_user: None,
            action_context: String::new(),
            event_id: None,
            input_id: None,
            starts_turn: false,
            compacting: false,
            background_completion: false,
        })
    };
    let Some(goal) = request
        .conversation_state
        .as_ref()
        .and_then(|state| state.goal_state.as_ref())
    else {
        return empty();
    };
    let status = pb::GoalStatus::try_from(goal.status).unwrap_or(pb::GoalStatus::Unspecified);
    if status != pb::GoalStatus::Active || goal.objective.trim().is_empty() {
        return empty();
    }
    let message_id = format!(
        "goal-continuation:{}:{}",
        goal.goal_id, goal.continuation_count
    );
    Ok(ActionProjection {
        mode,
        turn_user: Some(pb::UserMessage {
            text: format!(
                "Continue working toward the active goal until it is fully achieved.\n\nGoal: {}",
                goal.objective.trim()
            ),
            message_id: message_id.clone(),
            mode,
            is_simulated_msg: Some(true),
            simulated_msg_reason: Some(pb::SimulatedMsgReason::GoalContinuation as i32),
            simulated_message_metadata: Some(pb::user_message::SimulatedMessageMetadata {
                ..Default::default()
            }),
            ..Default::default()
        }),
        action_context: String::new(),
        event_id: Some(message_id),
        input_id: None,
        starts_turn: true,
        compacting: false,
        background_completion: false,
    })
}

fn execute_plan(action: &pb::ExecutePlanAction) -> Result<ActionProjection> {
    let plan = action
        .plan_file_content
        .as_deref()
        .or_else(|| action.plan.as_ref().map(|plan| plan.plan.as_str()))
        .filter(|plan| !plan.trim().is_empty())
        .ok_or_else(|| Error::Protocol("ExecutePlan is missing plan content".into()))?;
    let source = action
        .plan_file_uri
        .as_deref()
        .or(action.plan_file_path.as_deref())
        .filter(|source| !source.is_empty());
    let action_context = match source {
        Some(source) => {
            format!("<approved_plan>\n<plan_file>{source}</plan_file>\n{plan}\n</approved_plan>")
        }
        None => format!("<approved_plan>\n{plan}\n</approved_plan>"),
    };
    let identity = BlobId::digest(
        format!(
            "{}\0{}\0{}\0{}\0{}",
            action.execution_mode,
            action.plan_id.as_deref().unwrap_or_default(),
            action.kickoff_message_id.as_deref().unwrap_or_default(),
            source.unwrap_or_default(),
            plan,
        )
        .as_bytes(),
    )
    .to_base64();
    let event_id = format!("execute-plan:{identity}");
    Ok(ActionProjection {
        mode: action.execution_mode,
        turn_user: Some(pb::UserMessage {
            text: "Execute the approved plan.".into(),
            message_id: event_id.clone(),
            mode: action.execution_mode,
            ..Default::default()
        }),
        action_context,
        event_id: Some(event_id),
        input_id: None,
        starts_turn: true,
        compacting: false,
        background_completion: false,
    })
}

pub(super) fn mode_from_proto(mode: i32) -> Result<Mode> {
    let mode = pb::AgentMode::try_from(mode)
        .map_err(|_| Error::Protocol(format!("unknown Cursor agent mode: {mode}")))?;
    match mode {
        pb::AgentMode::Agent => Ok(Mode::Agent),
        pb::AgentMode::Ask => Ok(Mode::Ask),
        pb::AgentMode::Plan => Ok(Mode::Plan),
        pb::AgentMode::Debug => Ok(Mode::Debug),
        pb::AgentMode::Multitask => Ok(Mode::Multitask),
        mode => Err(Error::Protocol(format!(
            "unsupported Cursor agent mode: {}",
            mode.as_str_name()
        ))),
    }
}

fn exec_context(
    request: &pb::AgentRunRequest,
    request_context: &pb::RequestContext,
    conversation_id: &ConversationId,
    model_id: &str,
    subagents_disabled: bool,
    overrides: &[(
        crate::model::SubagentKind,
        crate::model::SubagentModelOverride,
    )],
) -> ExecContext {
    let subagent_model = overrides.first().map(|(_, value)| match value {
        crate::model::SubagentModelOverride::Explicit(model) => {
            SubagentModel::Model(model.model_id.clone())
        }
        crate::model::SubagentModelOverride::Inherit => SubagentModel::Model(model_id.into()),
        crate::model::SubagentModelOverride::Disabled => SubagentModel::Disabled,
    });
    ExecContext {
        conversation_id: conversation_id.to_string(),
        root_conversation_id: request
            .conversation_group_id
            .clone()
            .unwrap_or_else(|| conversation_id.to_string()),
        default_subagent_model: model_id.into(),
        subagent_model,
        allow_subagents: request.subagent_type_name.is_none() && !subagents_disabled,
        subagents_disabled,
        terminals_folder: request_context
            .env
            .as_ref()
            .map(|env| env.terminals_folder.clone())
            .unwrap_or_default(),
        workspace_root: request_context.env.as_ref().and_then(|env| {
            env.workspace_paths
                .first()
                .filter(|path| !path.trim().is_empty())
                .or_else(|| (!env.project_folder.trim().is_empty()).then_some(&env.project_folder))
                .map(std::path::PathBuf::from)
        }),
        admin_command_denylist: request_context.admin_command_denylist.clone(),
        mcp_routes: context::meta_mcp_routes(request_context),
    }
}

#[cfg(test)]
mod tests {
    use super::{action, goal_directive};
    use crate::cursor::protocol::proto::agent::v1 as pb;

    fn request_with_action(
        action: pb::conversation_action::Action,
        goal_state: Option<pb::GoalState>,
    ) -> pb::AgentRunRequest {
        pb::AgentRunRequest {
            action: Some(pb::ConversationAction {
                action: Some(action),
                ..Default::default()
            }),
            conversation_state: Some(pb::ConversationStateStructure {
                mode: Some(pb::AgentMode::Agent as i32),
                goal_state,
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    #[test]
    fn goal_command_text_produces_a_create_goal_directive() {
        let directive = goal_directive("/goal keep iterating until the build is green").unwrap();
        assert!(directive.contains("CreateGoal"));
        assert!(directive.contains("keep iterating until the build is green"));
        assert!(goal_directive("/goal").is_none());
        assert!(goal_directive("please /goal this").is_none());
        assert!(goal_directive("/goals are useful").is_none());
        assert!(goal_directive("explain `/goal`").is_none());
        assert!(goal_directive("example:\n```\n/goal run tests\n```").is_none());
        assert!(goal_directive("no command here").is_none());
    }

    #[test]
    fn goal_command_after_the_objective_produces_a_create_goal_directive() {
        let directive = goal_directive("then you need to fix it until it hit lobby /goal")
            .expect("a trailing /goal must activate the user's objective");
        assert!(directive.contains("CreateGoal"));
        assert!(directive.contains("then you need to fix it until it hit lobby"));
        let multiline =
            goal_directive("Fix the build.\nRun tests until they pass.\n/goal").unwrap();
        assert!(multiline.contains("Fix the build.\nRun tests until they pass."));
        let prefix = goal_directive("/goal Fix the build.\nRun tests until they pass.").unwrap();
        assert!(prefix.contains("Fix the build.\nRun tests until they pass."));
    }

    #[test]
    fn goal_continuation_projects_a_simulated_turn() {
        let request = request_with_action(
            pb::conversation_action::Action::GoalContinuationAction(
                pb::GoalContinuationAction::default(),
            ),
            Some(pb::GoalState {
                conversation_id: "conv".into(),
                goal_id: "goal-1".into(),
                objective: "find the screenshot function".into(),
                status: pb::GoalStatus::Active as i32,
                continuation_count: 3,
                ..Default::default()
            }),
        );
        let projection = action(&request).unwrap();
        assert!(projection.starts_turn);
        let user = projection.turn_user.expect("continuation must add a turn");
        assert_eq!(user.is_simulated_msg, Some(true));
        assert_eq!(
            user.simulated_msg_reason,
            Some(pb::SimulatedMsgReason::GoalContinuation as i32)
        );
        assert!(user.text.contains("find the screenshot function"));
        assert_eq!(user.message_id.as_str(), "goal-continuation:goal-1:3");
        assert_eq!(
            projection.event_id.as_deref(),
            Some(user.message_id.as_str())
        );
    }

    #[test]
    fn goal_continuation_without_active_goal_projects_nothing() {
        for goal_state in [
            None,
            Some(pb::GoalState {
                goal_id: "goal-1".into(),
                objective: "done".into(),
                status: pb::GoalStatus::Complete as i32,
                ..Default::default()
            }),
        ] {
            let request = request_with_action(
                pb::conversation_action::Action::GoalContinuationAction(
                    pb::GoalContinuationAction::default(),
                ),
                goal_state,
            );
            let projection = action(&request).unwrap();
            assert!(!projection.starts_turn);
            assert!(projection.turn_user.is_none());
        }
    }

    #[test]
    fn goal_user_message_carries_the_directive_as_action_context() {
        let request = request_with_action(
            pb::conversation_action::Action::UserMessageAction(pb::UserMessageAction {
                user_message: Some(pb::UserMessage {
                    text: "/goal audit every handler".into(),
                    message_id: "msg-1".into(),
                    ..Default::default()
                }),
                ..Default::default()
            }),
            None,
        );
        let projection = action(&request).unwrap();
        assert!(projection.action_context.contains("<goal_command>"));
        assert!(projection.action_context.contains("audit every handler"));
    }

    #[test]
    fn system_prompt_spec_replace_and_append_are_deterministic() {
        let mut base = "Base instructions".to_string();
        super::apply_system_prompt_overrides(
            &mut base,
            Some(&pb::SystemPromptSpec {
                spec: Some(pb::system_prompt_spec::Spec::Append("Extra rules".into())),
            }),
            None,
        );
        assert_eq!(base, "Base instructions\n\nExtra rules");

        let mut replaced = "Base instructions".to_string();
        super::apply_system_prompt_overrides(
            &mut replaced,
            Some(&pb::SystemPromptSpec {
                spec: Some(pb::system_prompt_spec::Spec::Replace(
                    "Custom system".into(),
                )),
            }),
            Some(&pb::SystemPromptSpec {
                spec: Some(pb::system_prompt_spec::Spec::Append("Ignored".into())),
            }),
        );
        assert_eq!(replaced, "Custom system");

        let mut combined = "Base instructions".to_string();
        super::apply_system_prompt_overrides(
            &mut combined,
            Some(&pb::SystemPromptSpec {
                spec: Some(pb::system_prompt_spec::Spec::Append(
                    "Request append".into(),
                )),
            }),
            Some(&pb::SystemPromptSpec {
                spec: Some(pb::system_prompt_spec::Spec::Append(
                    "Context append".into(),
                )),
            }),
        );
        assert_eq!(
            combined,
            "Base instructions\n\nContext append\n\nRequest append"
        );
    }
}
