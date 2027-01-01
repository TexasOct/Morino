//! Embedded Fluent resources, active-to-English fallback, and safe diagnostics.

use std::{
    collections::HashMap,
    sync::{Arc, OnceLock},
};

use fluent_bundle::{FluentArgs, FluentResource, concurrent::FluentBundle};
use morino_domain::settings::locale::SupportedLocale;
use unic_langid::LanguageIdentifier;

use super::{
    diagnostics::{Diagnostic, DiagnosticKind, Diagnostics},
    message::{MessageId, MessageRef, UiText, UiValue},
    plugin::{self, PluginCatalog},
};

const ENGLISH_RESOURCE: &str = include_str!("../locales/en-US.ftl");
const CHINESE_RESOURCE: &str = include_str!("../locales/zh-CN.ftl");

/// Immutable parsed resources are process-wide; formatter memoizers and
/// diagnostic/logger custody remain local to each catalog.
struct ParsedResource {
    resource: Arc<FluentResource>,
    parse_error: bool,
}

impl ParsedResource {
    fn new(ftl: &str) -> Self {
        let (resource, parse_error) = match FluentResource::try_new(ftl.to_owned()) {
            Ok(resource) => (resource, false),
            Err((resource, _)) => (resource, true),
        };
        Self {
            resource: Arc::new(resource),
            parse_error,
        }
    }
}

fn resources() -> &'static [ParsedResource; 2] {
    static RESOURCES: OnceLock<[ParsedResource; 2]> = OnceLock::new();
    RESOURCES.get_or_init(|| {
        [
            ParsedResource::new(ENGLISH_RESOURCE),
            ParsedResource::new(CHINESE_RESOURCE),
        ]
    })
}

pub struct Catalog {
    english: FluentBundle<Arc<FluentResource>>,
    chinese: FluentBundle<Arc<FluentResource>>,
    diagnostics: Diagnostics,
    plugins: HashMap<String, Arc<PluginCatalog>>,
}

impl Default for Catalog {
    fn default() -> Self {
        Self::new()
    }
}

impl Catalog {
    pub fn new() -> Self {
        let mut diagnostics = Diagnostics::default();
        let [english, chinese] = resources();
        let english = bundle(SupportedLocale::EnUs, english, &mut diagnostics);
        let chinese = bundle(SupportedLocale::ZhCn, chinese, &mut diagnostics);
        Self {
            english,
            chinese,
            diagnostics,
            plugins: HashMap::new(),
        }
    }

    pub fn register_plugin_catalog(
        &mut self,
        plugin_id: impl Into<String>,
        catalog: PluginCatalog,
    ) {
        self.plugins.insert(plugin_id.into(), Arc::new(catalog));
    }

    pub fn tr_plugin(
        &mut self,
        locale: SupportedLocale,
        plugin_id: &str,
        key: &str,
        args: &[(&str, UiValue)],
    ) -> String {
        if let Some(catalog) = self.plugins.get(plugin_id) {
            return catalog.tr(locale, key, args);
        }
        if let Some(catalog) = plugin::get_global_plugin(plugin_id) {
            return catalog.tr(locale, key, args);
        }
        key.to_owned()
    }

    pub fn tr_ref(
        &mut self,
        locale: SupportedLocale,
        msg: MessageRef,
        args: &[(&str, UiValue)],
    ) -> String {
        match msg {
            MessageRef::Core(id) => self.tr_str_args(locale, id, args),
            MessageRef::Plugin { plugin, key } => self.tr_plugin(locale, plugin, key, args),
        }
    }

    pub fn tr_key(
        &mut self,
        locale: SupportedLocale,
        key: &str,
        args: &[(&str, UiValue)],
    ) -> String {
        if let Some(id) = MessageId::from_key(key) {
            return self.tr_str_args(locale, id, args);
        }
        if let Some((plugin_id, msg_key)) = key.split_once(':') {
            if let Some(catalog) = self.plugins.get(plugin_id) {
                return catalog.tr(locale, msg_key, args);
            }
            if let Some(catalog) = plugin::get_global_plugin(plugin_id) {
                return catalog.tr(locale, msg_key, args);
            }
        }
        for catalog in self.plugins.values() {
            if let Some(text) = catalog.try_tr(locale, key, args) {
                return text;
            }
        }
        if let Some(text) = plugin::with_global_plugins(|plugins| {
            for catalog in plugins.values() {
                if let Some(text) = catalog.try_tr(locale, key, args) {
                    return Some(text);
                }
            }
            None
        }) {
            return text;
        }
        key.to_owned()
    }

    pub fn diagnostics(&self) -> &[Diagnostic] {
        self.diagnostics.entries()
    }

    pub fn record_timezone_fallback(&mut self, locale: SupportedLocale) {
        self.diagnostics
            .record(locale, "time-absolute", DiagnosticKind::TimeZone);
    }

    pub fn render(&mut self, locale: SupportedLocale, text: &UiText) -> String {
        match text {
            UiText::Verbatim(value) => value.clone(),
            UiText::Message { id, args } => self.tr(locale, *id, args),
            UiText::Plugin { plugin, key, args } => self.tr_plugin(locale, plugin, key, args),
        }
    }

    pub fn tr(
        &mut self,
        locale: SupportedLocale,
        id: MessageId,
        args: &[(&'static str, UiValue)],
    ) -> String {
        self.tr_str_args(locale, id, args)
    }

    pub fn tr_str_args(
        &mut self,
        locale: SupportedLocale,
        id: MessageId,
        args: &[(&str, UiValue)],
    ) -> String {
        let key = id.key();
        let mut values = FluentArgs::new();
        for (name, value) in args {
            match value {
                UiValue::Text(value) => values.set(*name, value.as_str()),
                UiValue::Integer(value) => values.set(*name, *value),
                UiValue::Unsigned(value) => values.set(*name, *value),
                UiValue::Decimal(value) => values.set(*name, *value),
            }
        }
        if locale == SupportedLocale::ZhCn
            && let Some(text) =
                format_message(&self.chinese, id, &values, locale, &mut self.diagnostics)
        {
            return text;
        }
        if let Some(text) = format_message(
            &self.english,
            id,
            &values,
            SupportedLocale::EnUs,
            &mut self.diagnostics,
        ) {
            return text;
        }
        key.to_owned()
    }
}

#[cfg(test)]
fn load(
    locale: SupportedLocale,
    ftl: &str,
    diagnostics: &mut Diagnostics,
) -> FluentBundle<Arc<FluentResource>> {
    bundle(locale, &ParsedResource::new(ftl), diagnostics)
}

fn bundle(
    locale: SupportedLocale,
    resource: &ParsedResource,
    diagnostics: &mut Diagnostics,
) -> FluentBundle<Arc<FluentResource>> {
    let langid: LanguageIdentifier = locale.tag().parse().expect("static locale tag");
    let mut bundle = FluentBundle::new_concurrent(vec![langid]);
    // External values must remain byte-identical; no invisible isolation characters.
    bundle.set_use_isolating(false);
    if resource.parse_error {
        diagnostics.record(locale, "catalog", DiagnosticKind::Parse);
    }
    if bundle.add_resource(resource.resource.clone()).is_err() {
        diagnostics.record(locale, "catalog", DiagnosticKind::AddResource);
    }
    bundle
}

fn format_message(
    bundle: &FluentBundle<Arc<FluentResource>>,
    id: MessageId,
    args: &FluentArgs<'_>,
    locale: SupportedLocale,
    diagnostics: &mut Diagnostics,
) -> Option<String> {
    let key = id.key();
    let pattern = match bundle.get_message(key).and_then(|message| message.value()) {
        Some(pattern) => pattern,
        None => {
            diagnostics.record(locale, key, DiagnosticKind::MissingKey);
            return None;
        }
    };
    let mut errors = Vec::new();
    let value = bundle
        .format_pattern(pattern, Some(args), &mut errors)
        .into_owned();
    if !errors.is_empty() || value.trim().is_empty() {
        diagnostics.record(locale, key, DiagnosticKind::Format);
        return None;
    }
    Some(value)
}

#[cfg(test)]
mod tests {
    //! Shipping-catalog contract checks and tolerant runtime rendering.

    mod contract {
        //! Strict catalog checks intentionally bypass runtime recovery and fallback.

        use std::collections::{BTreeMap, BTreeSet};

        use fluent_bundle::{FluentArgs, FluentBundle, FluentResource};
        use fluent_syntax::ast::{Entry, Expression, InlineExpression, Pattern, PatternElement};
        use morino_domain::settings::locale::SupportedLocale;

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

        fn expression_variables(
            expression: &Expression<&str>,
            vars: &mut Variables,
        ) -> Result<(), String> {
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

        fn inline_variables(
            inline: &InlineExpression<&str>,
            vars: &mut Variables,
        ) -> Result<(), String> {
            match inline {
                InlineExpression::VariableReference { id } => {
                    vars.insert(id.name.into());
                }
                InlineExpression::Placeable { expression } => {
                    expression_variables(expression, vars)?
                }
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
                InlineExpression::StringLiteral { .. } | InlineExpression::NumberLiteral { .. } => {
                }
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

        fn matching_variables(
            english: &Inspected,
            chinese: &Inspected,
        ) -> Result<(), Vec<Failure>> {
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
                "count" | "steer" | "followup" | "number" | "files" | "sessions" | "runs"
                | "children" | "code" | "generation" | "request" | "seconds" => {
                    Some(UiValue::Integer(number))
                }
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
                "tokens" | "cached" | "writes" | "reasoning" => {
                    Some(UiValue::Text(number.to_string()))
                }
                "window" => Some(UiValue::Text("100,000".into())),
                "method" => Some(UiValue::Text("input".into())),
                "title" => Some(UiValue::Text("title".into())),
                "expiry" => Some(UiValue::Text("expiry".into())),
                "name" => Some(UiValue::Text("name".into())),
                "target" => Some(UiValue::Text("File editor".into())),
                "project" => Some(UiValue::Text("project".into())),
                "workspace" => Some(UiValue::Text("workspace".into())),
                "session" => Some(UiValue::Text("session".into())),
                "backend" => Some(UiValue::Text("backend".into())),
                "host" => Some(UiValue::Text("mini-texas.local".into())),
                "address" => Some(UiValue::Text("192.168.31.160:47879".into())),
                "port" => Some(UiValue::Text("47879".into())),
                "provider" => Some(UiValue::Text("Morino".into())),
                "device" => Some(UiValue::Text("iPhone 18 Pro".into())),
                "remote" => Some(UiValue::Text("origin".into())),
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
            let registry =
                validate_keys(&MessageId::ALL.iter().map(|id| id.key()).collect::<Vec<_>>())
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
                        inspect(locale, source, &registry)
                            .unwrap_or_else(|errors| panic!("{errors:#?}")),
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
            let missing =
                format_case(locale, &catalog, "sample", 1, &Variables::new()).unwrap_err();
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
    }

    mod rendering {
        //! Runtime rendering: verbatim external text and deduplicated fallback diagnostics.

        use morino_domain::settings::locale::SupportedLocale;

        use crate::{
            catalog::{Catalog, load},
            message::{MessageId, UiText, UiValue},
        };

        #[test]
        fn catalogs_share_parsed_messages_but_keep_diagnostics_independent() {
            let mut first = Catalog::new();
            let second = Catalog::new();
            for (left, right) in [
                (&first.english, &second.english),
                (&first.chinese, &second.chinese),
            ] {
                let left = left.get_message("locale-system-default").unwrap();
                let right = right.get_message("locale-system-default").unwrap();
                assert!(std::ptr::eq(left.value().unwrap(), right.value().unwrap()));
            }
            first.record_timezone_fallback(SupportedLocale::EnUs);
            assert_eq!(first.diagnostics().len(), 1);
            assert!(second.diagnostics().is_empty());
        }

        #[test]
        fn threads_share_parsed_resources_without_sharing_formatters_or_diagnostics() {
            let run = |count: u64| {
                std::thread::spawn(move || {
                    let mut catalog = Catalog::new();
                    let pattern = catalog
                        .english
                        .get_message("locale-system-default")
                        .unwrap()
                        .value()
                        .unwrap() as *const _ as usize;
                    let rendered = catalog.tr(
                        SupportedLocale::EnUs,
                        MessageId::CountQueuedMessages,
                        &[("count", UiValue::Unsigned(count))],
                    );
                    catalog.record_timezone_fallback(SupportedLocale::EnUs);
                    catalog.record_timezone_fallback(SupportedLocale::EnUs);
                    (pattern, rendered, catalog.diagnostics().to_vec())
                })
            };
            let first = run(1);
            let second = run(2);
            let (first_pattern, first_text, first_diagnostics) = first.join().unwrap();
            let (second_pattern, second_text, second_diagnostics) = second.join().unwrap();
            assert_eq!(first_pattern, second_pattern);
            assert_eq!(first_text, "1 queued message");
            assert_eq!(second_text, "2 queued messages");
            assert_eq!(first_diagnostics, second_diagnostics);
            assert_eq!(
                first_diagnostics.len(),
                1,
                "deduplication stays catalog-local"
            );
            assert!(Catalog::new().diagnostics().is_empty());
        }

        #[test]
        fn cached_parse_failures_are_reported_to_each_catalogs_own_diagnostics() {
            use crate::{
                catalog::{ParsedResource, bundle},
                diagnostics::{DiagnosticKind, Diagnostics},
            };
            let malformed = ParsedResource::new("invalid = {\n");
            assert!(malformed.parse_error);
            let mut first = Diagnostics::with_logger(None);
            let mut second = Diagnostics::with_logger(None);
            let _ = bundle(SupportedLocale::EnUs, &malformed, &mut first);
            let _ = bundle(SupportedLocale::EnUs, &malformed, &mut first);
            assert!(second.entries().is_empty());
            let _ = bundle(SupportedLocale::EnUs, &malformed, &mut second);
            assert_eq!(first.entries(), second.entries());
            assert_eq!(first.entries().len(), 1);
            assert_eq!(first.entries()[0].kind, DiagnosticKind::Parse);
        }

        #[test]
        fn settings_title_and_queued_counts_use_semantic_localized_copy() {
            let mut catalog = Catalog::new();
            for (locale, title, counts) in [
                (
                    SupportedLocale::EnUs,
                    "Settings",
                    ["0 queued messages", "1 queued message", "2 queued messages"],
                ),
                (
                    SupportedLocale::ZhCn,
                    "设置",
                    ["已排队 0 条消息", "已排队 1 条消息", "已排队 2 条消息"],
                ),
            ] {
                assert_eq!(catalog.tr(locale, MessageId::SettingsTitle, &[]), title);
                for (count, expected) in counts.into_iter().enumerate() {
                    assert_eq!(
                        catalog.tr(
                            locale,
                            MessageId::CountQueuedMessages,
                            &[("count", UiValue::Unsigned(count as u64))],
                        ),
                        expected,
                    );
                }
            }
        }

        #[test]
        fn external_text_is_not_looked_up_or_modified() {
            let mut catalog = Catalog::new();
            let payload = "用户 /tmp/🦀\nraw: { $not-a-key }";
            assert_eq!(
                catalog.render(SupportedLocale::ZhCn, &UiText::verbatim(payload)),
                payload
            );
            let wrapped = UiText::message(MessageId::WorkspaceCloseTabNamed)
                .with_arg("title", UiValue::Text(payload.into()));
            assert!(
                catalog
                    .render(SupportedLocale::ZhCn, &wrapped)
                    .contains(payload)
            );
        }

        #[test]
        fn deduplicates_fallback_diagnostics() {
            let mut catalog = Catalog::new();
            catalog.chinese = load(SupportedLocale::ZhCn, "", &mut catalog.diagnostics);
            for _ in 0..2 {
                assert_eq!(
                    catalog.tr(SupportedLocale::ZhCn, MessageId::LocaleSystemDefault, &[]),
                    "System default"
                );
            }
            assert_eq!(
                catalog
                    .diagnostics()
                    .iter()
                    .filter(|d| d.key == "locale-system-default")
                    .count(),
                1
            );
        }

        #[test]
        fn plugin_catalog_localizes_count_and_disclosure_keys() {
            let mut catalog = Catalog::new();
            catalog.plugins.insert(
                "fixture-tasks".to_owned(),
                std::sync::Arc::new(
                    crate::PluginCatalog::new(
                        SupportedLocale::EnUs,
                        "fixture-tasks-count = Tasks · { $count }\nfixture-expand-task = Expand full task\nfixture-collapse-task = Collapse task\nfixture-full-tree = Full tree\n",
                    )
                    .with_locale(
                        SupportedLocale::ZhCn,
                        "fixture-tasks-count = 任务 · { $count }\nfixture-expand-task = 展开完整任务\nfixture-collapse-task = 收起任务\nfixture-full-tree = 完整树\n",
                    ),
                ),
            );
            for (locale, count, expand, collapse, tree) in [
                (
                    SupportedLocale::EnUs,
                    "Tasks · 7",
                    "Expand full task",
                    "Collapse task",
                    "Full tree",
                ),
                (
                    SupportedLocale::ZhCn,
                    "任务 · 7",
                    "展开完整任务",
                    "收起任务",
                    "完整树",
                ),
            ] {
                assert_eq!(
                    catalog.tr_plugin(
                        locale,
                        "fixture-tasks",
                        "fixture-tasks-count",
                        &[("count", UiValue::Unsigned(7))]
                    ),
                    count
                );
                for (key, expected) in [
                    ("fixture-expand-task", expand),
                    ("fixture-collapse-task", collapse),
                    ("fixture-full-tree", tree),
                ] {
                    assert_eq!(
                        catalog.tr_plugin(locale, "fixture-tasks", key, &[]),
                        expected
                    );
                }
            }
        }
    }
}
