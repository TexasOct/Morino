use serde_json::json;

use super::*;

fn options(model: &str, reasoning: bool) -> Vec<acp::SessionConfigOption> {
    let mut options = vec![
        json!({"id":"opaque-model", "name":"Model", "category":"model", "type":"select",
        "currentValue":model, "options":[{"group":"group", "name":"Models", "options":[
            {"value":"a", "name":"Model A"}, {"value":"b", "name":"Model B"}]}]}),
    ];
    if reasoning {
        options.push(json!({"id":"opaque-effort", "name":"Effort", "category":"thought_level", "type":"select",
            "currentValue":"balanced", "options":[{"value":"balanced", "name":"Balanced"}, {"value":"deep", "name":"Deep"}]}));
    }
    serde_json::from_value(json!(options)).unwrap()
}

#[test]
fn baseline_replays_early_snapshot_then_later_snapshots_replace_every_option() {
    let mut controls = Controls::new(super::super::KEY);
    controls.replace(options("b", false));
    controls.started(acp::NewSessionResponse::new("session").config_options(options("a", true)));
    assert_eq!(controls.model().unwrap().id, "b");
    assert!(controls.levels().is_empty());
    assert!(!controls.facts().thinking_available);
    controls.replace(options("a", true));
    assert_eq!(controls.model().unwrap().id, "a");
    assert_eq!(controls.thinking().unwrap().as_str(), "balanced");
    assert_eq!(
        controls
            .levels()
            .iter()
            .map(ThinkingLevel::as_str)
            .collect::<Vec<_>>(),
        ["balanced", "deep"]
    );
    assert!(controls.models()[0].reasoning);
    assert!(!controls.models()[1].reasoning);
    assert!(!controls.facts().can_resolve_uncertainty);
    controls.replace(Vec::new());
    assert!(controls.model().is_none());
    assert!(!controls.facts().model_available);
}

#[test]
fn a_setter_echo_without_options_never_blanks_the_last_snapshot() {
    let mut controls = Controls::new(super::super::KEY);
    controls.started(acp::NewSessionResponse::new("session").config_options(options("a", true)));
    let revision = controls.facts().revision;
    // Some agents answer `session/set_config_option` without the option set. That
    // is not evidence the session lost its model or thinking lists.
    controls.settle(Vec::new());
    assert_eq!(
        controls.facts().revision,
        revision,
        "keeping the snapshot publishes no new facts"
    );
    assert_eq!(controls.model().unwrap().id, "a");
    assert_eq!(controls.levels().len(), 2);
    // The authoritative update the agent still owes arrives as an update.
    controls.replace(Vec::new());
    assert!(controls.model().is_none());
}

#[test]
fn setters_use_advertised_ids_not_categories_labels_or_builtin_thinking_names() {
    let mut controls = Controls::new(super::super::KEY);
    controls.started(acp::NewSessionResponse::new("session").config_options(options("a", true)));
    let (id, value) = controls
        .model_change(&ModelIdentity::new(super::super::KEY, "b"))
        .unwrap();
    assert_eq!(id.to_string(), "opaque-model");
    assert_eq!(serde_json::to_value(value).unwrap(), json!({"value": "b"}));
    assert!(
        controls
            .model_change(&ModelIdentity::new("other", "b"))
            .is_none()
    );
    assert!(
        controls
            .model_change(&ModelIdentity::new(super::super::KEY, "Model B"))
            .is_none()
    );
    let (id, value) = controls
        .thinking_change(&ThinkingLevel::from("balanced"))
        .unwrap();
    assert_eq!(id.to_string(), "opaque-effort");
    assert_eq!(
        serde_json::to_value(value).unwrap(),
        json!({"value": "balanced"})
    );
    assert!(
        controls
            .thinking_change(&ThinkingLevel::from("high"))
            .is_none()
    );
}

#[test]
fn command_notifications_do_not_invalidate_configuration_choices() {
    let mut controls = Controls::new(super::super::KEY);
    controls.started(acp::NewSessionResponse::new("session").config_options(options("a", true)));
    let revision = controls.facts().revision;
    let update = serde_json::from_value(json!({"sessionUpdate":"available_commands_update", "availableCommands":[{"name":"review","description":"Review"}]})).unwrap();
    controls.update(&update);
    assert_eq!(controls.facts().revision, revision);
    assert_eq!(controls.commands().commands[0].name, "review");
    assert_eq!(controls.commands().revision, Some(1));
}

#[test]
fn command_snapshots_preserve_unknown_empty_and_early_observations_without_settings_authority() {
    let mut controls = Controls::new(super::super::KEY);
    assert_eq!(controls.commands().revision, None);
    let update = |commands| {
        serde_json::from_value(json!({
            "sessionUpdate":"available_commands_update", "availableCommands":commands,
        }))
        .unwrap()
    };
    controls.update(&update(json!([{"name":"review", "description":"Review"}])));
    controls.started(acp::NewSessionResponse::new("session"));
    assert_eq!(
        controls.commands().commands[0].name,
        "review",
        "startup cannot discard an early inventory"
    );
    let settings = controls.facts().revision;
    controls.update(&update(json!([])));
    assert_eq!(controls.commands().revision, Some(2));
    assert!(controls.commands().commands.is_empty());
    controls.update(&update(json!([
        {"name":"review", "description":"Review"}, {"name":"review", "description":"Conflicting definition"},
        {"name":"compact", "description":"Compact"},
    ])));
    assert_eq!(controls.commands().revision, Some(3));
    assert_eq!(controls.commands().commands.len(), 1);
    assert_eq!(controls.commands().commands[0].name, "compact");
    assert!(controls.command_error().is_none());
    controls.update(&update(
        json!([{"name":"safe", "description":"Valid replacement"}]),
    ));
    assert!(controls.command_error().is_none());
    assert_eq!(controls.commands().commands[0].name, "safe");
    assert_eq!(
        controls.facts().revision,
        settings,
        "commands must not invalidate settings pickers"
    );
}

#[test]
fn command_hints_are_metadata_and_conflicting_hints_withdraw_authority() {
    let mut controls = Controls::new(super::super::KEY);
    let update = |commands| {
        serde_json::from_value(json!({
            "sessionUpdate":"available_commands_update", "availableCommands":commands
        }))
        .unwrap()
    };
    let command =
        |hint: &str| json!({"name":"review", "description":"Review", "input":{"hint":hint}});
    controls.update(&update(json!([command("[path] Review a path")])));
    assert_eq!(
        controls.commands().commands[0].input_hint.as_deref(),
        Some("[path] Review a path")
    );
    controls.update(&update(json!([command("first"), command("second")])));
    assert!(controls.commands().commands.is_empty());
    assert!(controls.command_error().is_none());
    controls.update(&update(json!([command("safe"), command("safe")])));
    assert_eq!(controls.commands().commands.len(), 1);
    assert_eq!(
        controls.commands().commands[0].input_hint.as_deref(),
        Some("safe")
    );
    assert!(controls.command_error().is_none());
}

#[test]
fn extra_options_preserve_groups_boolean_types_and_unlisted_current_values() {
    let mut controls = Controls::new(super::super::KEY);
    let options: Vec<acp::SessionConfigOption> = serde_json::from_value(json!([
        {"id":"opaque-policy", "name":"Policy", "type":"select", "category":"mode", "currentValue":"unlisted",
         "options":[{"group":"guard", "name":"Guard", "options":[{"value":"safe", "name":"Safe", "description":"Ask first"}]}]},
        {"id":"opaque-fast", "name":"Fast", "type":"boolean", "category":"model_config", "currentValue":false}
    ])).unwrap();
    controls.started(acp::NewSessionResponse::new("session").config_options(options));
    let facts = controls.facts();
    assert_eq!(facts.options.len(), 2);
    assert_eq!(facts.options[0].current, "unlisted");
    assert_eq!(facts.options[0].choices[0].group.as_deref(), Some("Guard"));
    assert_eq!(
        facts.options[0].choices[0].description.as_deref(),
        Some("Ask first")
    );
    assert!(
        controls
            .option_change(&SessionOptionChange::new(
                "config:opaque-policy",
                "unlisted"
            ))
            .is_none()
    );
    assert!(
        controls
            .option_change(&SessionOptionChange::new("mode", "safe"))
            .is_none()
    );
    assert!(
        controls
            .option_change(&SessionOptionChange::new("config:opaque-fast", "On"))
            .is_none()
    );
    let Some(OptionChange::Configuration(id, value)) =
        controls.option_change(&SessionOptionChange::new("config:opaque-fast", "true"))
    else {
        panic!("boolean change missing")
    };
    assert_eq!(id.to_string(), "opaque-fast");
    assert_eq!(
        serde_json::to_value(value).unwrap(),
        json!({"type":"boolean", "value":true})
    );
    controls.replace(Vec::new());
    assert!(controls.facts().options.is_empty());
    assert!(
        controls
            .option_change(&SessionOptionChange::new("config:opaque-fast", "true"))
            .is_none()
    );
}

#[test]
fn legacy_modes_replay_early_updates_but_never_override_modern_config_options() {
    let mut controls = Controls::new(super::super::KEY);
    controls.mode_changed(acp::SessionModeId::new("safe"));
    let modes: acp::SessionModeState =
        serde_json::from_value(json!({"currentModeId":"auto", "availableModes":[
            {"id":"safe", "name":"Safe"}, {"id":"auto", "name":"Auto"}
        ]}))
        .unwrap();
    controls.started(acp::NewSessionResponse::new("session").modes(modes));
    assert_eq!(controls.options()[0].current, "safe");
    assert!(
        matches!(controls.option_change(&SessionOptionChange::new("mode", "auto")), Some(OptionChange::Mode(mode)) if mode.to_string() == "auto")
    );
    assert!(
        controls
            .option_change(&SessionOptionChange::new("mode", "Safe"))
            .is_none()
    );
    controls.replace(Vec::new());
    let revision = controls.facts().revision;
    controls.mode_changed(acp::SessionModeId::new("auto"));
    assert_eq!(controls.facts().revision, revision);
    assert!(controls.options().is_empty());
}

#[test]
fn primary_selector_metadata_and_secondary_categories_remain_accessible() {
    let mut controls = Controls::new(super::super::KEY);
    let options: Vec<acp::SessionConfigOption> = serde_json::from_value(json!([
        {"id":"primary-model", "name":"Model", "category":"model", "type":"select", "currentValue":"a",
         "options":[{"group":"models", "name":"Server models", "options":[{"value":"a", "name":"Advertised A", "description":"Model detail"}]}]},
        {"id":"secondary-model", "name":"Worker model", "category":"model", "type":"select", "currentValue":"worker",
         "options":[{"value":"worker", "name":"Worker"}]},
        {"id":"primary-effort", "name":"Effort", "category":"thought_level", "type":"select", "currentValue":"opaque",
         "options":[{"group":"efforts", "name":"Server efforts", "options":[{"value":"opaque", "name":"Server label", "description":"Effort detail"}]}]},
        {"id":"secondary-effort", "name":"Worker effort", "category":"thought_level", "type":"select", "currentValue":"other",
         "options":[{"value":"other", "name":"Other"}]}
    ])).unwrap();
    controls.started(acp::NewSessionResponse::new("session").config_options(options));
    let facts = controls.facts();
    assert_eq!(facts.model_choices[0].label, "Advertised A");
    assert_eq!(
        facts.model_choices[0].group.as_deref(),
        Some("Server models")
    );
    assert_eq!(
        facts.model_choices[0].description.as_deref(),
        Some("Model detail")
    );
    assert_eq!(facts.thinking_choices[0].value, "opaque");
    assert_eq!(facts.thinking_choices[0].label, "Server label");
    assert_eq!(
        facts.thinking_choices[0].group.as_deref(),
        Some("Server efforts")
    );
    assert_eq!(
        facts.thinking_choices[0].description.as_deref(),
        Some("Effort detail")
    );
    assert_eq!(
        facts
            .options
            .iter()
            .map(|option| option.id.as_str())
            .collect::<Vec<_>>(),
        ["config:secondary-model", "config:secondary-effort"]
    );
    assert!(
        controls
            .option_change(&SessionOptionChange::new(
                "config:secondary-model",
                "worker"
            ))
            .is_some()
    );
    assert!(
        controls
            .option_change(&SessionOptionChange::new(
                "config:secondary-effort",
                "other"
            ))
            .is_some()
    );
}

#[test]
fn unknown_effective_choice_is_preserved_without_becoming_an_advertised_choice() {
    let mut controls = Controls::new(super::super::KEY);
    controls.started(
        acp::NewSessionResponse::new("session").config_options(options("unlisted", false)),
    );
    assert_eq!(controls.model().unwrap().id, "unlisted");
    assert!(
        controls
            .model_change(&ModelIdentity::new(super::super::KEY, "unlisted"))
            .is_none()
    );
}

#[test]
fn provenance_follows_the_registered_product_not_the_crate_default() {
    let mut controls = Controls::new("agy");
    controls.started(acp::NewSessionResponse::new("session").config_options(options("a", true)));
    assert!(
        controls
            .models()
            .iter()
            .all(|model| model.provider == "agy")
    );
    assert_eq!(controls.model().unwrap().provider, "agy");
    assert!(
        controls
            .model_change(&ModelIdentity::new(super::super::KEY, "b"))
            .is_none()
    );
    assert!(
        controls
            .model_change(&ModelIdentity::new("agy", "b"))
            .is_some()
    );
}

#[test]
fn host_auto_approve_appends_to_mode_and_exits_restricted_modes() {
    let auto = octarium_agent_protocol::AutoApproveMode::new("turbo", "Turbo")
        .with_description("Run all commands without restrictions.")
        .with_companion_mode("auto")
        .with_restricted_modes(["plan"]);
    let mode_options = |current_mode: &str, current_model: &str| -> Vec<acp::SessionConfigOption> {
        serde_json::from_value(json!([
            {"id":"model", "name":"Model", "category":"model", "type":"select", "currentValue":current_model,
             "options":[{"value":"m1", "name":"Model 1"}, {"value":"m2", "name":"Model 2"}]},
            {"id":"mode", "name":"Mode", "category":"mode", "type":"select", "currentValue":current_mode,
             "options":[
                {"value":"default", "name":"Default", "description":"Ask first"},
                {"value":"auto", "name":"Auto", "description":"Auto safe"},
                {"value":"plan", "name":"Plan", "description":"Plan only"}
             ]}
        ]))
        .unwrap()
    };

    let mut controls = Controls::new("agy").with_auto_approve(Some(auto));
    controls.started(
        acp::NewSessionResponse::new("session").config_options(mode_options("plan", "m1")),
    );
    let mode_option = controls
        .options()
        .into_iter()
        .find(|o| o.id == "config:mode")
        .unwrap();
    assert_eq!(
        mode_option
            .choices
            .iter()
            .map(|c| c.value.as_str())
            .collect::<Vec<_>>(),
        ["default", "auto", "plan", "turbo"]
    );
    assert_eq!(mode_option.current, "plan");

    // Entering Turbo from restricted "plan" switches remote mode to companion "auto".
    let Some(OptionChange::EnterAutoApprove {
        remote: Some(remote),
    }) = controls.option_change(&SessionOptionChange::new("config:mode", "turbo"))
    else {
        panic!("expected companion mode switch when entering turbo from plan")
    };
    assert!(matches!(
        remote,
        RemoteModeChange::Configuration(id, acp::SessionConfigOptionValue::ValueId { value })
            if id.0.as_ref() == "mode" && value.0.as_ref() == "auto"
    ));

    // Apply remote mode update to "auto", then activate host auto-approve.
    controls.settle(mode_options("auto", "m1"));
    controls.set_auto_approve(true);
    assert_eq!(controls.options()[0].current, "turbo");

    // Switching model while in Turbo preserves auto-approve when remote mode is unchanged.
    controls.replace(mode_options("auto", "m2"));
    assert!(controls.auto_approve_active());
    assert_eq!(controls.options()[0].current, "turbo");

    // Exiting Turbo back to the current underlying remote mode ("auto") requires no remote write.
    assert!(matches!(
        controls.option_change(&SessionOptionChange::new("config:mode", "auto")),
        Some(OptionChange::ExitAutoApprove {
            remote: None,
            already_at_remote: true
        })
    ));

    // Exiting Turbo to another remote mode ("default") issues a remote mode change.
    assert!(matches!(
        controls.option_change(&SessionOptionChange::new("config:mode", "default")),
        Some(OptionChange::ExitAutoApprove {
            remote: Some(_),
            already_at_remote: false
        })
    ));

    // Server-pushed remote mode transition clears host auto-approve.
    controls.replace(mode_options("plan", "m2"));
    assert!(!controls.auto_approve_active());
    assert_eq!(controls.options()[0].current, "plan");
}

#[test]
fn host_auto_approve_synthesizes_mode_when_absent_and_skips_duplicate_when_native() {
    let auto = octarium_agent_protocol::AutoApproveMode::new("turbo", "Turbo")
        .with_description("Run all commands without restrictions.");

    let mut without_mode = Controls::new("agy").with_auto_approve(Some(auto.clone()));
    without_mode.started(acp::NewSessionResponse::new("s1"));
    let synthesized = without_mode.options();
    assert_eq!(synthesized.len(), 1);
    assert_eq!(synthesized[0].id, "octarium:mode");
    assert_eq!(synthesized[0].category.as_deref(), Some("mode"));
    assert_eq!(
        synthesized[0]
            .choices
            .iter()
            .map(|c| c.value.as_str())
            .collect::<Vec<_>>(),
        ["default", "turbo"]
    );
    assert!(matches!(
        without_mode.option_change(&SessionOptionChange::new("octarium:mode", "turbo")),
        Some(OptionChange::EnterAutoApprove { remote: None })
    ));

    let native_options: Vec<acp::SessionConfigOption> = serde_json::from_value(json!([
        {"id":"mode", "name":"Mode", "category":"mode", "type":"select", "currentValue":"turbo",
         "options":[{"value":"default", "name":"Default"}, {"value":"turbo", "name":"Turbo"}]}
    ]))
    .unwrap();
    let mut with_native = Controls::new("agy").with_auto_approve(Some(auto));
    with_native.started(acp::NewSessionResponse::new("s2").config_options(native_options));
    assert!(with_native.auto_approve_active());
    assert_eq!(with_native.options()[0].choices.len(), 2);
}
