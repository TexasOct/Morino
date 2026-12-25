use serde_json::Value;

mod wire;
use morino_domain::session::activity::{
    DetachedActivityKind, DetachedActivitySnapshot, DetachedActivityState, ToolActivityProjection,
};
pub use wire::{
    BackgroundTaskStatusWire, BackgroundTaskWire, SubagentLaunchStatusWire, SubagentLaunchWire,
    SubagentNotificationStatusWire, SubagentNotificationWire,
};
pub fn adapt_tool_result(
    payload: &Value,
    source_tool_call_id: Option<&str>,
) -> Option<ToolActivityProjection> {
    let details = payload.get("details")?;

    if let Some(task) = details.get("task") {
        return Some(ToolActivityProjection {
            snapshots: vec![parse_background_task(
                task,
                source_tool_call_id.map(str::to_owned),
            )?],
            replaces_tool_activity: true,
        });
    }

    if let Some(tasks) = details.get("tasks") {
        let tasks = tasks.as_array()?;
        if tasks.is_empty() {
            return None;
        }
        let snapshots = tasks
            .iter()
            .filter_map(|task| parse_background_task(task, None))
            .collect::<Vec<_>>();
        if snapshots.is_empty() {
            return None;
        }
        return Some(ToolActivityProjection {
            snapshots,
            replaces_tool_activity: false,
        });
    }

    parse_subagent_launch(details, source_tool_call_id.map(str::to_owned)).map(|snapshot| {
        ToolActivityProjection {
            snapshots: vec![snapshot],
            replaces_tool_activity: true,
        }
    })
}

pub fn adapt_custom_message(
    custom_type: Option<&str>,
    details: Option<&Value>,
) -> Option<Vec<DetachedActivitySnapshot>> {
    let details = details?;
    match custom_type? {
        "background-task-notification" => Some(vec![parse_background_task(details, None)?]),
        "subagent-notification" => {
            let mut snapshots = vec![parse_subagent_notification(details)?];
            if let Some(others) = details.get("others").and_then(Value::as_array) {
                snapshots.extend(others.iter().filter_map(parse_subagent_notification));
            }
            Some(snapshots)
        }
        _ => None,
    }
}

fn parse_background_task(
    details: &Value,
    source_tool_call_id: Option<String>,
) -> Option<DetachedActivitySnapshot> {
    details.as_object()?;
    let task: BackgroundTaskWire = serde_json::from_value(details.clone()).ok()?;
    let state = match task.status {
        BackgroundTaskStatusWire::Queued => DetachedActivityState::Queued,
        BackgroundTaskStatusWire::Running => DetachedActivityState::Running,
        BackgroundTaskStatusWire::Completed => DetachedActivityState::Succeeded,
        BackgroundTaskStatusWire::Failed => DetachedActivityState::Failed,
        BackgroundTaskStatusWire::Killed => DetachedActivityState::Cancelled,
        BackgroundTaskStatusWire::Interrupted => DetachedActivityState::Interrupted,
    };
    let label = task
        .name
        .or(task.description)
        .or(task.command)
        .unwrap_or_else(|| "Background task".into());

    Some(DetachedActivitySnapshot {
        kind: DetachedActivityKind::BackgroundTask,
        external_id: task.id,
        label,
        state,
        source_tool_call_id,
        output_path: task.output_path,
        error: task.error,
        details: details.clone(),
    })
}

fn parse_subagent_launch(
    details: &Value,
    source_tool_call_id: Option<String>,
) -> Option<DetachedActivitySnapshot> {
    details.as_object()?;
    let launch: SubagentLaunchWire = serde_json::from_value(details.clone()).ok()?;
    let label = launch
        .description
        .or(launch.display_name)
        .or(launch.subagent_type)
        .unwrap_or_else(|| "Subagent".into());

    Some(DetachedActivitySnapshot {
        kind: DetachedActivityKind::Subagent,
        external_id: launch.agent_id,
        label,
        state: DetachedActivityState::Running,
        source_tool_call_id,
        output_path: launch.output_file,
        error: launch.error,
        details: details.clone(),
    })
}

fn parse_subagent_notification(details: &Value) -> Option<DetachedActivitySnapshot> {
    details.as_object()?;
    let notification: SubagentNotificationWire = serde_json::from_value(details.clone()).ok()?;
    let state = match notification.status {
        SubagentNotificationStatusWire::Running => DetachedActivityState::Running,
        SubagentNotificationStatusWire::Queued => DetachedActivityState::Queued,
        SubagentNotificationStatusWire::Completed => DetachedActivityState::Succeeded,
        SubagentNotificationStatusWire::Failed => DetachedActivityState::Failed,
        SubagentNotificationStatusWire::Aborted => DetachedActivityState::Cancelled,
        SubagentNotificationStatusWire::Interrupted => DetachedActivityState::Interrupted,
    };

    Some(DetachedActivitySnapshot {
        kind: DetachedActivityKind::Subagent,
        external_id: notification.id,
        label: notification
            .description
            .unwrap_or_else(|| "Subagent".into()),
        state,
        source_tool_call_id: None,
        output_path: notification.output_file,
        error: notification.error,
        details: details.clone(),
    })
}

#[cfg(test)]
mod tests;
