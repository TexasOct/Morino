//! Retained presentation identity. No command or runtime authority lives here.
use std::{
    collections::{HashMap, HashSet},
    time::Duration,
};

use morino_domain::{
    HistoryApplyMode,
    session::{
        history::SessionEntryKind,
        message::MessageRole,
        projection::ConversationState,
        subagents::{
            SubagentActivity, SubagentHostStep, SubagentInspection, SubagentNode, SubagentNodeKind,
            SubagentSnapshot, SubagentState,
            observation::{
                InspectProducer, ObservationFreshness, ObservationIdentity, ObservationInspection,
                ObservationNode, ObservationNodeKind, ObservationSnapshot, ObservationTarget,
            },
        },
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
    pub context: Option<String>,
    pub role: Option<String>,
    pub node_kind: Option<ObservationNodeKind>,
    pub steer_supported: bool,
    pub updated_at: Option<f64>,
    pub depth: usize,
    pub branch: bool,
    pub observation: Option<ObservationTarget>,
    pub freshness: Option<ObservationFreshness>,
    pub elapsed: Option<Duration>,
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
            context: None,
            role: node.host_step.as_ref().and_then(|step| step.role.clone()),
            node_kind: None,
            steer_supported: false,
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
    let advertised: HashMap<_, _> = observed
        .into_iter()
        .flat_map(|s| observed_rows(s, &HashSet::new()))
        .filter_map(|row| {
            Some((
                row.observation?.identity,
                (row.freshness, row.node_kind, row.steer_supported),
            ))
        })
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
            Some((freshness, node_kind, steer_supported)) => {
                row.freshness = *freshness;
                row.node_kind = *node_kind;
                row.steer_supported = *steer_supported;
            }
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
        use morino_domain::session::subagents::observation::ObservationExecution;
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
            context: node.context.clone(),
            role: node
                .mode
                .clone()
                .or_else(|| {
                    node.runner
                        .as_ref()
                        .and_then(|runner| runner.provider.clone())
                })
                .or_else(|| node.host_step.as_ref().and_then(|step| step.role.clone())),
            node_kind: Some(node.kind),
            steer_supported: node.kind == ObservationNodeKind::Agent
                && node
                    .controls
                    .as_ref()
                    .is_some_and(|controls| controls.steer),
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

/// Finds an observed node by exact capture identity first, then by `same_child`.
pub fn find_observation_node<'a>(
    snapshot: &'a ObservationSnapshot,
    target: &ObservationTarget,
) -> Option<&'a ObservationNode> {
    fn find_exact<'a>(
        nodes: &'a [ObservationNode],
        target: &ObservationTarget,
    ) -> Option<&'a ObservationNode> {
        nodes.iter().find_map(|node| {
            if node.identity == target.identity {
                Some(node)
            } else {
                find_exact(&node.children, target)
            }
        })
    }
    fn find_child<'a>(
        nodes: &'a [ObservationNode],
        target: &ObservationTarget,
    ) -> Option<&'a ObservationNode> {
        nodes.iter().find_map(|node| {
            if node.identity.same_child(&target.identity) {
                Some(node)
            } else {
                find_child(&node.children, target)
            }
        })
    }
    find_exact(&snapshot.roots, target).or_else(|| find_child(&snapshot.roots, target))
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
    use morino_domain::session::subagents::{InspectionTruncated, SubagentInspectReply};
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

fn is_uuid(text: &str) -> bool {
    if text.len() != 36 {
        return false;
    }
    text.bytes().enumerate().all(|(idx, byte)| match idx {
        8 | 13 | 18 | 23 => byte == b'-',
        _ => byte.is_ascii_hexdigit(),
    })
}

fn is_hex_suffix(text: &str, min_hex: usize) -> bool {
    !text.is_empty()
        && text
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() || byte == b'-')
        && text.bytes().filter(|byte| byte.is_ascii_hexdigit()).count() >= min_hex
}

fn parse_machine_label(raw: &str) -> Option<Option<String>> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Some(None);
    }
    if let Some(rest) = trimmed.strip_prefix("subagent-") {
        let parts: Vec<&str> = rest.split('-').collect();
        if parts.len() >= 6 {
            for split in 1..=(parts.len() - 5) {
                let candidate_uuid = parts[split..split + 5].join("-");
                if is_uuid(&candidate_uuid) {
                    let role = parts[..split].join("-");
                    if !role.is_empty() {
                        return Some(Some(role));
                    }
                    return Some(None);
                }
            }
        }
        if parts.len() >= 2 {
            for split in 1..parts.len() {
                if is_hex_suffix(parts[split], 8) {
                    let role = parts[..split].join("-");
                    if !role.is_empty() {
                        return Some(Some(role));
                    }
                    return Some(None);
                }
            }
        }
    }
    if is_uuid(trimmed) {
        return Some(None);
    }
    for prefix in [
        "thread_", "thread-", "sess_", "sess-", "session_", "session-", "call_", "call-", "run_",
        "run-", "agent_", "agent-", "child_", "child-", "task_", "task-",
    ] {
        if let Some(rest) = trimmed.strip_prefix(prefix)
            && is_hex_suffix(rest, 6)
        {
            return Some(None);
        }
    }
    let lower = trimmed.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "subagent" | "single" | "observed pi session"
    ) {
        return Some(None);
    }
    if let Some(rest) = lower.strip_prefix("pi · ")
        && is_hex_suffix(rest.trim(), 6)
    {
        return Some(None);
    }
    None
}

fn humanize_role(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "native-session"
            | "subagent"
            | "single"
            | "foreground"
            | "async"
            | "agent"
            | "pi-subagents"
            | "pi-session-observer"
            | "claude"
            | "codex"
            | "agy"
            | "codex-app-server"
            | "acp-v2"
    ) {
        return None;
    }
    let words: Vec<String> = trimmed
        .split(['-', '_', '.', ' '])
        .filter(|part| !part.is_empty())
        .map(|part| {
            let mut chars = part.chars();
            match chars.next() {
                Some(first) if first.is_ascii_alphabetic() => {
                    format!("{}{}", first.to_ascii_uppercase(), chars.as_str())
                }
                _ => part.to_owned(),
            }
        })
        .collect();
    (!words.is_empty()).then(|| words.join(" "))
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= max_chars {
        return text.to_owned();
    }
    let keep: String = chars[..max_chars.saturating_sub(1)].iter().collect();
    format!("{}…", keep.trim_end())
}

fn clean_single_line(text: &str, max_chars: usize) -> Option<String> {
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    (!collapsed.is_empty()).then(|| truncate_chars(&collapsed, max_chars))
}

fn extract_excerpt(text: &str, max_chars: usize) -> Option<String> {
    for raw in text.lines() {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.starts_with('<')
            && trimmed.ends_with('>')
            && !trimmed.contains(' ')
            && trimmed.len() > 2
        {
            continue;
        }
        let stripped = trimmed
            .trim_start_matches('#')
            .trim_start_matches('>')
            .trim_start();
        let stripped = stripped
            .strip_prefix("- ")
            .or_else(|| stripped.strip_prefix("* "))
            .or_else(|| stripped.strip_prefix("+ "))
            .unwrap_or(stripped);
        if let Some(clean) = clean_single_line(stripped, max_chars) {
            return Some(clean);
        }
    }
    None
}

/// Formats a concise, human-readable single-line title for a subagent row,
/// replacing opaque machine identifiers (`subagent-scout-<uuid>`, raw UUIDs,
/// generic placeholders) with role and task excerpts when available.
pub fn display_label(row: &Row, saved_task: Option<&str>, kind_label: &str) -> String {
    let Some(machine_role) = parse_machine_label(&row.label) else {
        return clean_single_line(&row.label, 96).unwrap_or_else(|| kind_label.to_owned());
    };
    let role = machine_role
        .as_deref()
        .and_then(humanize_role)
        .or_else(|| row.role.as_deref().and_then(humanize_role));
    let excerpt = row
        .context
        .as_deref()
        .and_then(|text| extract_excerpt(text, 72))
        .or_else(|| saved_task.and_then(|text| extract_excerpt(text, 72)));
    match (role, excerpt) {
        (Some(role), Some(excerpt)) => {
            if excerpt
                .to_ascii_lowercase()
                .starts_with(&role.to_ascii_lowercase())
            {
                excerpt
            } else {
                truncate_chars(&format!("{role}: {excerpt}"), 88)
            }
        }
        (None, Some(excerpt)) => excerpt,
        (Some(role), None) => role,
        (None, None) => {
            let source_id = if !row.run.is_empty() {
                row.run.as_str()
            } else {
                row.child.as_deref().unwrap_or("")
            };
            let short_id: String = source_id.chars().take(8).collect();
            if !short_id.is_empty() {
                format!("{kind_label} · {short_id}")
            } else {
                kind_label.to_owned()
            }
        }
    }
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
) -> Option<Duration> {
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
    Duration::try_from_secs_f64((end - start) / 1000.).ok()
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
mod tests {
    //! Row/folding/detail projection tests for the neutral subagent model.
    use serde_json::json;
    mod task_view {
        //! Task-card projection tests; they decode real history batches via `morino-pi`.
        use morino_pi::history::entry::decode_history_batch;
        use serde_json::json;

        use super::super::*;

        fn observations() -> ObservationSnapshot {
            let identity = |run: &str, node: &str| {
                json!({
                    "ownerSessionUuid":"owner", "providerId":"pi-subagents", "runId":run, "nodeId":node
                })
            };
            serde_json::from_value(json!({
        "kind":"morino.subagents.snapshot","version":1,"ownerSessionUuid":"owner","epoch":"epoch","revision":1,
        "coverage":{"complete":true,"modes":["single"],"limitations":[]},
        "activeExecutions":2,"omitted":{"roots":0,"nodes":0,"history":0},
        "roots":[
            {"identity":identity("first","root"),"kind":"run","mode":"single","label":"single","state":"running","children":[
                {"identity":identity("first","child"),"parent":identity("first","root"),"kind":"agent","label":"same","state":"running"}
            ]},
            {"identity":identity("second","root"),"kind":"run","mode":"single","label":"single","state":"running","children":[
                {"identity":identity("second","child"),"parent":identity("second","root"),"kind":"agent","label":"same","state":"running"}
            ]}
        ]
    })).unwrap()
        }

        #[test]
        fn single_execution_wrappers_do_not_double_count_or_merge_same_name_tasks() {
            let snapshot = observations();
            let tasks = inventory_rows_with_tree(None, Some(&snapshot), &HashSet::new(), false);
            let full = inventory_rows_with_tree(None, Some(&snapshot), &HashSet::new(), true);
            assert_eq!(tasks.len(), 2);
            assert_eq!(full.len(), 4);
            assert_ne!(tasks[0].key, tasks[1].key);
            assert_eq!(tasks[0].label, tasks[1].label);
            assert_eq!(
                tasks[0].observation.as_ref().unwrap().identity.node_id,
                "child"
            );
            assert_eq!(task_count(&tasks), 2);
            assert_eq!(task_count(&full), 2);
            let collapsed = HashSet::from([full[0].key.clone()]);
            assert_eq!(
                inventory_rows_with_tree(None, Some(&snapshot), &collapsed, true).len(),
                3
            );
            // Counts always read the complete task inventory, never the collapsed viewport.
            assert_eq!(
                task_count(&inventory_rows(None, Some(&snapshot), &HashSet::new())),
                2
            );
        }

        #[test]
        fn independent_host_evidence_or_different_execution_state_keeps_wrapper_reachable() {
            let mut snapshot = observations();
            snapshot.roots[0].host_step = Some(
                serde_json::from_value(json!({
                    "kind":"gate","state":"pending","report":"independent evidence"
                }))
                .unwrap(),
            );
            snapshot.roots[1].state = SubagentState::Failed;
            let rows = inventory_rows(None, Some(&snapshot), &HashSet::new());
            assert_eq!(rows.len(), 4);
            assert!(rows[0].host.is_some());
            assert_eq!(rows[2].state, SubagentState::Failed);
            assert_eq!(rows[3].state, SubagentState::Running);
            assert_ne!(rows[0].key, rows[1].key);
        }

        #[test]
        fn flat_task_cards_preserve_targets_while_full_tree_keeps_containers() {
            let snapshot = observations();
            let full = inventory_rows_with_tree(None, Some(&snapshot), &HashSet::new(), true);
            let expected = full
                .iter()
                .filter(|row| !row.branch)
                .map(|row| (row.key.clone(), row.observation.clone()))
                .collect::<Vec<_>>();
            let cards = task_rows(full);
            assert_eq!(cards.len(), 2);
            assert!(cards.iter().all(|row| row.depth == 0 && !row.branch));
            assert_eq!(
                cards
                    .iter()
                    .map(|row| (row.key.clone(), row.observation.clone()))
                    .collect::<Vec<_>>(),
                expected
            );
        }

        #[test]
        fn attached_host_evidence_does_not_hide_the_real_agent_card() {
            let mut snapshot = observations();
            let agent = &mut snapshot.roots[0].children[0];
            let identity = agent.identity.clone();
            agent.children.push(serde_json::from_value(json!({
        "identity":{"ownerSessionUuid":"owner","providerId":"pi-subagents","runId":"first","nodeId":"gate"},
        "parent":identity,"kind":"host-step","label":"Actual gate evidence","state":"running",
        "hostStep":{"kind":"gate","state":"pending","report":"real report"}
    })).unwrap());
            let inventory = inventory_rows(None, Some(&snapshot), &HashSet::new());
            assert_eq!(task_count(&inventory), 2);
            assert!(inventory.iter().any(|row| row.host.is_some()));
            let cards = task_rows(inventory);
            assert_eq!(cards.len(), 2);
            assert!(cards.iter().all(|row| !row.branch && row.depth == 0));
            assert_eq!(cards[0].observation.as_ref().unwrap().identity, identity);
        }

        #[test]
        fn task_elapsed_requires_terminal_state_and_valid_start_end_pair() {
            use std::time::Duration;
            assert_eq!(
                finished_elapsed(SubagentState::Complete, Some(1000.), Some(168000.)),
                Some(Duration::from_secs(167))
            );
            assert_eq!(
                finished_elapsed(SubagentState::Failed, Some(1000.), Some(2000.)),
                Some(Duration::from_secs(1))
            );
            assert_eq!(
                finished_elapsed(SubagentState::Running, Some(1000.), Some(168000.)),
                None
            );
            assert_eq!(
                finished_elapsed(SubagentState::Complete, None, Some(168000.)),
                None
            );
            assert_eq!(
                finished_elapsed(SubagentState::Complete, Some(2000.), Some(1000.)),
                None
            );
            assert_eq!(
                finished_elapsed(SubagentState::Complete, Some(f64::NAN), Some(168000.)),
                None
            );
        }

        #[test]
        fn child_observables_follow_active_history_and_do_not_invent_runtime_defaults() {
            let mut inspection = SubagentInspection {
        history: Some(decode_history_batch(json!({"leafId":"latest-model","entries":[
            {"type":"model_change","id":"model","parentId":null,"provider":"child-provider","modelId":"child-model"},
            {"type":"thinking_level_change","id":"thinking","parentId":"model","thinkingLevel":"high"},
            {"type":"message","id":"answer","parentId":"thinking","message":{"role":"assistant","provider":"child-provider","model":"child-model","content":"answer","usage":{"input":1200,"cacheRead":300,"cacheWrite":100,"output":50,"totalTokens":1650}}},
            {"type":"thinking_level_change","id":"foreign","parentId":"answer","thinkingLevel":"low"},
            {"type":"model_change","id":"latest-model","parentId":"answer","provider":"other-provider","modelId":"next-child-model"}
        ]}))),
        source: String::new(),
        reply: serde_json::from_value(json!({"kind":"pi-subagents.inspect-reply","version":1,"requestId":"metrics","messages":[]})).unwrap(),
    };
            assert_eq!(
                child_observables(&inspection),
                ChildObservables {
                    model: Some("next-child-model".into()),
                    provider: Some("other-provider".into()),
                    thinking: Some("high".into()),
                    context_tokens: Some(1600),
                }
            );
            inspection.history = Some(decode_history_batch(json!({"leafId":"virtual","entries":[
                {"type":"message","id":"real","parentId":null,"message":{"role":"assistant","provider":"real-provider","model":"real-model","content":"answer","usage":{"totalTokens":42}}},
                {"type":"message","id":"virtual","parentId":"real","message":{"role":"assistant","api":"pi-virtual","model":"synthetic-model","content":"receipt"}}
            ]})));
            let facts = child_observables(&inspection);
            assert_eq!(facts.model.as_deref(), Some("real-model"));
            assert_eq!(facts.provider.as_deref(), Some("real-provider"));
            assert_eq!(facts.context_tokens, Some(42));
            assert!(
                facts.thinking.is_none(),
                "missing thinking evidence is not Off or a parent's default"
            );
            inspection.history.as_mut().unwrap().entries[1]
                .meta
                .raw
                .value_mut()["parentId"] = json!("virtual");
            assert_eq!(
                child_observables(&inspection),
                facts,
                "raw source changes do not override typed ancestry"
            );
            inspection.history.as_mut().unwrap().entries[1]
                .meta
                .parent_id = Some("virtual".into());
            assert_eq!(
                child_observables(&inspection),
                ChildObservables::default(),
                "invalid ancestry cannot supply metrics"
            );
        }

        #[test]
        fn description_and_model_come_from_the_exact_validated_child_branch() {
            let mut inspection = SubagentInspection {
        history: Some(decode_history_batch(json!({"leafId":"answer","entries":[
            {"type":"message","id":"task","parentId":null,"message":{"role":"user","content":"  exact child task\n"}},
            {"type":"message","id":"foreign","parentId":"task","message":{"role":"assistant","model":"other-model","content":"unselected branch"}},
            {"type":"message","id":"answer","parentId":"task","message":{"role":"assistant","provider":"child-provider","model":"actual-child","content":"answer"}}
        ]}))),
        source: "producer reply".into(),
        reply: serde_json::from_value(json!({"kind":"pi-subagents.inspect-reply","version":1,"requestId":"exact","messages":[]})).unwrap(),
    };
            assert_eq!(
                source(&inspection, DetailTab::Task).as_deref(),
                Some("  exact child task\n")
            );
            assert_eq!(
                child_observables(&inspection).model.as_deref(),
                Some("actual-child")
            );
            inspection.history = None;
            assert_eq!(child_observables(&inspection), ChildObservables::default());
            assert!(source(&inspection, DetailTab::Task).is_none());
        }
    }
    use super::*;

    #[test]
    fn independent_observer_lists_only_captured_conversations_without_guessing_task_links() {
        let inventory: SubagentSnapshot = serde_json::from_value(serde_json::json!({
        "kind":"pi-subagents.async-status-snapshot","version":1,"generatedAt":1,
        "caps":{"maxRuns":20,"maxChildrenPerNode":8,"maxDepth":3,"maxStringLength":160,"maxSerializedBytes":32768},
        "omitted":{"runs":0,"children":0,"byteLimitExceeded":false},
        "runs":[{"id":"native-run","kind":"subagent","label":"same","state":"running","children":[]}]
    })).unwrap();
        let mut observed: ObservationSnapshot = serde_json::from_value(serde_json::json!({
        "kind":"morino.subagents.snapshot","version":1,"ownerSessionUuid":"owner","epoch":"epoch","revision":1,
        "inventoryMode":"independent-companion", "coverage":{"complete":false,"modes":[],"limitations":[]},
        "activeExecutions":0,"omitted":{"roots":0,"nodes":0,"history":0},
        "roots":[{"identity":{"ownerSessionUuid":"owner","providerId":"pi-session-observer","runId":"session","nodeId":"capture"},
            "kind":"agent","label":"same","state":"paused","freshness":"disconnected","children":[]}]
    })).unwrap();
        assert!(inventory_rows(Some(&inventory), None, &HashSet::new()).is_empty());
        assert!(inventory_rows_with_tree(Some(&inventory), None, &HashSet::new(), true).is_empty());
        let rows = inventory_rows(Some(&inventory), Some(&observed), &HashSet::new());
        assert_eq!(
            rows.len(),
            1,
            "native jobs are internal inventory, not extra conversations"
        );
        assert!(rows[0].observation.is_some());
        assert_eq!(
            inventory_rows_with_tree(Some(&inventory), Some(&observed), &HashSet::new(), true)
                .len(),
            1,
            "full tree must not reintroduce internal jobs"
        );
        observed.roots.clear();
        assert_eq!(
            inventory_rows(Some(&inventory), Some(&observed), &HashSet::new()).len(),
            0,
            "an empty capture set must not expose internal jobs as conversations"
        );
    }

    #[test]
    fn full_inventory_keeps_uncaptured_workflow_host_nested_and_only_unions_unique_foreground() {
        let identity = |run: &str| json!({"ownerSessionUuid":"owner","providerId":"pi-subagents","runId":run,"nodeId":"child"});
        let target = |run: &str| {
            let mut value = identity(run);
            value["epoch"] = json!("epoch");
            value
        };
        let inventory: SubagentSnapshot = serde_json::from_value(json!({"kind":"pi-subagents.async-status-snapshot","version":1,"generatedAt":1,
        "caps":{"maxRuns":20,"maxChildrenPerNode":8,"maxDepth":3,"maxStringLength":160,"maxSerializedBytes":32768},
        "observationCompanion":{"version":1,"ownerSessionUuid":"owner","epoch":"epoch"},
        "omitted":{"runs":0,"children":0,"byteLimitExceeded":false},"runs":[
            {"id":"workflow","kind":"workflow","label":"worker","state":"running","children":[
                {"id":"captured","kind":"step","label":"worker","state":"running","observationTarget":target("linked")},
                {"id":"nested","kind":"workflow","label":"nested","state":"complete","children":[{"id":"uncaptured","kind":"step","label":"worker","state":"complete"}]},
                {"id":"host","kind":"host-step","label":"CI","state":"complete","hostStep":{"kind":"ci","state":"done"}}]},
            {"id":"historical","kind":"subagent","label":"worker","state":"complete"}]})).unwrap();
        let mut observed: ObservationSnapshot = serde_json::from_value(json!({"kind":"morino.subagents.snapshot","version":1,"ownerSessionUuid":"owner","epoch":"epoch","revision":1,"inventoryMode":"full-tree-companion",
        "coverage":{"complete":false,"modes":[],"limitations":[]},"activeExecutions":2,"omitted":{"roots":0,"nodes":0,"history":0},
        "roots":[
            {"identity":identity("linked"),"kind":"agent","execution":"foreground","label":"worker","state":"running"},
            {"identity":identity("true-foreground"),"kind":"agent","execution":"foreground","label":"worker","state":"running"},
            {"identity":identity("async-companion"),"kind":"agent","execution":"async","label":"worker","state":"running"}]})).unwrap();
        let projected = inventory_rows(Some(&inventory), Some(&observed), &HashSet::new());
        assert_eq!(projected.len(), 7);
        assert_eq!(projected.iter().filter(|r| r.depth == 0).count(), 3);
        assert_eq!(
            projected
                .iter()
                .filter(|r| r.observation.as_ref()
                    == Some(&serde_json::from_value(target("linked")).unwrap()))
                .count(),
            1
        );
        assert!(projected.iter().any(|r| r.host.is_some()));
        assert!(
            projected
                .iter()
                .any(|r| r.child.as_deref() == Some("uncaptured"))
        );
        observed.roots.clear();
        assert_eq!(
            inventory_rows(Some(&inventory), Some(&observed), &HashSet::new()).len(),
            6,
            "empty bounded companion never hides full inventory"
        );
    }
    fn node(
        id: &str,
        label: &str,
        kind: SubagentNodeKind,
        nested: Vec<SubagentNode>,
    ) -> SubagentNode {
        SubagentNode {
            observation_target: None,
            id: id.into(),
            label: label.into(),
            kind,
            state: SubagentState::Running,
            started_at: None,
            updated_at: None,
            ended_at: None,
            activity: None,
            host_step: None,
            children: nested,
        }
    }
    #[test]
    fn redundant_step_folds_only_when_exact_observation_targets_match() {
        let target: ObservationTarget = serde_json::from_value(serde_json::json!({
        "ownerSessionUuid":"owner","providerId":"pi-subagents","runId":"run","nodeId":"step:0","epoch":"epoch"
    })).unwrap();
        let mut child = node("step:0", "Build", SubagentNodeKind::Step, vec![]);
        child.observation_target = Some(target.clone());
        let mut root = node("run", "Build", SubagentNodeKind::Subagent, vec![child]);
        root.observation_target = Some(target.clone());
        assert!(folded_step(&root).is_some());
        let mut distinct = target;
        distinct.identity.node_id = "different".into();
        root.children[0].observation_target = Some(distinct);
        assert!(
            folded_step(&root).is_none(),
            "different inspection targets must stay separate"
        );
        root.children[0].observation_target = None;
        assert!(
            folded_step(&root).is_none(),
            "a missing link does not prove shared identity"
        );
    }

    #[test]
    fn observation_copy_prefers_messages_and_preserves_literal_fallback() {
        let mut inspection: ObservationInspection = ObservationInspection {
            history: None,
            source: "exact widget source".into(),
            reply: serde_json::from_value(serde_json::json!({
                "kind":"morino.subagents.inspect-reply", "version":1, "requestId":"copy",
                "target":{"ownerSessionUuid":"owner", "providerId":"provider",
                    "runId":"run", "nodeId":"child", "epoch":"epoch"}, "revision":1,
                "messages":[{"role":"assistant", "kind":"text", "text":"structured 😀"},
                    {"role":"tool", "kind":"toolResult", "text":"tool evidence"}],
                "transcript":"  conflicting literal 😀 \n",
                "fields":{"task":"absent", "transcript":"available", "output":"absent"},
                "truncated":{"task":false,"messages":0,"transcript":false,"finalOutput":false}
            }))
            .unwrap(),
        };
        assert_eq!(
            observation_source(&inspection, DetailTab::Transcript).as_deref(),
            Some("structured 😀\n\ntool evidence")
        );
        inspection.reply.messages.clear();
        assert_eq!(
            observation_source(&inspection, DetailTab::Transcript).as_deref(),
            Some("  conflicting literal 😀 \n")
        );
        inspection.reply.transcript = None;
        assert_eq!(observation_source(&inspection, DetailTab::Transcript), None);
    }

    #[test]
    fn explicit_plugin_reply_withholds_its_transcript_and_keeps_status() {
        let inspection: ObservationInspection = ObservationInspection {
            history: None,
            source: "exact widget source".into(),
            reply: serde_json::from_value(serde_json::json!({
                "kind":"morino.subagents.inspect-reply", "version":1, "requestId":"plugin",
                "producer":"plugin",
                "target":{"ownerSessionUuid":"owner", "providerId":"provider",
                    "runId":"run", "nodeId":"child", "epoch":"epoch"}, "revision":1,
                "messages":[{"role":"tool", "kind":"toolCall",
                    "text":"[tool: read {\"path\":\"crates/app.rs\"}]"}],
                "task":"report the surface",
                "finalOutput":"done",
                "fields":{"task":"available", "transcript":"available", "output":"available"},
                "truncated":{"task":false,"messages":0,"transcript":false,"finalOutput":false}
            }))
            .unwrap(),
        };
        assert_eq!(
            inspection.reply.evidence_producer(),
            InspectProducer::Plugin
        );
        assert_eq!(observation_source(&inspection, DetailTab::Transcript), None);
        assert_eq!(
            observation_source(&inspection, DetailTab::Task).as_deref(),
            Some("report the surface")
        );
        assert_eq!(
            observation_source(&inspection, DetailTab::Output).as_deref(),
            Some("done")
        );
    }

    #[test]
    fn bounded_copy_without_typed_evidence_preserves_legacy_text_and_literal_fallback() {
        let raw = serde_json::json!({
            "kind":"morino.subagents.inspect-reply", "version":1, "requestId":"legacy-copy",
            "target":{"ownerSessionUuid":"owner", "providerId":"provider", "runId":"run", "nodeId":"child", "epoch":"epoch"},
            "revision":1, "messages":[], "transcript":"  literal fallback 😀\n",
            "fields":{"task":"absent", "transcript":"available", "output":"absent"},
            "truncated":{"task":false,"messages":0,"transcript":false,"finalOutput":false},
            "stream":{"attempt":"legacy", "sequence":1, "sessionId":"child", "messages":[
                {"key":"one", "role":"assistant", "kind":"text", "phase":"complete", "text":"  legacy preview 😀\n",
                 "rawMessage":{"content":"unadapted wire must not become UI evidence"}}
            ]}
        });
        let mut inspection = ObservationInspection {
            history: None,
            source: raw.to_string(),
            reply: serde_json::from_value(raw).unwrap(),
        };
        assert!(
            inspection.reply.stream.as_ref().unwrap().messages[0]
                .normalized
                .is_none()
        );
        assert_eq!(
            observation_source(&inspection, DetailTab::Transcript).as_deref(),
            Some("  legacy preview 😀\n")
        );
        inspection.reply.stream.as_mut().unwrap().messages.clear();
        assert_eq!(
            observation_source(&inspection, DetailTab::Transcript).as_deref(),
            Some("  literal fallback 😀\n")
        );
        inspection.reply.transcript = None;
        assert_eq!(observation_source(&inspection, DetailTab::Transcript), None);
    }

    #[test]
    fn child_identity_is_scoped_and_single_step_fold_does_not_duplicate_nodes() {
        let fixture: SubagentSnapshot = serde_json::from_value(serde_json::json!({
        "kind":"pi-subagents.async-status-snapshot", "version":1, "generatedAt":1,
        "caps":{"maxRuns":20,"maxChildrenPerNode":8,"maxDepth":3,"maxStringLength":160,"maxSerializedBytes":32768},
        "omitted":{"runs":0,"children":0,"byteLimitExceeded":false},"runs":[]
    })).unwrap();
        let mut snapshot = fixture;
        snapshot.runs = vec![
            node(
                "one",
                "one",
                SubagentNodeKind::Subagent,
                vec![node("step:0", "one", SubagentNodeKind::Step, vec![])],
            ),
            node(
                "two",
                "two",
                SubagentNodeKind::Workflow,
                vec![node("step:0", "different", SubagentNodeKind::Step, vec![])],
            ),
            node(
                "three",
                "three",
                SubagentNodeKind::Workflow,
                vec![node("step:0", "different", SubagentNodeKind::Step, vec![])],
            ),
        ];
        let result = rows(&snapshot, &HashSet::new());
        assert_eq!(result.len(), 5);
        assert_ne!(result[2].key, result[4].key);
        assert_eq!(result[2].run, "two");
        assert_eq!(result[4].run, "three");
        let collapsed = HashSet::from([result[1].key.clone()]);
        assert_eq!(rows(&snapshot, &collapsed).len(), 4);
        snapshot.runs[0].children[0].state = SubagentState::Failed;
        assert_eq!(rows(&snapshot, &HashSet::new()).len(), 6);
    }

    #[test]
    fn folded_step_preserves_supplied_activity_without_adding_parent_counts() {
        let mut child = node(
            "step:0",
            "Build",
            SubagentNodeKind::Step,
            vec![node("next", "Check", SubagentNodeKind::Step, vec![])],
        );
        child.activity = Some(
            serde_json::from_value(
                serde_json::json!({"turnCount":5,"toolCount":2,"currentTool":"cargo"}),
            )
            .unwrap(),
        );
        let mut parent = node("run", "Build", SubagentNodeKind::Subagent, vec![child]);
        parent.activity = Some(
            serde_json::from_value(serde_json::json!({"turnCount":7,"state":"working"})).unwrap(),
        );
        let folded = activity(&parent).unwrap();
        assert_eq!(folded.turn_count, Some(7));
        assert_eq!(folded.tool_count, Some(2));
        assert_eq!(folded.current_tool.as_deref(), Some("cargo"));
        assert_eq!(folded.state.as_deref(), Some("working"));
        assert_eq!(children(&parent).len(), 1);
    }

    #[test]
    fn copy_uses_validated_batch_active_branch_and_original_unknown_records() {
        let records = json!([
            {"type":"message","id":"root","parentId":null,"message":{"role":"user","content":"original"}},
            {"type":"message","id":"abandoned","parentId":"root","message":{"role":"user","content":"excluded"}},
            {"type":"future","id":"selected","parentId":"root","opaque":{"preserve":[1,true,"literal"]}}
        ]);
        let mut inspection = SubagentInspection {
            source: "wire tail".into(),
            reply: serde_json::from_value(json!({"kind":"pi-subagents.inspect-reply","version":1,
            "requestId":"copy","asyncId":"run","messages":[]}))
            .unwrap(),
            history: Some(morino_pi::history::entry::decode_history_batch(
                json!({"entries":records,"leafId":"selected"}),
            )),
        };
        assert_eq!(
            source(&inspection, DetailTab::Transcript),
            Some(format!("{}\n{}", records[0], records[2]))
        );
        let duplicate = inspection.history.as_ref().unwrap().entries[0].clone();
        inspection.history.as_mut().unwrap().entries.push(duplicate);
        assert_eq!(source(&inspection, DetailTab::Transcript), None);
    }

    #[test]
    fn native_companion_preserves_stock_inventory_even_without_optional_marker() {
        let inventory: SubagentSnapshot = serde_json::from_value(serde_json::json!({
        "kind":"pi-subagents.async-status-snapshot","version":1,"generatedAt":1,
        "caps":{"maxRuns":20,"maxChildrenPerNode":8,"maxDepth":3,"maxStringLength":160,"maxSerializedBytes":32768},
        "omitted":{"runs":5,"children":3,"byteLimitExceeded":false},
        "runs":[{"id":"stock-workflow","kind":"workflow","label":"native","state":"running","children":[{"id":"uncaptured","kind":"step","label":"same","state":"complete"}]}]
    })).unwrap();
        let observed: ObservationSnapshot = serde_json::from_value(serde_json::json!({
        "kind":"morino.subagents.snapshot","version":1,"ownerSessionUuid":"owner","epoch":"epoch","revision":1,
        "inventoryMode":"native-tree-companion","coverage":{"complete":false,"modes":[],"limitations":[]},"activeExecutions":0,
        "omitted":{"roots":0,"nodes":0,"history":0},"roots":[]
    })).unwrap();
        let rows = inventory_rows(Some(&inventory), Some(&observed), &HashSet::new());
        assert_eq!(
            rows.len(),
            2,
            "native rows must not disappear behind an empty observation companion"
        );
        assert!(
            rows.iter()
                .any(|row| row.child.as_deref() == Some("uncaptured"))
        );
    }

    #[test]
    fn reconnect_of_one_capture_keeps_a_single_card() {
        let capture = |node: &str, freshness: &str, state: &str| {
            json!({
                "identity":{"ownerSessionUuid":"owner","providerId":"pi","runId":"session","nodeId":node},
                "kind":"agent","label":"developer","state":state,"freshness":freshness
            })
        };
        let snapshot: ObservationSnapshot = serde_json::from_value(json!({
        "kind":"morino.subagents.snapshot","version":1,"ownerSessionUuid":"owner","epoch":"epoch","revision":2,
        "inventoryMode":"independent-companion","coverage":{"complete":false,"modes":[],"limitations":[]},
        "activeExecutions":1,"omitted":{"roots":0,"nodes":0,"history":0},
        "roots":[capture("stale","disconnected","paused"), capture("live","live","running")]
    }))
    .unwrap();
        let rows = inventory_rows(None, Some(&snapshot), &HashSet::new());
        assert_eq!(rows.len(), 1, "one child conversation is one card");
        assert_eq!(
            rows[0].observation.as_ref().unwrap().identity.node_id,
            "live",
            "the current connection replaces the stale capture"
        );
        assert_eq!(rows[0].freshness, Some(ObservationFreshness::Live));
    }

    #[test]
    fn restored_epoch_still_links_the_same_capture_once() {
        let identity = json!({"ownerSessionUuid":"owner","providerId":"pi","runId":"session","nodeId":"capture"});
        let mut target = identity.clone();
        target["epoch"] = json!("history:origin");
        let inventory: SubagentSnapshot = serde_json::from_value(json!({
        "kind":"pi-subagents.async-status-snapshot","version":1,"generatedAt":1,
        "caps":{"maxRuns":20,"maxChildrenPerNode":8,"maxDepth":3,"maxStringLength":160,"maxSerializedBytes":32768},
        "observationCompanion":{"version":1,"ownerSessionUuid":"owner","epoch":"origin"},
        "omitted":{"runs":0,"children":0,"byteLimitExceeded":false},
        "runs":[{"id":"run","kind":"subagent","label":"worker","state":"running","children":[
            {"id":"capture","kind":"step","label":"worker","state":"running","observationTarget":target}]}]
    }))
    .unwrap();
        let observed: ObservationSnapshot = serde_json::from_value(json!({
        "kind":"morino.subagents.snapshot","version":1,"ownerSessionUuid":"owner","epoch":"history:origin","revision":1,
        "inventoryMode":"full-tree-companion","coverage":{"complete":false,"modes":[],"limitations":[]},
        "activeExecutions":1,"omitted":{"roots":0,"nodes":0,"history":0},
        "roots":[{"identity":identity,"kind":"agent","execution":"foreground","label":"worker","state":"running","freshness":"live"}]
    }))
    .unwrap();
        let rows = inventory_rows(Some(&inventory), Some(&observed), &HashSet::new());
        assert_eq!(
            rows.len(),
            2,
            "a restored epoch must not append a second card for a linked capture"
        );
        let linked = rows
            .iter()
            .filter_map(|row| row.observation.as_ref())
            .collect::<Vec<_>>();
        assert_eq!(linked.len(), 1);
        assert_eq!(linked[0].identity.node_id, "capture");
        assert_eq!(linked[0].epoch, "history:origin");
    }

    #[test]
    fn display_label_humanizes_machine_ids_and_preserves_human_titles() {
        let make_row = |label: &str, role: Option<&str>, context: Option<&str>, run: &str| Row {
            key: "k".into(),
            run: run.into(),
            child: None,
            label: label.into(),
            state: SubagentState::Complete,
            kind: SubagentNodeKind::Subagent,
            activity: None,
            host: None,
            context: context.map(str::to_owned),
            role: role.map(str::to_owned),
            node_kind: Some(ObservationNodeKind::Agent),
            steer_supported: false,
            updated_at: None,
            depth: 0,
            branch: false,
            observation: None,
            freshness: None,
            elapsed: None,
        };

        assert_eq!(
            display_label(
                &make_row(
                    "subagent-scout-20a0be80-0fdf-4a8b-9f12-34567890abcd",
                    Some("native-session"),
                    None,
                    "20a0be80-0fdf-4a8b-9f12-34567890abcd",
                ),
                None,
                "Agent",
            ),
            "Scout"
        );
        assert_eq!(
            display_label(
                &make_row(
                    "subagent-scout-20a0be80-0fdf-4a8b-9f12-34567890abcd",
                    Some("native-session"),
                    Some("<task>\n# Audit firmware map\nextra"),
                    "20a0be80-0fdf-4a8b-9f12-34567890abcd",
                ),
                None,
                "Agent",
            ),
            "Scout: Audit firmware map"
        );
        assert_eq!(
            display_label(
                &make_row(
                    "20a0be80-0fdf-4a8b-9f12-34567890abcd",
                    None,
                    None,
                    "20a0be80-0fdf-4a8b-9f12-34567890abcd",
                ),
                None,
                "Agent",
            ),
            "Agent · 20a0be80"
        );
        assert_eq!(
            display_label(
                &make_row("Subagent", Some("code_reviewer"), None, "run-12345678",),
                Some("Review authentication patch"),
                "Agent",
            ),
            "Code Reviewer: Review authentication patch"
        );
        assert_eq!(
            display_label(
                &make_row("Protocol\n  Researcher", None, None, "r1"),
                None,
                "Agent",
            ),
            "Protocol Researcher"
        );
    }
}
