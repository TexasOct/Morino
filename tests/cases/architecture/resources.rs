use std::{collections::BTreeSet, path::PathBuf};

use super::scanner::{MEMBER_GROUPS, rust_files, source, tokens, workspace_root};

// Kit names one drawing per Lucide file; the product family owns one drawing
// per name any UI crate renders. The variant rule inverts Kit's build script
// (`refresh-cw` -> `RefreshCw`, `columns-2` -> `Columns2`).
fn icon_file_name(variant: &str) -> String {
    let mut name = String::with_capacity(variant.len() + 2);
    let mut previous = None;
    for ch in variant.chars() {
        if previous.is_some_and(|previous: char| {
            (ch.is_ascii_uppercase()
                && (previous.is_ascii_lowercase() || previous.is_ascii_digit()))
                || (ch.is_ascii_digit() && previous.is_ascii_alphabetic())
        }) {
            name.push('-');
        }
        name.extend(ch.to_lowercase());
        previous = Some(ch);
    }
    name
}

// Exercise the real registry even when the optional UI crate is disabled.
#[path = "../../../ui/theme/src/icons.rs"]
mod product_icons;

fn workspace_sources() -> Vec<PathBuf> {
    let root = workspace_root();
    MEMBER_GROUPS
        .iter()
        .flat_map(|owner| rust_files(&root.join(owner)))
        .collect()
}

#[test]
fn icon_file_names_invert_the_kit_variant_rule() {
    for (variant, name) in [
        ("Plus", "plus"),
        ("RefreshCw", "refresh-cw"),
        ("Columns2", "columns-2"),
        ("ChevronsUpDown", "chevrons-up-down"),
        ("WindowRestore", "window-restore"),
        ("StarFill", "star-fill"),
        ("LoaderCircle", "loader-circle"),
    ] {
        assert_eq!(icon_file_name(variant), name);
    }
}

#[test]
fn style_icon_names_have_product_drawings() {
    // Shared recipes take a semantic icon key. An unknown key draws nothing,
    // so typos must fail here rather than disappear at runtime.
    let mut missing = BTreeSet::new();
    for file in workspace_sources() {
        let text = source(&file);
        for call in [
            "style::icon(\"",
            "style::ghost_icon(\"",
            "icon_action(\"",
            "label_action(\"",
            "disclosure_action(\"",
        ] {
            for (index, _) in text.match_indices(call) {
                let rest = &text[index + call.len()..];
                // The quote is escaped: the guards' source masker does not know
                // char literals and would read a bare one as an opening string.
                if let Some(end) = rest.find('\u{22}') {
                    let name = &rest[..end];
                    if product_icons::markup(name).is_none() {
                        missing.insert(format!("{name} ({})", file.display()));
                    }
                }
            }
        }
    }
    assert!(
        missing.is_empty(),
        "register Tabler artwork in ui/ui-theme/src/icons.rs for: {missing:?}"
    );
}

#[test]
fn ui_crates_render_the_product_icon_family() {
    let mut missing = BTreeSet::new();
    for file in workspace_sources() {
        let words = tokens(&source(&file));
        for window in words.windows(4) {
            if window[0] == "IconName" && window[1] == ":" && window[2] == ":" {
                let name = icon_file_name(&window[3]);
                if product_icons::drawing(&format!("icons/{name}.svg")).is_none() {
                    missing.insert(format!("{name} ({})", window[3]));
                }
            }
        }
    }
    assert!(
        missing.is_empty(),
        "register Tabler artwork in ui/ui-theme/src/icons.rs for: {missing:?}"
    );
}
