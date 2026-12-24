//! Lane assignment for a newest-first, children-before-parents history window.
use octarium_api::git::GitCommit;

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct LaneRow {
    pub lane: usize,
    pub color: usize,
    pub incoming: bool,
    pub rails: Vec<(usize, usize)>,
    pub parents: Vec<(usize, usize)>,
}

/// The caller supplies only first-parent commits when linear is enabled.
pub(crate) fn compute_graph_layout(commits: &[GitCommit], linear: bool) -> Vec<LaneRow> {
    let mut lanes = Vec::<Option<(&str, usize)>>::new();
    let mut next_color = 0;
    let mut allocate = || {
        let color = next_color;
        next_color += 1;
        color
    };
    commits
        .iter()
        .enumerate()
        .map(|(index, commit)| {
            if linear {
                return LaneRow {
                    lane: 0,
                    color: 0,
                    incoming: index > 0 && commits[index - 1].parents.first() == Some(&commit.oid),
                    rails: vec![],
                    parents: (commit.parents.first().is_some_and(|parent| {
                        commits
                            .get(index + 1)
                            .is_none_or(|next| &next.oid == parent)
                    }))
                    .then_some((0, 0))
                    .into_iter()
                    .collect(),
                };
            }
            let existing = lanes
                .iter()
                .position(|slot| slot.is_some_and(|(oid, _)| oid == commit.oid));
            let lane = existing.unwrap_or_else(|| vacant(&mut lanes));
            let color = lanes[lane]
                .take()
                .map_or_else(&mut allocate, |(_, color)| color);
            let rails = lanes
                .iter()
                .enumerate()
                .filter_map(|(lane, slot)| slot.map(|(_, color)| (lane, color)))
                .collect();
            let mut parents = Vec::new();
            for (index, parent) in commit.parents.iter().enumerate() {
                let destination = lanes
                    .iter()
                    .position(|slot| slot.is_some_and(|(oid, _)| oid == parent));
                let (target, paint) = match destination {
                    Some(target) => (target, lanes[target].expect("active lane").1),
                    None => {
                        let target = if index == 0 { lane } else { vacant(&mut lanes) };
                        let paint = if index == 0 { color } else { allocate() };
                        lanes[target] = Some((parent, paint));
                        (target, paint)
                    }
                };
                if !parents.contains(&(target, paint)) {
                    parents.push((target, paint));
                }
            }
            LaneRow {
                lane,
                color,
                incoming: existing.is_some(),
                rails,
                parents,
            }
        })
        .collect()
}

fn vacant<T>(lanes: &mut Vec<Option<T>>) -> usize {
    lanes.iter().position(Option::is_none).unwrap_or_else(|| {
        let index = lanes.len();
        lanes.push(None);
        index
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn commit(oid: &str, parents: &[&str]) -> GitCommit {
        GitCommit {
            oid: oid.into(),
            parents: parents.iter().map(|p| (*p).into()).collect(),
            author: String::new(),
            committed_at: 0,
            subject: String::new(),
        }
    }

    #[test]
    fn merge_splits_then_rejoins_with_consistent_lanes() {
        let commits = [
            commit("M", &["A", "B"]),
            commit("A", &["R"]),
            commit("B", &["R"]),
            commit("R", &[]),
        ];
        let rows = compute_graph_layout(&commits, false);
        assert_eq!(rows[0].parents, [(0, 0), (1, 1)]);
        assert_eq!(rows[1].rails, [(1, 1)]);
        assert_eq!(
            (rows[2].lane, rows[2].parents.as_slice()),
            (1, &[(0, 0)][..])
        );
        assert!(rows[3].incoming);
        assert!(rows[3].parents.is_empty());
        let linear = compute_graph_layout(&commits, true);
        assert!(
            linear
                .iter()
                .all(|row| row.lane == 0 && row.rails.is_empty())
        );
        assert!(linear[1].incoming);
        assert!(
            linear[1].parents.is_empty(),
            "do not connect unrelated adjacent commits"
        );
        assert!(!linear[2].incoming);
        assert!(linear[3].incoming);
    }

    #[test]
    fn empty_and_root_have_no_artificial_edges() {
        assert!(compute_graph_layout(&[], false).is_empty());
        let rows = compute_graph_layout(&[commit("R", &[])], false);
        assert!(!rows[0].incoming);
        assert!(rows[0].parents.is_empty());
    }
}
