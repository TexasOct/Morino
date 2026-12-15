//! Bounded branch ancestry observations. Git has no branch creation history:
//! parents here are inferred from shared commit ancestry, not reflog guesses.
use std::collections::HashMap;

use octarium_api::{
    BackendError,
    git::{GitBranch, GitBranchNode, GitBranchTopology, GitCommit},
};

use super::{GitController, Operation, parse, process};

const MAX_BRANCHES: usize = 24;
const MAX_WORKTREES: usize = 64;
/// First page of each branch's linear timeline. Older pages are requested on
/// demand through a first-parent graph query.
const TIMELINE_PREVIEW: usize = 50;
const FORMAT: &str = "--format=%H%x00%P%x00%ct%x00%an%x00%s";

pub(super) fn read_commit(
    op: &Operation<'_>,
    root: &std::path::Path,
    oid: &str,
) -> Result<GitCommit, BackendError> {
    parse::log(&op.read(
        root,
        &[
            "log",
            "-1",
            "-z",
            "--no-show-signature",
            "--no-notes",
            "--no-color",
            "--no-decorate",
            "--encoding=UTF-8",
            FORMAT,
            oid,
            "--",
        ],
    )?)?
    .pop()
    .ok_or_else(parse::malformed)
}

/// The branch's first-parent history from its tip, newest first.
fn read_timeline(
    op: &Operation<'_>,
    root: &std::path::Path,
    oid: &str,
) -> Result<Vec<GitCommit>, BackendError> {
    let limit = format!("--max-count={TIMELINE_PREVIEW}");
    parse::log(&op.read(
        root,
        &[
            "log",
            "--first-parent",
            "--topo-order",
            &limit,
            "-z",
            "--no-show-signature",
            "--no-notes",
            "--no-color",
            "--no-decorate",
            "--encoding=UTF-8",
            FORMAT,
            oid,
            "--",
        ],
    )?)
}

struct BranchDraft {
    branch: GitBranch,
    tip: GitCommit,
    timeline: Vec<GitCommit>,
    ahead_baseline: u64,
    behind_baseline: u64,
}

impl GitController {
    pub(super) fn read_topology(
        &self,
        op: &Operation<'_>,
        branches: &[GitBranch],
        default_ref: Option<&str>,
    ) -> Result<GitBranchTopology, BackendError> {
        let root = &self.repository.worktree_root;
        let baseline = default_ref
            .and_then(|reference| branches.iter().find(|branch| branch.reference == reference))
            .or_else(|| {
                [
                    "refs/remotes/origin/main",
                    "refs/heads/main",
                    "refs/remotes/origin/master",
                    "refs/heads/master",
                ]
                .into_iter()
                .find_map(|name| branches.iter().find(|b| b.reference == name))
            })
            .or_else(|| branches.iter().find(|b| b.current))
            .or_else(|| branches.first());
        let Some(baseline) = baseline else {
            return Ok(GitBranchTopology {
                baseline: None,
                nodes: vec![],
                worktrees: vec![],
                limited: false,
            });
        };
        let mut ordered = vec![baseline];
        ordered.extend(
            branches
                .iter()
                .filter(|b| b.reference != baseline.reference),
        );
        let mut limited = ordered.len() > MAX_BRANCHES;
        ordered.truncate(MAX_BRANCHES);
        let counts = |a: &str, b: &str| -> Result<(u64, u64), BackendError> {
            let range = format!("{a}...{b}");
            let bytes = op.read(root, &["rev-list", "--left-right", "--count", &range, "--"])?;
            let mut fields = process::text(&bytes)?.split_ascii_whitespace();
            let mut next = || {
                fields
                    .next()
                    .and_then(|n| n.parse().ok())
                    .ok_or_else(parse::malformed)
            };
            Ok((next()?, next()?))
        };
        let mut drafts = Vec::with_capacity(ordered.len());
        for branch in ordered {
            let tip = read_commit(op, root, &branch.oid)?;
            let timeline = read_timeline(op, root, &branch.oid)?;
            let (behind_baseline, ahead_baseline) = if branch.reference == baseline.reference {
                (0, 0)
            } else {
                counts(&baseline.oid, &branch.oid)?
            };
            drafts.push(BranchDraft {
                branch: branch.clone(),
                tip,
                timeline,
                ahead_baseline,
                behind_baseline,
            });
        }
        let base_index = 0usize;
        let by_tip: HashMap<&str, Vec<usize>> = {
            let mut index = HashMap::<&str, Vec<usize>>::new();
            for (position, draft) in drafts.iter().enumerate() {
                index
                    .entry(draft.tip.oid.as_str())
                    .or_default()
                    .push(position);
            }
            index
        };
        let merge_base = |other: &str, branch: &str| -> Result<Option<String>, BackendError> {
            let output = op.run(
                root,
                &process::arguments(&["merge-base", other, branch]),
                &[],
            )?;
            if output.code == Some(1) && output.stdout.is_empty() && output.stderr.is_empty() {
                return Ok(None);
            }
            Ok(Some(process::text(&output.success()?)?.trim().to_owned()))
        };
        let mut parents: Vec<Option<String>> = vec![None; drafts.len()];
        let mut bases: Vec<Option<GitCommit>> = vec![None; drafts.len()];
        let mut divergence: Vec<(Option<u64>, Option<u64>)> =
            vec![(Some(0), Some(0)); drafts.len()];
        for index in 1..drafts.len() {
            let branch = drafts[index].branch.clone();
            let mut parent = None;
            let mut base = None;
            // The nearest branch tip on this branch's first-parent timeline is
            // its direct derivation parent. This handles nested branches
            // without a quadratic merge-base scan.
            'timeline: for commit in &drafts[index].timeline {
                let Some(candidates) = by_tip.get(commit.oid.as_str()) else {
                    continue;
                };
                let mut eligible: Vec<usize> = candidates
                    .iter()
                    .copied()
                    .filter(|&candidate| {
                        if candidate == index {
                            return false;
                        }
                        // Two refs at the same commit are aliases, not a
                        // parent/child pair, unless the other is the baseline.
                        if candidate != base_index && drafts[candidate].branch.oid == branch.oid {
                            return false;
                        }
                        true
                    })
                    .collect();
                eligible.sort_by_key(|&candidate| {
                    (
                        drafts[candidate].branch.remote,
                        drafts[candidate].branch.reference.clone(),
                    )
                });
                if let Some(&candidate) = eligible.first() {
                    parent = Some(candidate);
                    base = Some(commit.clone());
                    break 'timeline;
                }
            }
            if parent.is_none() {
                // Otherwise the branch forked inside the baseline history (or
                // is merged into it). Find that merge base, then check nearby
                // branches whose fork point may be more recent.
                if let Some(mut current_base) = merge_base(&baseline.oid, &branch.oid)? {
                    let mut current_parent = base_index;
                    let mut candidates: Vec<usize> = (1..drafts.len())
                        .filter(|&candidate| {
                            candidate != index && drafts[candidate].branch.oid != branch.oid
                        })
                        .collect();
                    candidates.sort_by_key(|&candidate| {
                        (
                            drafts[candidate]
                                .ahead_baseline
                                .abs_diff(drafts[index].ahead_baseline),
                            drafts[candidate].ahead_baseline,
                            drafts[candidate].branch.remote,
                            drafts[candidate].branch.reference.clone(),
                        )
                    });
                    candidates.truncate(4);
                    for candidate in candidates {
                        let Some(candidate_base) =
                            merge_base(&drafts[candidate].branch.oid, &branch.oid)?
                        else {
                            continue;
                        };
                        // The candidate descends from this branch; it cannot be
                        // its parent.
                        if candidate_base == branch.oid {
                            continue;
                        }
                        if candidate_base == current_base {
                            continue;
                        }
                        if !self.is_ancestor(op, &current_base, &candidate_base)? {
                            continue;
                        }
                        current_base = candidate_base;
                        current_parent = candidate;
                    }
                    parent = Some(current_parent);
                    base = Some(read_commit(op, root, &current_base)?);
                }
            }
            if let Some(parent_index) = parent {
                parents[index] = Some(drafts[parent_index].branch.reference.clone());
                bases[index] = base;
                let (behind, ahead) = if parent_index == base_index {
                    (drafts[index].behind_baseline, drafts[index].ahead_baseline)
                } else {
                    counts(&drafts[parent_index].branch.oid, &branch.oid)?
                };
                divergence[index] = (Some(ahead), Some(behind));
            } else {
                divergence[index] = (None, None);
            }
        }
        let mut nodes = Vec::with_capacity(drafts.len());
        for (index, draft) in drafts.into_iter().enumerate() {
            let (ahead, behind) = divergence[index];
            nodes.push(GitBranchNode {
                branch: draft.branch,
                tip: draft.tip,
                parent: parents[index].take(),
                base: bases[index].take(),
                ahead,
                behind,
                commits: draft.timeline,
            });
        }
        let mut worktrees = super::read_worktrees(op, &self.repository)?;
        limited |= worktrees.len() > MAX_WORKTREES;
        worktrees.truncate(MAX_WORKTREES);
        Ok(GitBranchTopology {
            baseline: Some(baseline.reference.clone()),
            nodes,
            worktrees,
            limited,
        })
    }

    pub(super) fn is_ancestor(
        &self,
        op: &Operation<'_>,
        base: &str,
        tip: &str,
    ) -> Result<bool, BackendError> {
        let output = op.run(
            &self.repository.worktree_root,
            &process::arguments(&["merge-base", "--is-ancestor", base, tip]),
            &[],
        )?;
        if output.code == Some(1) && output.stderr.is_empty() {
            return Ok(false);
        }
        output.success()?;
        Ok(true)
    }
}
