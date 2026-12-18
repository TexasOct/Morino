//! Compile the pinned Catppuccin mappings into a renderer-independent icon index.
use std::{
    collections::BTreeMap,
    env,
    fmt::Write as _,
    fs,
    path::{Path, PathBuf},
};

use serde::Deserialize;

const ROOT: &str = "../../assets/icons/catppuccin";

#[derive(Deserialize)]
struct Pack {
    themes: Vec<Theme>,
}

#[derive(Deserialize)]
struct Theme {
    name: String,
    directory_icons: Folder,
    named_directory_icons: BTreeMap<String, Folder>,
    file_stems: BTreeMap<String, String>,
    file_suffixes: BTreeMap<String, String>,
    file_icons: BTreeMap<String, FileIcon>,
}

#[derive(Deserialize)]
struct Folder {
    collapsed: String,
    expanded: String,
}

#[derive(Deserialize)]
struct FileIcon {
    path: String,
}

fn svg_name(path: &str, flavor: &str) -> String {
    let name = path
        .strip_prefix(&format!("./icons/{flavor}/"))
        .filter(|name| !name.contains(['/', '\\']) && name.ends_with(".svg"))
        .unwrap_or_else(|| panic!("unexpected Catppuccin icon path: {path}"));
    name.to_owned()
}

#[derive(Debug, Eq, PartialEq)]
struct Index {
    files: BTreeMap<String, String>,
    folders: BTreeMap<String, (String, String)>,
    default_folder: (String, String),
}

impl Index {
    fn from_theme(theme: &Theme, flavor: &str) -> Self {
        // A stem entry takes precedence if the same key also occurs in the suffix table.
        let files = theme
            .file_suffixes
            .iter()
            .chain(&theme.file_stems)
            .map(|(key, id)| {
                let path = &theme.file_icons[id].path;
                (key.clone(), svg_name(path, flavor))
            })
            .collect();
        let folder = |icon: &Folder| {
            (
                svg_name(&icon.collapsed, flavor),
                svg_name(&icon.expanded, flavor),
            )
        };
        Self {
            files,
            folders: theme
                .named_directory_icons
                .iter()
                .map(|(name, art)| (name.clone(), folder(art)))
                .collect(),
            default_folder: folder(&theme.directory_icons),
        }
    }
}

fn artwork(flavor: &str) -> Vec<String> {
    let directory = Path::new(ROOT).join("icons").join(flavor);
    println!("cargo:rerun-if-changed={}", directory.display());
    let mut files: Vec<_> = fs::read_dir(&directory)
        .unwrap_or_else(|error| panic!("{}: {error}", directory.display()))
        .map(|entry| {
            let entry = entry.expect("read Catppuccin directory entry");
            let name = entry.file_name().into_string().expect("UTF-8 SVG filename");
            assert!(
                name.ends_with(".svg") && entry.file_type().expect("SVG file type").is_file(),
                "unexpected Catppuccin asset: {}",
                entry.path().display()
            );
            name
        })
        .collect();
    files.sort_unstable();
    files
}

fn main() {
    let manifest = Path::new(ROOT).join("icon_themes/catppuccin-icons.json");
    println!("cargo:rerun-if-changed={}", manifest.display());
    let pack: Pack = serde_json::from_slice(&fs::read(manifest).expect("read Catppuccin theme"))
        .expect("parse Catppuccin theme");
    let theme = |name| {
        pack.themes
            .iter()
            .find(|theme| theme.name == name)
            .expect("Catppuccin theme")
    };
    let index = Index::from_theme(theme("Catppuccin Latte"), "latte");
    assert_eq!(index, Index::from_theme(theme("Catppuccin Mocha"), "mocha"));
    let files = artwork("latte");
    assert_eq!(files, artwork("mocha"));
    let id = |name: &str| {
        files
            .binary_search_by(|file| file.as_str().cmp(name))
            .unwrap_or_else(|_| panic!("missing Catppuccin icon: {name}"))
    };

    let mut code = String::from("static DRAWINGS: &[Flavors] = &[\n");
    for file in &files {
        let latte = format!("/{ROOT}/icons/latte/{file}");
        let mocha = format!("/{ROOT}/icons/mocha/{file}");
        writeln!(code, "    Flavors {{ latte: include_str!(concat!(env!(\"CARGO_MANIFEST_DIR\"), {latte:?})), mocha: include_str!(concat!(env!(\"CARGO_MANIFEST_DIR\"), {mocha:?})) }},").unwrap();
    }
    code.push_str("];\nstatic FILES: &[(&str, usize)] = &[\n");
    for (key, file) in index.files {
        writeln!(code, "    ({key:?}, {}),", id(&file)).unwrap();
    }
    code.push_str("];\nstatic FOLDERS: &[(&str, (usize, usize))] = &[\n");
    for (name, (closed, open)) in index.folders {
        writeln!(code, "    ({name:?}, ({}, {})),", id(&closed), id(&open)).unwrap();
    }
    code.push_str("];\n");
    writeln!(code, "const DEFAULT_FILE: usize = {};", id("_file.svg")).unwrap();
    writeln!(
        code,
        "const DEFAULT_FOLDER: (usize, usize) = ({}, {});",
        id(&index.default_folder.0),
        id(&index.default_folder.1)
    )
    .unwrap();
    let output = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo OUT_DIR"));
    fs::write(output.join("catppuccin.rs"), code).expect("write Catppuccin index");
}
