//! Shared Catppuccin file and folder SVG icon lookup for Files and Git views.
use nsh_core::element::{ImageSrc, dark};

#[derive(Clone, Copy)]
struct Flavors {
    latte: &'static str,
    mocha: &'static str,
}

include!(concat!(env!("OUT_DIR"), "/catppuccin.rs"));

fn lookup<T: Copy>(entries: &[(&str, T)], key: &str) -> Option<T> {
    entries
        .binary_search_by_key(&key, |&(name, _)| name)
        .ok()
        .map(|index| entries[index].1)
}

/// Default fallback Catppuccin icon index for unknown files.
pub const DEFAULT_FILE_ID: usize = DEFAULT_FILE;

/// Look up the Catppuccin icon index for a file name: exact name, longest suffix, then stem.
pub fn file_id(name: &str) -> usize {
    std::iter::once(name)
        .chain(name.match_indices('.').map(|(dot, _)| &name[dot + 1..]))
        .find_map(|key| lookup(FILES, key))
        .or_else(|| {
            name.split_once('.')
                .and_then(|(stem, _)| lookup(FILES, stem))
        })
        .unwrap_or(DEFAULT_FILE)
}

/// Look up the Catppuccin icon index for a directory name and expansion state.
pub fn folder_id(name: &str, expanded: bool) -> usize {
    let (closed, open) = lookup(FOLDERS, name).unwrap_or(DEFAULT_FOLDER);
    if expanded { open } else { closed }
}

/// Return raw SVG markup for a pre-resolved Catppuccin icon index in light or dark flavor.
pub fn markup_by_id(id: usize, dark_appearance: bool) -> &'static str {
    let Flavors { latte, mocha } = DRAWINGS[id];
    if dark_appearance { mocha } else { latte }
}

/// Return raw SVG markup for a file name in light (`false`) or dark (`true`) flavor.
pub fn file_markup(name: &str, dark_appearance: bool) -> &'static str {
    markup_by_id(file_id(name), dark_appearance)
}

/// Return raw SVG markup for a folder name and expansion state in light/dark flavor.
pub fn folder_markup(name: &str, expanded: bool, dark_appearance: bool) -> &'static str {
    markup_by_id(folder_id(name, expanded), dark_appearance)
}

/// Return an `ImageSrc` for a file name using the active appearance.
pub fn file_source(name: &str) -> ImageSrc {
    ImageSrc::svg_markup(file_markup(name, dark()))
}

/// Return an `ImageSrc` for a directory name and expansion state using the active appearance.
pub fn folder_source(name: &str, expanded: bool) -> ImageSrc {
    ImageSrc::svg_markup(folder_markup(name, expanded, dark()))
}
