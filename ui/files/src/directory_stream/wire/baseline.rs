//! Validate the wire changes before applying them to a same-token directory base.
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Component, Path, PathBuf},
};

use octarium_wire::files::{
    MAX_FILES_DELTA_BASE_BYTES, WireDirectoryChange, WireFileFailure, WireFileNode,
    file_delta_weight,
};

type Entries = Result<Vec<WireFileNode>, WireFileFailure>;

#[derive(Default)]
pub(super) struct Baselines(BTreeMap<PathBuf, BTreeMap<String, WireFileNode>>);

impl Baselines {
    pub(super) fn retain(&mut self, mut current: impl FnMut(&Path) -> bool) {
        self.0.retain(|path, _| current(path));
    }

    pub(super) fn apply(
        &mut self,
        path: &Path,
        change: WireDirectoryChange,
    ) -> Result<Entries, String> {
        let other_weight: usize = self
            .0
            .iter()
            .filter(|(dir, _)| dir.as_path() != path)
            .flat_map(|(_, nodes)| nodes.values())
            .map(file_delta_weight)
            .sum();
        let budget = MAX_FILES_DELTA_BASE_BYTES.saturating_sub(other_weight);
        match change {
            WireDirectoryChange::Snapshot {
                entries,
                delta_base,
            } => {
                if let Ok(nodes) = &entries {
                    validate_nodes(path, nodes)?;
                    if delta_base {
                        if nodes.iter().map(file_delta_weight).sum::<usize>() > budget {
                            return Err("Files directory baseline exceeds its budget".into());
                        }
                        self.0.insert(
                            path.into(),
                            nodes
                                .iter()
                                .map(|node| (node.path.as_str().into(), node.clone()))
                                .collect(),
                        );
                        return Ok(entries);
                    }
                } else if delta_base {
                    return Err("Files error snapshot cannot seed a delta baseline".into());
                }
                self.0.remove(path);
                Ok(entries)
            }
            WireDirectoryChange::Delta { upserts, removes } => {
                let base = self
                    .0
                    .get_mut(path)
                    .ok_or("Files delta arrived without a directory baseline")?;
                let keys = validate_nodes(path, &upserts)?;
                let mut removed = BTreeSet::new();
                for key in &removes {
                    let key = key.as_str();
                    if !base.contains_key(key) || keys.contains(key) || !removed.insert(key) {
                        return Err(
                            "Files delta contains an unknown, duplicate or conflicting removal"
                                .into(),
                        );
                    }
                }
                let weight: usize = base
                    .iter()
                    .filter(|(key, _)| {
                        !removed.contains(key.as_str()) && !keys.contains(key.as_str())
                    })
                    .map(|(_, node)| file_delta_weight(node))
                    .chain(upserts.iter().map(file_delta_weight))
                    .sum();
                if weight > budget {
                    return Err("Files directory delta exceeds its baseline budget".into());
                }
                for key in removed {
                    base.remove(key);
                }
                for node in upserts {
                    base.insert(node.path.as_str().into(), node);
                }
                let mut entries = base.values().cloned().collect::<Vec<_>>();
                // Match the initial daemon listing order so an update does not
                // reorder untouched entries in the tree's reconciliation input.
                entries.sort_by_cached_key(|node| {
                    (
                        !node.is_directory,
                        node.name.to_lowercase(),
                        node.name.clone(),
                    )
                });
                Ok(Ok(entries))
            }
        }
    }
}

fn validate_nodes<'a>(
    parent: &Path,
    nodes: &'a [WireFileNode],
) -> Result<BTreeSet<&'a str>, String> {
    let mut keys = BTreeSet::new();
    for node in nodes {
        let path = node.path.as_path();
        if path.parent() != Some(parent)
            || !path
                .components()
                .all(|part| matches!(part, Component::Normal(_)))
            || path.file_name().and_then(|name| name.to_str()) != Some(node.name.as_str())
            || parent.join(&node.name).as_os_str() != path.as_os_str()
            || !keys.insert(node.path.as_str())
        {
            return Err("Files update contains an invalid or duplicate child path".into());
        }
    }
    Ok(keys)
}

#[cfg(test)]
mod tests {
    use octarium_wire::ids::WirePath;

    use super::*;

    fn node(path: &str) -> WireFileNode {
        let path = WirePath::new(path).unwrap();
        WireFileNode {
            name: path.as_path().file_name().unwrap().to_str().unwrap().into(),
            path,
            is_directory: false,
            is_symlink: false,
            size: Some(1),
            modified: None,
        }
    }

    #[test]
    fn deltas_require_a_current_snapshot_and_preserve_unmodified_siblings() {
        let dir = Path::new("src");
        let mut bases = Baselines::default();
        let original = node("src/old");
        let sibling = node("src/sibling");
        let renamed = node("src/renamed");
        let delta = WireDirectoryChange::Delta {
            upserts: vec![renamed.clone()],
            removes: vec![original.path.clone()],
        };
        assert!(bases.apply(dir, delta.clone()).is_err());
        let seed = WireDirectoryChange::Snapshot {
            entries: Ok(vec![original, sibling.clone()]),
            delta_base: true,
        };
        assert!(bases.apply(dir, seed).unwrap().is_ok());
        assert_eq!(
            bases.apply(dir, delta.clone()).unwrap().unwrap(),
            vec![renamed.clone(), sibling]
        );
        assert!(
            bases
                .apply(
                    dir,
                    WireDirectoryChange::Snapshot {
                        entries: Ok(vec![renamed]),
                        delta_base: false,
                    }
                )
                .unwrap()
                .is_ok()
        );
        assert!(bases.apply(dir, delta).is_err());
    }

    #[test]
    fn invalid_delta_does_not_partially_change_the_baseline() {
        let dir = Path::new("src");
        let mut bases = Baselines::default();
        let old = node("src/old");
        let new = node("src/new");
        assert!(
            bases
                .apply(
                    dir,
                    WireDirectoryChange::Snapshot {
                        entries: Ok(vec![old.clone()]),
                        delta_base: true,
                    }
                )
                .unwrap()
                .is_ok()
        );
        for invalid in [
            WireDirectoryChange::Delta {
                upserts: vec![node("elsewhere/new")],
                removes: vec![old.path.clone()],
            },
            WireDirectoryChange::Delta {
                upserts: vec![new.clone(), new.clone()],
                removes: vec![old.path.clone()],
            },
            WireDirectoryChange::Delta {
                upserts: vec![old.clone()],
                removes: vec![old.path.clone()],
            },
            WireDirectoryChange::Delta {
                upserts: vec![new.clone()],
                removes: vec![new.path.clone()],
            },
        ] {
            assert!(bases.apply(dir, invalid).is_err());
        }
        assert_eq!(
            bases
                .apply(
                    dir,
                    WireDirectoryChange::Delta {
                        upserts: vec![new.clone()],
                        removes: vec![old.path],
                    }
                )
                .unwrap()
                .unwrap(),
            vec![new]
        );
    }
}
