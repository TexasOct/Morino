//! Task-card projection tests; they decode real history batches via `octarium-pi`.
use serde_json::json;

use super::super::*;

fn observations() -> ObservationSnapshot {
    let identity = |run: &str, node: &str| {
        json!({
            "ownerSessionUuid":"owner", "providerId":"pi-subagents", "runId":run, "nodeId":node
        })
    };
    serde_json::from_value(json!({
        "kind":"octarium.subagents.snapshot","version":1,"ownerSessionUuid":"owner","epoch":"epoch","revision":1,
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
        history: Some(octarium_pi::history::entry::decode_history_batch(json!({"leafId":"latest-model","entries":[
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
    inspection.history = Some(octarium_pi::history::entry::decode_history_batch(
        json!({"leafId":"virtual","entries":[
            {"type":"message","id":"real","parentId":null,"message":{"role":"assistant","provider":"real-provider","model":"real-model","content":"answer","usage":{"totalTokens":42}}},
            {"type":"message","id":"virtual","parentId":"real","message":{"role":"assistant","api":"pi-virtual","model":"synthetic-model","content":"receipt"}}
        ]}),
    ));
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
        history: Some(octarium_pi::history::entry::decode_history_batch(json!({"leafId":"answer","entries":[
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
