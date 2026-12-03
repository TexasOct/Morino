//! Strict catalog checks intentionally bypass runtime recovery and fallback.

use std::collections::{BTreeMap, BTreeSet};

use fluent_bundle::{FluentArgs, FluentBundle, FluentResource};
use fluent_syntax::ast::{Entry, Expression, InlineExpression, Pattern, PatternElement};
use octarium_domain::settings::locale::SupportedLocale;

use crate::{
    catalog::{CHINESE_RESOURCE, ENGLISH_RESOURCE},
    message::{MessageId, UiValue},
    test_support::validate_keys,
};

type Variables = BTreeSet<String>;

#[derive(Debug, PartialEq)]
struct Failure {
    locale: String,
    key: String,
    detail: String,
}

fn failure(locale: SupportedLocale, key: &str, detail: impl Into<String>) -> Failure {
    Failure {
        locale: locale.tag().into(),
        key: key.into(),
        detail: detail.into(),
    }
}

struct Inspected {
    bundle: FluentBundle<FluentResource>,
    variables: BTreeMap<String, Variables>,
}

fn pattern_variables(pattern: &Pattern<&str>, vars: &mut Variables) -> Result<(), String> {
    for element in &pattern.elements {
        if let PatternElement::Placeable { expression } = element {
            expression_variables(expression, vars)?;
        }
    }
    Ok(())
}

fn expression_variables(expression: &Expression<&str>, vars: &mut Variables) -> Result<(), String> {
    match expression {
        Expression::Inline(inline) => inline_variables(inline, vars)?,
        Expression::Select { selector, variants } => {
            inline_variables(selector, vars)?;
            for variant in variants {
                pattern_variables(&variant.value, vars)?;
            }
        }
    }
    Ok(())
}

fn inline_variables(inline: &InlineExpression<&str>, vars: &mut Variables) -> Result<(), String> {
    match inline {
        InlineExpression::VariableReference { id } => {
            vars.insert(id.name.into());
        }
        InlineExpression::Placeable { expression } => expression_variables(expression, vars)?,
        InlineExpression::FunctionReference { arguments, .. } => {
            for argument in &arguments.positional {
                inline_variables(argument, vars)?;
            }
            for argument in &arguments.named {
                inline_variables(&argument.value, vars)?;
            }
        }
        InlineExpression::MessageReference { id, .. } => {
            return Err(format!("unsupported message reference: {}", id.name));
        }
        InlineExpression::TermReference { id, .. } => {
            return Err(format!("unsupported term reference: -{}", id.name));
        }
        InlineExpression::StringLiteral { .. } | InlineExpression::NumberLiteral { .. } => {}
    }
    Ok(())
}

fn inspect(
    locale: SupportedLocale,
    source: &str,
    registry: &BTreeSet<String>,
) -> Result<Inspected, Vec<Failure>> {
    let resource = FluentResource::try_new(source.into()).map_err(|(_, errors)| {
        vec![failure(
            locale,
            "catalog",
            format!("parse errors: {errors:?}"),
        )]
    })?;
    let mut failures = Vec::new();
    let mut messages = BTreeSet::new();
    let mut terms = BTreeSet::new();
    let mut variables = BTreeMap::new();
    for entry in resource.entries() {
        match entry {
            Entry::Message(message) => {
                let key = message.id.name;
                if !messages.insert(key.to_owned()) {
                    failures.push(failure(locale, key, "duplicate message"));
                }
                if let Some(value) = &message.value {
                    let mut vars = Variables::new();
                    if let Err(detail) = pattern_variables(value, &mut vars) {
                        failures.push(failure(locale, key, detail));
                    }
                    variables.insert(key.to_owned(), vars);
                } else {
                    failures.push(failure(locale, key, "missing message value"));
                }
            }
            Entry::Term(term) => {
                if !terms.insert(term.id.name) {
                    failures.push(failure(locale, term.id.name, "duplicate term"));
                }
            }
            Entry::Junk { .. } => failures.push(failure(locale, "catalog", "junk entry")),
            Entry::Comment(_) | Entry::GroupComment(_) | Entry::ResourceComment(_) => {}
        }
    }
    let missing: Vec<_> = registry.difference(&messages).collect();
    let extra: Vec<_> = messages.difference(registry).collect();
    if !missing.is_empty() || !extra.is_empty() {
        failures.push(failure(
            locale,
            "catalog",
            format!("missing: {missing:?}; extra: {extra:?}"),
        ));
    }
    let mut bundle = FluentBundle::new(vec![locale.tag().parse().expect("static locale")]);
    bundle.set_use_isolating(false);
    if let Err(errors) = bundle.add_resource(resource) {
        failures.push(failure(
            locale,
            "catalog",
            format!("add_resource errors: {errors:?}"),
        ));
    }
    if failures.is_empty() {
        Ok(Inspected { bundle, variables })
    } else {
        Err(failures)
    }
}

fn matching_variables(english: &Inspected, chinese: &Inspected) -> Result<(), Vec<Failure>> {
    let mut failures = Vec::new();
    for (key, vars) in &english.variables {
        if chinese.variables.get(key) != Some(vars) {
            failures.push(failure(
                SupportedLocale::ZhCn,
                key,
                format!(
                    "variable mismatch: en-US {vars:?}; zh-CN {:?}",
                    chinese.variables.get(key)
                ),
            ));
        }
    }
    if failures.is_empty() {
        Ok(())
    } else {
        Err(failures)
    }
}

fn fixture(name: &str, number: i64) -> Option<UiValue> {
    match name {
        "count" | "steer" | "followup" | "number" | "files" | "sessions" | "runs" | "children"
        | "code" | "generation" | "request" => Some(UiValue::Integer(number)),
        "operation" => Some(UiValue::Text("launch".into())),
        "action" => Some(UiValue::Text("copy".into())),
        "section" => Some(UiValue::Text("output".into())),
        "value" => Some(UiValue::Text("sample".into())),
        "setting" => Some(UiValue::Text("setting".into())),
        "reason" => Some(UiValue::Text("detail".into())),
        "path" => Some(UiValue::Text("/tmp/file".into())),
        "kind" => Some(UiValue::Text("tool".into())),
        "state" => Some(UiValue::Text("completed".into())),
        "summary" => Some(UiValue::Text("file reads: 2".into())),
        "other" => Some(UiValue::Text("used 1 other tool".into())),
        "duration" => Some(UiValue::Text("29m 2s".into())),
        "id" => Some(UiValue::Text("id".into())),
        "model" => Some(UiValue::Text("model".into())),
        "time" => Some(UiValue::Text("2026-01-15 06:30".into())),
        "version" => Some(UiValue::Text("2.45.0".into())),
        "requirement" => Some(UiValue::Text("Git 2.45 or newer".into())),
        "level" => Some(UiValue::Text("high".into())),
        "percent" => Some(UiValue::Text("42%".into())),
        "used" => Some(UiValue::Text("42,232".into())),
        "tokens" | "cached" | "writes" | "reasoning" => Some(UiValue::Text(number.to_string())),
        "window" => Some(UiValue::Text("100,000".into())),
        "method" => Some(UiValue::Text("input".into())),
        "title" => Some(UiValue::Text("title".into())),
        "expiry" => Some(UiValue::Text("expiry".into())),
        "name" => Some(UiValue::Text("name".into())),
        "target" => Some(UiValue::Text("File editor".into())),
        "project" => Some(UiValue::Text("project".into())),
        "workspace" => Some(UiValue::Text("workspace".into())),
        "backend" => Some(UiValue::Text("backend".into())),
        "host" => Some(UiValue::Text("mini-texas.local".into())),
        "panel" => Some(UiValue::Text("panel".into())),
        "coverage" => Some(UiValue::Text("coverage".into())),
        "turn" => Some(UiValue::Text("turn".into())),
        "type" => Some(UiValue::Text("image/png".into())),
        "shortcut" => Some(UiValue::Text("⌘ Enter".into())),
        _ => None,
    }
}

fn format_case(
    locale: SupportedLocale,
    catalog: &Inspected,
    key: &str,
    number: i64,
    provided: &Variables,
) -> Result<(), Failure> {
    let expected = &catalog.variables[key];
    if expected != provided {
        return Err(failure(
            locale,
            key,
            format!(
                "fixture case {number}: missing args {:?}; extra args {:?}",
                expected.difference(provided).collect::<Vec<_>>(),
                provided.difference(expected).collect::<Vec<_>>()
            ),
        ));
    }
    let values = provided
        .iter()
        .map(|name| {
            fixture(name, number)
                .map(|value| (name, value))
                .ok_or_else(|| {
                    failure(
                        locale,
                        key,
                        format!("fixture case {number}: unknown fixture argument {name}"),
                    )
                })
        })
        .collect::<Result<Vec<_>, _>>()?;
    let mut args = FluentArgs::new();
    for (name, value) in &values {
        match value {
            UiValue::Text(text) => args.set(name.as_str(), text.as_str()),
            UiValue::Integer(value) => args.set(name.as_str(), *value),
            UiValue::Unsigned(value) => args.set(name.as_str(), *value),
            UiValue::Decimal(value) => args.set(name.as_str(), *value),
        }
    }
    let pattern = catalog
        .bundle
        .get_message(key)
        .and_then(|message| message.value())
        .ok_or_else(|| failure(locale, key, "missing formatting value"))?;
    let mut errors = Vec::new();
    let output = catalog.bundle.format_pattern(
        pattern,
        (!provided.is_empty()).then_some(&args),
        &mut errors,
    );
    if !errors.is_empty() || output.trim().is_empty() {
        return Err(failure(
            locale,
            key,
            format!(
                "fixture case {number}: format errors {errors:?}; blank output {}",
                output.trim().is_empty()
            ),
        ));
    }
    Ok(())
}

fn shipping() -> Vec<(SupportedLocale, Inspected)> {
    let registry = validate_keys(&MessageId::ALL.iter().map(|id| id.key()).collect::<Vec<_>>())
        .expect("registry invariants");
    SupportedLocale::ALL
        .into_iter()
        .map(|locale| {
            let source = match locale {
                SupportedLocale::EnUs => ENGLISH_RESOURCE,
                SupportedLocale::ZhCn => CHINESE_RESOURCE,
            };
            (
                locale,
                inspect(locale, source, &registry).unwrap_or_else(|errors| panic!("{errors:#?}")),
            )
        })
        .collect()
}

#[test]
fn shipping_catalogs_exactly_match_registry() {
    shipping();
}

#[test]
fn shipping_messages_have_matching_variables() {
    let catalogs = shipping();
    let english = &catalogs
        .iter()
        .find(|(locale, _)| *locale == SupportedLocale::EnUs)
        .unwrap()
        .1;
    let chinese = &catalogs
        .iter()
        .find(|(locale, _)| *locale == SupportedLocale::ZhCn)
        .unwrap()
        .1;
    matching_variables(english, chinese).unwrap_or_else(|errors| panic!("{errors:#?}"));
}

#[test]
fn shipping_messages_format_without_fallback() {
    for (locale, catalog) in shipping() {
        for (key, vars) in &catalog.variables {
            for number in [0, 1, 2] {
                format_case(locale, &catalog, key, number, vars)
                    .unwrap_or_else(|error| panic!("{error:#?}"));
            }
        }
    }
}

fn sample(locale: SupportedLocale, source: &str) -> Result<Inspected, Vec<Failure>> {
    inspect(locale, source, &validate_keys(&["sample"]).unwrap())
}

fn rejected(locale: SupportedLocale, source: &str, key: &str, detail: &str) {
    let errors = sample(locale, source)
        .err()
        .expect("invalid fixture accepted");
    assert!(
        errors.iter().any(|error| error.locale == locale.tag()
            && error.key == key
            && error.detail.contains(detail)),
        "{errors:#?}"
    );
}

#[test]
fn validator_rejects_missing_and_extra_keys() {
    let registry = validate_keys(&["z-missing", "sample", "a-missing"]).unwrap();
    for locale in SupportedLocale::ALL {
        let counterpart = if locale == SupportedLocale::EnUs {
            SupportedLocale::ZhCn
        } else {
            SupportedLocale::EnUs
        };
        assert!(sample(counterpart, "sample = valid").is_ok());
        rejected(locale, "", "catalog", "missing: [\"sample\"]");
        let errors = inspect(locale, "sample = valid", &registry)
            .err()
            .expect("missing registry declarations accepted");
        assert!(
            errors.iter().any(|error| error
                .detail
                .contains("missing: [\"a-missing\", \"z-missing\"]")),
            "{errors:#?}"
        );
        rejected(
            locale,
            "sample = valid\nz-extra = extra\na-extra = extra",
            "catalog",
            "extra: [\"a-extra\", \"z-extra\"]",
        );
    }
}

#[test]
fn validator_rejects_duplicate_ids() {
    assert!(
        validate_keys(&["sample", "sample"])
            .unwrap_err()
            .contains("duplicate registry key")
    );
    rejected(
        SupportedLocale::EnUs,
        "sample = first\nsample = second",
        "sample",
        "duplicate message",
    );
    rejected(
        SupportedLocale::EnUs,
        "sample = valid\n-term = first\n-term = second",
        "term",
        "duplicate term",
    );
    rejected(
        SupportedLocale::EnUs,
        "sample = first\nsample = second",
        "catalog",
        "add_resource errors",
    );
}

#[test]
fn validator_rejects_malformed_or_valueless_messages() {
    rejected(
        SupportedLocale::ZhCn,
        "sample = {",
        "catalog",
        "parse errors",
    );
    rejected(
        SupportedLocale::EnUs,
        "sample =\n    .tooltip = attribute",
        "sample",
        "missing message value",
    );
}

#[test]
fn validator_rejects_variable_mismatch_and_nested_branch_variables() {
    let english = sample(
        SupportedLocale::EnUs,
        "sample = { $count ->\n    [one] { { $name } }\n   *[other] { NUMBER($files) }\n}",
    )
    .unwrap();
    assert_eq!(
        english.variables["sample"],
        Variables::from(["count".into(), "name".into(), "files".into()])
    );
    let chinese = sample(SupportedLocale::ZhCn, "sample = { $count }").unwrap();
    let errors = matching_variables(&english, &chinese).unwrap_err();
    assert_eq!(errors[0].locale, "zh-CN");
    assert_eq!(errors[0].key, "sample");
    assert!(errors[0].detail.contains("name"));
    let named = sample(
        SupportedLocale::EnUs,
        "sample = { NUMBER($count, minimumFractionDigits: 2) }",
    )
    .unwrap();
    assert_eq!(named.variables["sample"], Variables::from(["count".into()]));
}

#[test]
fn validator_rejects_fixture_and_format_errors() {
    let locale = SupportedLocale::EnUs;
    let unknown = sample(
        locale,
        "sample = { $count ->\n    [one] valid\n   *[other] { $unknown }\n}",
    )
    .unwrap();
    assert!(
        format_case(locale, &unknown, "sample", 0, &unknown.variables["sample"])
            .unwrap_err()
            .detail
            .contains("unknown fixture argument unknown")
    );
    let catalog = sample(locale, "sample = { $name }").unwrap();
    let missing = format_case(locale, &catalog, "sample", 1, &Variables::new()).unwrap_err();
    assert_eq!(missing.key, "sample");
    assert!(missing.detail.contains("missing args [\"name\"]"));
    assert!(
        format_case(
            locale,
            &catalog,
            "sample",
            1,
            &Variables::from(["name".into(), "path".into()])
        )
        .unwrap_err()
        .detail
        .contains("extra args")
    );
    for source in ["sample = { UNKNOWN($count) }", "sample = { NUMBER($name) }"] {
        let invalid = sample(locale, source).unwrap();
        assert!(
            format_case(locale, &invalid, "sample", 2, &invalid.variables["sample"])
                .unwrap_err()
                .detail
                .contains("format errors")
        );
    }
    let blank = sample(locale, "sample = { \" \" }").unwrap();
    assert!(
        format_case(locale, &blank, "sample", 0, &Variables::new())
            .unwrap_err()
            .detail
            .contains("blank output true")
    );
    rejected(
        locale,
        "sample = { absent }",
        "sample",
        "unsupported message reference: absent",
    );
    rejected(
        locale,
        "sample = { -term }\n-term = valid",
        "sample",
        "unsupported term reference: -term",
    );
}
