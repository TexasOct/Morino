use std::{collections::HashSet, fs};

use super::scanner::{MEMBER_GROUPS, has_sequence, rust_files, source, tokens, workspace_root};

fn production_control_tokens(input: &str) -> Vec<String> {
    let words = tokens(input);
    let mut out = Vec::new();
    let mut i = 0;
    while i < words.len() {
        if has_sequence(
            &words[i..words.len().min(i + 7)],
            &["#", "[", "cfg", "(", "test", ")", "]"],
        ) {
            i += 7;
            while i < words.len() && words[i] != "{" && words[i] != ";" {
                i += 1;
            }
            if words.get(i).is_some_and(|word| word == "{") {
                let mut depth = 1;
                i += 1;
                while i < words.len() && depth > 0 {
                    if words[i] == "{" {
                        depth += 1;
                    }
                    if words[i] == "}" {
                        depth -= 1;
                    }
                    i += 1;
                }
            } else {
                i += 1;
            }
        } else {
            out.push(words[i].clone());
            i += 1;
        }
    }
    out
}

fn common_control_bypasses(input: &str) -> Vec<String> {
    let words = production_control_tokens(input);
    let imports: Vec<_> = words
        .iter()
        .enumerate()
        .filter(|(_, word)| *word == "use")
        .map(|(i, _)| words[i + 1..].split(|word| word == ";").next().unwrap())
        .collect();
    let mut stock_roots: HashSet<_> = ["gpui_kit", "gpui_component", "gpui_base"]
        .into_iter()
        .map(str::to_owned)
        .collect();
    loop {
        let previous = stock_roots.len();
        for import in &imports {
            if !import.iter().any(|word| stock_roots.contains(word)) {
                continue;
            }
            for alias in import.windows(3) {
                if alias[1] == "as"
                    && alias[2] != "_"
                    && (stock_roots.contains(&alias[0])
                        || ["component", "menu"].contains(&alias[0].as_str()))
                {
                    stock_roots.insert(alias[2].clone());
                }
            }
        }
        if previous == stock_roots.len() {
            break;
        }
    }
    let mut names: HashSet<_> = [
        "Button",
        "ButtonCustomVariant",
        "Input",
        "Textarea",
        "Tooltip",
        "HoverCard",
        "Popover",
        "PopupMenu",
        "ContextMenu",
        "Tab",
        "Tabs",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect();
    for part in words.windows(3) {
        if names.contains(&part[0]) && part[1] == "as" {
            names.insert(part[2].clone());
        }
    }
    for (i, _) in words.iter().enumerate().filter(|(_, word)| *word == "type") {
        if words.get(i + 2).is_some_and(|word| word == "=") {
            let value = words[i + 3..].split(|word| word == ";").next().unwrap();
            if value.iter().any(|word| names.contains(word)) {
                names.insert(words[i + 1].clone());
            }
        }
    }
    let mut found = Vec::new();
    for part in words.windows(5) {
        if names.contains(&part[0])
            && part[1] == ":"
            && part[2] == ":"
            && ["new", "build", "element", "default"].contains(&part[3].as_str())
            && part[4] == "("
        {
            found.push(format!("{}::{}", part[0], part[3]));
        }
    }
    for import in imports {
        if import.iter().any(|word| stock_roots.contains(word))
            && (import
                .iter()
                .any(|word| ["DropdownMenu", "ContextMenuExt"].contains(&word.as_str()))
                || (import.iter().any(|word| word == "*")
                    && import
                        .iter()
                        .any(|word| ["menu", "component"].contains(&word.as_str()))))
        {
            found.push("stock menu attachment trait".to_owned());
        }
    }
    for (i, _) in words
        .iter()
        .enumerate()
        .filter(|(_, word)| stock_roots.contains(*word))
    {
        let path = words[i..]
            .split(|word| word == "(" || word == ";")
            .next()
            .unwrap();
        if has_sequence(path, &["DropdownMenu", ":", ":", "dropdown_menu"])
            || has_sequence(
                path,
                &["DropdownMenu", ":", ":", "dropdown_menu_with_anchor"],
            )
            || has_sequence(path, &["ContextMenuExt", ":", ":", "context_menu"])
        {
            found.push("qualified stock menu attachment".to_owned());
        }
    }
    found
}

#[test]
fn production_common_controls_use_shared_recipes() {
    let root = workspace_root();
    let mut files = Vec::new();
    for group in MEMBER_GROUPS {
        for entry in fs::read_dir(root.join(group)).unwrap().flatten() {
            let owner = entry.path();
            files.extend(rust_files(&owner.join("src")).into_iter().filter(|file| {
                let primitive_owner = owner.file_name().is_some_and(|name| name == "ui-component")
                    && file.parent() == Some(owner.join("src").as_path())
                    && matches!(
                        file.file_name().and_then(|name| name.to_str()),
                        Some(
                            "controls.rs" | "input.rs" | "overlay.rs" | "menu.rs" | "pane_tabs.rs"
                        )
                    );
                !primitive_owner
                    && !file.components().any(|part| part.as_os_str() == "tests")
                    && !matches!(
                        file.file_stem().unwrap().to_str(),
                        Some("tests" | "test_support")
                    )
                    && !file
                        .file_stem()
                        .unwrap()
                        .to_string_lossy()
                        .ends_with("_tests")
            }));
        }
    }
    assert!(!files.is_empty());
    let violations: Vec<_> = files
        .iter()
        .flat_map(|path| {
            common_control_bypasses(&source(path))
                .into_iter()
                .map(|item| format!("{}: {item}", path.strip_prefix(&root).unwrap().display()))
        })
        .collect();
    assert!(
        violations.is_empty(),
        "Use octarium_component constructors/menu traits:\n{}",
        violations.join("\n")
    );
}

#[test]
fn control_boundary_detects_aliases_without_rejecting_types_or_test_items() {
    assert!(
        !common_control_bypasses(
            "use gpui_kit::component::button::{Button as RawButton}; fn f() { RawButton::new(id); }"
        )
        .is_empty()
    );
    assert!(
        !common_control_bypasses("use gpui_kit::component::menu::{DropdownMenu as _};").is_empty()
    );
    assert!(!common_control_bypasses("gpui_kit::base::Button::new(id)").is_empty());
    assert!(!common_control_bypasses("let button = octarium_component::controls::button(id).custom(ButtonCustomVariant::new(cx));").is_empty());
    assert!(
        !common_control_bypasses(
            "use gpui_kit::component::button::ButtonCustomVariant as LocalSkin; LocalSkin::new(cx)"
        )
        .is_empty()
    );
    assert!(!common_control_bypasses("use gpui_kit::component::menu::*;").is_empty());
    for alias in [
        "use gpui_kit::component::menu as stock_menu; stock_menu::DropdownMenu::dropdown_menu(button, build)",
        "use gpui_kit as kit; use kit::component::{menu as stock_menu}; stock_menu::ContextMenuExt::context_menu(element, build)",
        "use gpui_kit as kit; use kit::component::menu::DropdownMenu as _;",
    ] {
        assert!(
            !common_control_bypasses(alias).is_empty(),
            "missed alias: {alias}"
        );
    }
    assert!(
        !common_control_bypasses(
            "gpui_kit::component::menu::DropdownMenu::dropdown_menu(button, build)"
        )
        .is_empty()
    );
    assert!(
        !common_control_bypasses("type Raw = gpui_kit::component::button::Button; Raw::new(id)")
            .is_empty()
    );
    assert!(
        common_control_bypasses(
            r##"// Button::new(id)
        const S: &str = r#"Input::new(state)"#;
        #[cfg(test)] mod tests { fn f() { Tooltip::new("test"); } }
        fn f() { octarium_component::controls::button(id); }
    "##
        )
        .is_empty()
    );
    assert!(common_control_bypasses("fn f(button: Button) -> Button { button }").is_empty());
}

fn declares_shortcut_bindings(input: &str) -> bool {
    production_control_tokens(input)
        .iter()
        .any(|word| matches!(word.as_str(), "bind_keys" | "KeyBinding"))
}

#[test]
fn production_shortcut_bindings_have_one_shared_owner() {
    let root = workspace_root();
    let mut violations = Vec::new();
    let mut checked = 0;
    for group in MEMBER_GROUPS {
        for entry in fs::read_dir(root.join(group)).unwrap().flatten() {
            for path in rust_files(&entry.path().join("src")) {
                let stem = path.file_stem().unwrap().to_string_lossy();
                if path.components().any(|part| part.as_os_str() == "tests")
                    || matches!(stem.as_ref(), "tests" | "test_support")
                    || stem.ends_with("_tests")
                {
                    continue;
                }
                checked += 1;
                if declares_shortcut_bindings(&source(&path)) {
                    violations.push(path.strip_prefix(&root).unwrap().display().to_string());
                }
            }
        }
    }
    assert!(checked > 0);
    assert!(
        violations.is_empty(),
        "Do not reintroduce legacy GPUI shortcut bindings:\n{}",
        violations.join("\n")
    );
}

#[test]
fn shortcut_boundary_detects_aliases_and_ignores_test_fixtures_and_prose() {
    assert!(declares_shortcut_bindings("cx.bind_keys(keys);"));
    assert!(declares_shortcut_bindings(
        "use gpui_kit::KeyBinding as Binding;"
    ));
    assert!(declares_shortcut_bindings(
        "kit::KeyBinding::new(key, action, None);"
    ));
    assert!(!declares_shortcut_bindings(
        "// cx.bind_keys(keys);\nlet hint = \"KeyBinding\";"
    ));
    assert!(!declares_shortcut_bindings(
        "#[cfg(test)] fn fixture() { cx.bind_keys(keys); }"
    ));
    assert!(!declares_shortcut_bindings(
        "shortcuts::init(cx); element.on_action(handle);"
    ));
}
