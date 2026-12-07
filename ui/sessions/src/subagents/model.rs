//! Retained presentation identity. No command or runtime authority lives here.
use std::collections::HashSet;

use octarium_domain::session::subagents::{
    SubagentActivity, SubagentHostStep, SubagentInspection, SubagentNode, SubagentNodeKind,
    SubagentSnapshot, SubagentState,
    observation::{
        InspectProducer, ObservationFreshness, ObservationIdentity, ObservationInspection,
        ObservationNode, ObservationNodeKind, ObservationSnapshot, ObservationTarget,
    },
};

#[derive(Clone, Debug)]
pub struct Row {
    pub key: String,
    pub run: String,
    pub child: Option<String>,
    pub label: String,
    pub state: SubagentState,
    pub kind: SubagentNodeKind,
    pub activity: Option<SubagentActivity>,
    pub host: Option<SubagentHostStep>,
    pub updated_at: Option<f64>,
    pub depth: usize,
    pub branch: bool,
    pub observation: Option<ObservationTarget>,
    pub freshness: Option<ObservationFreshness>,
    pub elapsed: Option<std::time::Duration>,
}

pub fn folded_step(node: &SubagentNode) -> Option<&SubagentNode> {
    if let [child] = node.children.as_slice()
        && child.kind == SubagentNodeKind::Step
        && child.label == node.label
        && child.state == node.state
        && child.host_step.is_none()
        && node.host_step.is_none()
        && child.observation_target == node.observation_target
    {
        Some(child)
    } else {
        None
    }
}
pub fn children(node: &SubagentNode) -> &[SubagentNode] {
    folded_step(node).map_or(&node.children, |step| &step.children)
}
pub fn activity(node: &SubagentNode) -> Option<SubagentActivity> {
    let child = folded_step(node).and_then(|step| step.activity.clone());
    match (node.activity.clone(), child) {
        (Some(mut parent), Some(child)) => {
            parent.state = parent.state.or(child.state);
            parent.current_tool = parent.current_tool.or(child.current_tool);
            parent.last_activity_at = parent.last_activity_at.or(child.last_activity_at);
            parent.current_tool_started_at = parent
                .current_tool_started_at
                .or(child.current_tool_started_at);
            parent.turn_count = parent.turn_count.or(child.turn_count);
            parent.tool_count = parent.tool_count.or(child.tool_count);
            Some(parent)
        }
        (parent, child) => parent.or(child),
    }
}

pub fn rows(snapshot: &SubagentSnapshot, collapsed: &HashSet<String>) -> Vec<Row> {
    legacy_rows(snapshot, collapsed, false)
}

pub fn legacy_rows(
    snapshot: &SubagentSnapshot,
    collapsed: &HashSet<String>,
    full_tree: bool,
) -> Vec<Row> {
    fn visit(
        node: &SubagentNode,
        run: &str,
        parent: &str,
        depth: usize,
        collapsed: &HashSet<String>,
        out: &mut Vec<Row>,
        full_tree: bool,
    ) {
        // Length framing keeps arbitrary separators in extension IDs unambiguous.
        let key = format!("{parent}/{}:{}", node.id.len(), node.id);
        let nested = if full_tree {
            &node.children
        } else {
            children(node)
        };
        out.push(Row {
            key: key.clone(),
            run: run.into(),
            child: (depth > 0).then(|| node.id.clone()),
            label: node.label.clone(),
            state: node.state,
            kind: node.kind,
            activity: activity(node),
            host: node.host_step.clone(),
            updated_at: match (
                node.updated_at,
                folded_step(node).and_then(|step| step.updated_at),
            ) {
                (Some(parent), Some(child)) => Some(parent.max(child)),
                (parent, child) => parent.or(child),
            },
            depth,
            branch: !nested.is_empty(),
            observation: node
                .observation_target
                .clone()
                .or_else(|| folded_step(node)?.observation_target.clone()),
            freshness: None,
            elapsed: finished_elapsed(node.state, node.started_at, node.ended_at),
        });
        if !collapsed.contains(&key) {
            for child in nested {
                visit(child, run, &key, depth + 1, collapsed, out, full_tree);
            }
        }
    }
    let mut out = Vec::new();
    for run in &snapshot.runs {
        visit(run, &run.id, "", 0, collapsed, &mut out, full_tree);
    }
    out
}

/// The full tree owns inventory. Only exact, currently advertised links grant
/// companion detail; foreground captures absent from that tree may be appended.
pub fn inventory_rows(
    inventory: Option<&SubagentSnapshot>,
    observed: Option<&ObservationSnapshot>,
    collapsed: &HashSet<String>,
) -> Vec<Row> {
    inventory_rows_with_tree(inventory, observed, collapsed, false)
}

pub fn inventory_rows_with_tree(
    inventory: Option<&SubagentSnapshot>,
    observed: Option<&ObservationSnapshot>,
    collapsed: &HashSet<String>,
    full_tree: bool,
) -> Vec<Row> {
    // A job without observation evidence is not a browsable child conversation,
    // including before observer discovery or on unsupported runtimes.
    if observed.is_none() {
        return Vec::new();
    }
    // The browser lists conversations, not the producer's internal jobs. These
    // independent captures have no execution-owned inventory link: only show
    // their exact session identities, including when the capture set is empty.
    if let Some(snapshot) = observed
        && snapshot.inventory_mode.as_deref() == Some("independent-companion")
    {
        return observation_rows(snapshot, collapsed, full_tree);
    }
    let companion = observed.is_some_and(|s| {
        matches!(
            s.inventory_mode.as_deref(),
            Some("full-tree-companion" | "native-tree-companion")
        )
    }) || inventory.is_some_and(|s| s.observation_companion.is_some());
    if !companion {
        return observed
            .map(|s| observation_rows(s, collapsed, full_tree))
            .or_else(|| inventory.map(|s| legacy_rows(s, collapsed, full_tree)))
            .unwrap_or_default();
    }
    let mut result = inventory
        .map(|s| legacy_rows(s, collapsed, full_tree))
        .unwrap_or_default();
    let advertised: std::collections::HashMap<_, _> = observed
        .into_iter()
        .flat_map(|s| observed_rows(s, &HashSet::new()))
        .filter_map(|row| Some((row.observation?.identity, row.freshness)))
        .collect();
    // Display correspondence follows the child conversation, never the capture
    // connection: a rotated epoch must not drop a proven link and re-append the
    // same child as a second card. Authority still revalidates the epoch.
    let marker_valid = inventory
        .and_then(|s| s.observation_companion.as_ref())
        .zip(observed)
        .is_some_and(|(marker, s)| {
            marker.version == 1 && marker.owner_session_uuid == s.owner_session_uuid
        });
    for row in &mut result {
        let Some(identity) = row
            .observation
            .as_ref()
            .filter(|_| marker_valid)
            .map(|target| target.identity.clone())
        else {
            row.observation = None;
            continue;
        };
        match advertised.get(&identity) {
            Some(freshness) => row.freshness = *freshness,
            // A link without a capture in the live snapshot grants no detail.
            None => row.observation = None,
        }
    }
    let linked: HashSet<_> = inventory
        .into_iter()
        .flat_map(|s| rows(s, &HashSet::new()))
        .filter_map(|row| row.observation)
        .map(|target| target.identity)
        .collect();
    if let Some(snapshot) = observed {
        use octarium_domain::session::subagents::observation::ObservationExecution;
        for root in &snapshot.roots {
            // Async, workflow, host and uncaptured inventory stay in the full tree.
            if root.execution != Some(ObservationExecution::Foreground) {
                continue;
            }
            fn unlinked(
                mut node: ObservationNode,
                linked: &HashSet<ObservationIdentity>,
            ) -> Option<ObservationNode> {
                if linked.contains(&node.identity) {
                    return None;
                }
                let had_children = !node.children.is_empty();
                node.children = node
                    .children
                    .into_iter()
                    .filter_map(|child| unlinked(child, linked))
                    .collect();
                if node.kind == ObservationNodeKind::Run && had_children && node.children.is_empty()
                {
                    return None;
                }
                Some(node)
            }
            let Some(root) = unlinked(root.clone(), &linked) else {
                continue;
            };
            let mut foreground = snapshot.clone();
            foreground.roots = vec![root];
            let projected = observation_rows(&foreground, collapsed, full_tree);
            result.extend(projected);
        }
    }
    result
}

pub fn observed_rows(snapshot: &ObservationSnapshot, collapsed: &HashSet<String>) -> Vec<Row> {
    observation_rows(snapshot, collapsed, false)
}

pub fn observation_rows(
    snapshot: &ObservationSnapshot,
    collapsed: &HashSet<String>,
    full_tree: bool,
) -> Vec<Row> {
    fn visit(
        node: &ObservationNode,
        snapshot: &ObservationSnapshot,
        depth: usize,
        collapsed: &HashSet<String>,
        out: &mut Vec<Row>,
        full_tree: bool,
    ) {
        // Preserve all wrappers in the explicit full-tree view.
        if !full_tree
            && node.kind == ObservationNodeKind::Run
            && node.mode.as_deref() != Some("workflow")
            && let [child] = node.children.as_slice()
            && child.kind == ObservationNodeKind::Agent
            && child.identity.run_id == node.identity.run_id
            && child.identity.owner_session_uuid == node.identity.owner_session_uuid
            && child.identity.provider_id == node.identity.provider_id
            && child.parent.as_ref().is_none_or(|parent| parent == &node.identity)
            && node.host_step.is_none()
            && child.host_step.is_none()
            // A single-run container names its mode, not a separate task.
            // Its full evidence remains reachable in the explicit tree.
            && (node.mode.as_deref() == Some("single") || node.label == child.label)
            && node.state == child.state
        {
            visit(child, snapshot, depth, collapsed, out, full_tree);
            return;
        }
        let identity = &node.identity;
        let key = serde_json::to_string(&[
            &identity.owner_session_uuid,
            &identity.provider_id,
            &identity.run_id,
            &identity.node_id,
        ])
        .expect("string tuple serializes");
        let kind = match node.kind {
            ObservationNodeKind::Run if node.mode.as_deref() == Some("workflow") => {
                SubagentNodeKind::Workflow
            }
            ObservationNodeKind::Run => SubagentNodeKind::Subagent,
            ObservationNodeKind::Agent => SubagentNodeKind::Step,
            ObservationNodeKind::HostStep => SubagentNodeKind::HostStep,
        };
        out.push(Row {
            key: key.clone(),
            run: identity.run_id.clone(),
            child: Some(identity.node_id.clone()),
            label: node.label.clone(),
            state: node.state,
            kind,
            activity: node.activity.clone(),
            host: node.host_step.clone(),
            updated_at: node.updated_at,
            depth,
            branch: !node.children.is_empty(),
            observation: Some(ObservationTarget {
                identity: identity.clone(),
                epoch: snapshot.epoch.clone(),
            }),
            freshness: node.freshness,
            elapsed: finished_elapsed(node.state, node.started_at, node.ended_at),
        });
        if !collapsed.contains(&key) {
            for child in &node.children {
                visit(child, snapshot, depth + 1, collapsed, out, full_tree);
            }
        }
    }
    let mut rows = Vec::new();
    for root in presented_captures(&snapshot.roots) {
        visit(root, snapshot, 0, collapsed, &mut rows, full_tree);
    }
    rows
}

/// One child conversation is one card: a producer that reconnects reports the
/// same `run_id` under a new capture node id, so the freshest connection
/// replaces the stale one instead of repeating the child.
pub fn presented_captures(roots: &[ObservationNode]) -> Vec<&ObservationNode> {
    fn rank(node: &ObservationNode) -> u8 {
        match node.freshness {
            Some(ObservationFreshness::Live) => 3,
            Some(ObservationFreshness::LastKnown) => 2,
            Some(ObservationFreshness::Disconnected) => 1,
            None => 0,
        }
    }
    let mut kept: Vec<&ObservationNode> = Vec::new();
    for root in roots {
        match kept
            .iter()
            .position(|presented| presented.identity.same_child(&root.identity))
        {
            // Equal freshness keeps the later root: roots are published in
            // capture order, so the later connection is the current one.
            Some(index) if rank(root) >= rank(kept[index]) => kept[index] = root,
            Some(_) => {}
            None => kept.push(root),
        }
    }
    kept
}

pub fn adapt_inspection(inspection: &ObservationInspection) -> SubagentInspection {
    use octarium_domain::session::subagents::{InspectionTruncated, SubagentInspectReply};
    let reply = &inspection.reply;
    SubagentInspection {
        history: inspection.history.clone(),
        source: inspection.source.clone(),
        reply: SubagentInspectReply {
            history: reply.history.clone(),
            kind: reply.kind.clone(),
            version: reply.version,
            request_id: reply.request_id.clone(),
            async_id: Some(reply.target.identity.run_id.clone()),
            child_id: Some(reply.target.identity.node_id.clone()),
            status: reply.status,
            label: reply.label.clone(),
            task: reply.task.clone(),
            messages: reply.messages.clone(),
            final_output: reply.final_output.clone(),
            error: reply.error.clone(),
            truncated: Some(InspectionTruncated {
                task: reply.truncated.task,
                messages: reply
                    .truncated
                    .messages
                    .saturating_add(u64::from(reply.truncated.transcript)),
                final_output: reply.truncated.final_output,
            }),
        },
    }
}

pub fn observation_source(inspection: &ObservationInspection, tab: DetailTab) -> Option<String> {
    // An explicit plugin reply describes status only; its preview blocks never
    // stand in for this child's transcript. Unmarked legacy replies keep the
    // documented literal fallback.
    if tab == DetailTab::Transcript && inspection.reply.producer == Some(InspectProducer::Plugin) {
        return None;
    }
    if tab == DetailTab::Transcript
        && inspection.history.is_none()
        && inspection.reply.stream.is_some()
    {
        let messages = crate::subagents::stream::live_messages(inspection);
        return (!messages.is_empty())
            .then(|| {
                messages
                    .iter()
                    .map(|message| {
                        // Adjacent producer blocks merge into this normalized
                        // source, while preview text may still be the first block.
                        // Export the complete envelope like canonical Source/Copy;
                        // legacy evidence without normalization stays literal.
                        message.normalized.as_ref().map_or_else(
                            || message.text.clone(),
                            |evidence| {
                                serde_json::to_string(&evidence.message.raw)
                                    .expect("normalized child source")
                            },
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("\n\n")
            })
            .or_else(|| inspection.reply.transcript.clone());
    }
    if tab == DetailTab::Transcript
        && inspection.history.is_none()
        && inspection.reply.messages.is_empty()
    {
        return inspection.reply.transcript.clone();
    }
    source(&adapt_inspection(inspection), tab)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DetailTab {
    #[default]
    Task,
    Transcript,
    Output,
}

/// Count executions with no nested execution in the complete inventory. Host
/// evidence below an agent does not turn that agent into a structural wrapper.
/// Workflow/run containers and host evidence are not additional task entries.
pub fn task_count(rows: &[Row]) -> usize {
    (0..rows.len())
        .filter(|index| is_task_card(rows, *index))
        .count()
}

pub fn is_task_card(rows: &[Row], index: usize) -> bool {
    let row = &rows[index];
    matches!(
        row.kind,
        SubagentNodeKind::Subagent | SubagentNodeKind::Step
    ) && !rows
        .iter()
        .skip(index + 1)
        .take_while(|child| child.depth > row.depth)
        .any(|child| {
            matches!(
                child.kind,
                SubagentNodeKind::Subagent | SubagentNodeKind::Step
            )
        })
}

/// Default task cards omit structural containers; the full tree keeps every
/// original key, target and host record available for inspection.
pub fn task_rows(rows: Vec<Row>) -> Vec<Row> {
    let visible = (0..rows.len())
        .map(|index| is_task_card(&rows, index))
        .collect::<Vec<_>>();
    rows.into_iter()
        .zip(visible)
        .filter(|(_, visible)| *visible)
        .map(|(mut row, _)| {
            row.depth = 0;
            row.branch = false;
            row
        })
        .collect()
}

pub fn finished_elapsed(
    state: SubagentState,
    start: Option<f64>,
    end: Option<f64>,
) -> Option<std::time::Duration> {
    if matches!(
        state,
        SubagentState::Queued | SubagentState::Running | SubagentState::Paused
    ) {
        return None;
    }
    let (start, end) = (start?, end?);
    if !start.is_finite() || !end.is_finite() || start < 0. || end < start {
        return None;
    }
    // Producer v1 timestamps are Unix milliseconds. No wall-clock inference
    // from updatedAt and no borrowing the lifetime of a tool invocation.
    std::time::Duration::try_from_secs_f64((end - start) / 1000.).ok()
}

/// Last recorded facts from the exact child's active ancestry, not live runtime
/// settings. Missing history never inherits the parent session's settings.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ChildObservables {
    pub model: Option<String>,
    pub provider: Option<String>,
    pub thinking: Option<String>,
    pub context_tokens: Option<u64>,
}

pub fn child_observables(inspection: &SubagentInspection) -> ChildObservables {
    use octarium_domain::{
        HistoryApplyMode,
        session::{history::SessionEntryKind, message::MessageRole, projection::ConversationState},
    };
    let Some(batch) = inspection
        .history
        .as_ref()
        .and_then(|batch| batch.child_ancestry().ok())
    else {
        return ChildObservables::default();
    };
    let identity = batch
        .entries
        .iter()
        .rev()
        .find_map(|entry| match &entry.kind {
            SessionEntryKind::Message(message) if message.role == MessageRole::Assistant => {
                message.model_identity.clone()
            }
            SessionEntryKind::ModelChange {
                model_id: Some(model),
                provider,
            } if !model.is_empty() => Some((
                model.clone(),
                provider.clone().filter(|provider| !provider.is_empty()),
            )),
            _ => None,
        });
    // Reuse the main session's usage/record semantics. Replay effects have no
    // authority here and must not execute commands or start a runtime.
    let mut recorded = ConversationState::default();
    let _ = recorded.apply_history_batch(batch, HistoryApplyMode::Full);
    let (model, provider) =
        identity.map_or((None, None), |(model, provider)| (Some(model), provider));
    ChildObservables {
        model,
        provider,
        thinking: recorded
            .current_thinking_level
            .filter(|level| !level.is_empty()),
        context_tokens: recorded.context_tokens,
    }
}

pub fn source(inspection: &SubagentInspection, tab: DetailTab) -> Option<String> {
    match tab {
        DetailTab::Task => inspection.reply.task.clone().or_else(|| {
            use octarium_domain::session::{history::SessionEntryKind, message::MessageRole};
            let batch = inspection.history.as_ref()?.child_ancestry().ok()?;
            batch.entries.iter().find_map(|entry| match &entry.kind {
                SessionEntryKind::Message(message) if message.role == MessageRole::User => {
                    Some(message.plain_text())
                }
                _ => None,
            })
        }),
        DetailTab::Output => inspection.reply.final_output.clone(),
        DetailTab::Transcript if inspection.history.is_some() => inspection
            .history
            .as_ref()
            .unwrap()
            .child_ancestry()
            .ok()
            .map(|batch| {
                batch
                    .entries
                    .iter()
                    .map(|entry| serde_json::to_string(&entry.meta.raw).expect("raw history entry"))
                    .collect::<Vec<_>>()
                    .join("\n")
            }),
        DetailTab::Transcript => (!inspection.reply.messages.is_empty()).then(|| {
            inspection
                .reply
                .messages
                .iter()
                .map(|message| message.text.as_str())
                .collect::<Vec<_>>()
                .join("\n\n")
        }),
    }
}

#[cfg(test)]
mod tests;
