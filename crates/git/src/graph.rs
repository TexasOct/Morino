//! Read-only history traversal on immutable, daemon-resolved branch tips.
use octarium_api::{
    error::{BackendError, ErrorCode},
    git::{
        GitBranch, GitCommit, GitGraphCursor, GitGraphPage, GitGraphQuery, GitIdentity,
        GitObservation, GitTag,
    },
};

use super::{GitCancellation, GitController, Operation, parse, process, read_branches};

const MAX_PAGE: u32 = 200;
const SEARCH_BATCH: u32 = 200;
const SEARCH_BATCHES: u32 = 5;
const MAX_SEARCH_BYTES: usize = 256;

impl GitController {
    pub fn graph(
        &self,
        query: &GitGraphQuery,
        cancel: &GitCancellation,
    ) -> Result<GitObservation<GitGraphPage>, BackendError> {
        self.observe_with(cancel, |op| {
            if !(1..=MAX_PAGE).contains(&query.limit)
                || query
                    .filter
                    .search
                    .as_ref()
                    .is_some_and(|s| s.len() > MAX_SEARCH_BYTES)
            {
                return Err(BackendError::new(
                    ErrorCode::InvalidInput,
                    "invalid Git graph page size or search length",
                ));
            }
            let mut branches = read_branches(op, &self.repository)?;
            let default_ref = branches
                .iter()
                .find(|branch| branch.reference == "refs/remotes/origin/HEAD")
                .and_then(|branch| branch.symbolic_target.clone());
            branches.retain(|branch| branch.symbolic_target.is_none());
            if query.topology {
                let topology = self.read_topology(op, &branches, default_ref.as_deref())?;
                return Ok(GitGraphPage {
                    branches,
                    commits: Vec::new(),
                    next: None,
                    topology: Some(topology),
                    tags: Vec::new(),
                    authors: Vec::new(),
                });
            }
            let tags = self.read_tags(op)?;
            let tips = self.graph_tips(op, query, &branches, &tags)?;
            let offset = match &query.cursor {
                None => 0,
                Some(cursor) if cursor.filter == query.filter && cursor.tips == tips => {
                    cursor.offset
                }
                Some(_) => {
                    return Err(BackendError::new(
                        ErrorCode::Rejected,
                        "Git graph changed; reload its first page",
                    ));
                }
            };
            let (commits, next) = if tips.is_empty() {
                (vec![], None)
            } else {
                self.walk_graph(op, query, &tips, offset)?
            };
            let authors = self.read_authors(op, &tips)?;
            Ok(GitGraphPage {
                branches,
                commits,
                topology: None,
                next: next.map(|offset| GitGraphCursor {
                    filter: query.filter.clone(),
                    tips,
                    offset,
                }),
                tags,
                authors,
            })
        })
    }

    fn read_tags(&self, op: &Operation<'_>) -> Result<Vec<GitTag>, BackendError> {
        let bytes = op
            .run(
                &self.repository.worktree_root,
                &process::arguments(&[
                    "for-each-ref",
                    "--format=%(refname)%00%(objecttype)%00%(objectname)%00%(*objecttype)%00%(*objectname)",
                    "refs/tags",
                ]),
                &[],
            )?
            .success()?;
        let mut tags = Vec::new();
        for line in bytes
            .split(|byte| *byte == b'\n')
            .filter(|line| !line.is_empty())
        {
            if tags.len() >= 200 {
                break;
            }
            let fields = line.split(|byte| *byte == 0).collect::<Vec<_>>();
            if fields.len() != 5 {
                return Err(parse::malformed());
            }
            let reference = process::text(fields[0])?.to_owned();
            let object_type = process::text(fields[1])?;
            let object = process::text(fields[2])?;
            let peeled_type = process::text(fields[3])?;
            let peeled = process::text(fields[4])?;
            let valid_oid = |oid: &str| {
                matches!(oid.len(), 40 | 64) && oid.bytes().all(|byte| byte.is_ascii_hexdigit())
            };
            let (annotated, target) = match object_type {
                "tag" => (
                    true,
                    (peeled_type == "commit" && valid_oid(peeled)).then(|| peeled.to_owned()),
                ),
                "commit" => (false, valid_oid(object).then(|| object.to_owned())),
                _ => (false, None),
            };
            tags.push(GitTag {
                reference,
                target,
                annotated,
            });
        }
        Ok(tags)
    }

    fn read_authors(
        &self,
        op: &Operation<'_>,
        tips: &[String],
    ) -> Result<Vec<GitIdentity>, BackendError> {
        if tips.is_empty() {
            return Ok(Vec::new());
        }
        let input = tips.join("\n") + "\n";
        let bytes = match op.run(
            &self.repository.worktree_root,
            &process::arguments(&["log", "-n", "200", "--format=%an%x00%ae", "--stdin"]),
            input.as_bytes(),
        ) {
            Ok(output) if output.code == Some(0) => output.stdout,
            _ => return Ok(Vec::new()),
        };
        let mut authors: Vec<GitIdentity> = Vec::new();
        for line in bytes
            .split(|byte| *byte == b'\n')
            .filter(|line| !line.is_empty())
        {
            let fields = line.split(|byte| *byte == 0).collect::<Vec<_>>();
            if fields.len() != 2 {
                continue;
            }
            let (Ok(name), Ok(email)) = (process::text(fields[0]), process::text(fields[1])) else {
                continue;
            };
            if name.is_empty() || email.is_empty() {
                continue;
            }
            let identity = GitIdentity {
                name: name.to_owned(),
                email: email.to_owned(),
            };
            if authors.len() >= 100 {
                break;
            }
            if !authors.contains(&identity) {
                authors.push(identity);
            }
        }
        Ok(authors)
    }

    fn graph_tips(
        &self,
        op: &Operation<'_>,
        query: &GitGraphQuery,
        branches: &[GitBranch],
        tags: &[GitTag],
    ) -> Result<Vec<String>, BackendError> {
        if query.filter.branch.is_some() || query.filter.tag.is_some() {
            let mut tips: Option<Vec<String>> = None;
            if let Some(branch) = &query.filter.branch {
                let oid = branches
                    .iter()
                    .find(|b| &b.reference == branch)
                    .map(|b| b.oid.clone())
                    .ok_or_else(|| {
                        BackendError::new(ErrorCode::InvalidInput, "Git branch no longer exists")
                    })?;
                tips = Some(vec![oid]);
            }
            if let Some(tag) = &query.filter.tag {
                let oid = tags
                    .iter()
                    .find(|entry| &entry.reference == tag)
                    .and_then(|tag| tag.target.clone())
                    .ok_or_else(|| {
                        BackendError::new(
                            ErrorCode::InvalidInput,
                            "Git tag no longer exists or does not point to a commit",
                        )
                    })?;
                tips = Some(match tips {
                    Some(mut existing) => {
                        existing.retain(|value| value == &oid);
                        existing
                    }
                    None => vec![oid],
                });
            }
            return Ok(tips.unwrap_or_default());
        }
        let output = op.run(
            &self.repository.worktree_root,
            &process::arguments(&["rev-parse", "--verify", "--quiet", "HEAD^{commit}"]),
            &[],
        )?;
        let mut tips = branches.iter().map(|b| b.oid.clone()).collect::<Vec<_>>();
        if output.code != Some(1) || !output.stderr.is_empty() {
            let bytes = output.success()?;
            let oid = process::text(&bytes)?.trim();
            if !matches!(oid.len(), 40 | 64) || !oid.bytes().all(|c| c.is_ascii_hexdigit()) {
                return Err(parse::malformed());
            }
            tips.push(oid.to_owned());
        }
        tips.sort_unstable();
        tips.dedup();
        Ok(tips)
    }

    fn walk_graph(
        &self,
        op: &Operation<'_>,
        query: &GitGraphQuery,
        tips: &[String],
        mut offset: u32,
    ) -> Result<(Vec<GitCommit>, Option<u32>), BackendError> {
        let search = query
            .filter
            .search
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_lowercase);
        let author = query.filter.author.as_ref();
        let (batch, batches) = if search.is_some() || author.is_some() {
            (SEARCH_BATCH, SEARCH_BATCHES)
        } else {
            (query.limit + 1, 1)
        };
        let mut commits = Vec::new();
        // Send only daemon-resolved OIDs over stdin, not user revision syntax
        // and not thousands of command-line arguments for larger repositories.
        let input = tips.join("\n") + "\n";
        for _ in 0..batches {
            let skip = format!("--skip={offset}");
            let count = format!("--max-count={batch}");
            let format = if search.is_some() || author.is_some() {
                "--format=%H%x00%P%x00%ct%x00%an%x00%s%x00%ae%x00%B"
            } else {
                "--format=%H%x00%P%x00%ct%x00%an%x00%s"
            };
            let mut args = vec!["log", "--topo-order", "-z", &skip, &count, format];
            if query.filter.first_parent {
                args.push("--first-parent");
            }
            let mut command_args = process::arguments(&args);
            if let Some(since) = query.filter.since {
                command_args.push(format!("--since=@{since}").into());
            }
            if let Some(until) = query.filter.until
                && until > i64::MIN
            {
                command_args.push(format!("--until=@{}", until - 1).into());
            }
            command_args.push("--stdin".into());
            command_args.push("--".into());
            if let Some(path) = &query.filter.path {
                let native = process::native_path(path.as_bytes())?;
                #[cfg(unix)]
                let native = {
                    use std::os::unix::ffi::OsStringExt;
                    if query.filter.path_directory {
                        std::ffi::OsString::from_vec(
                            [native.as_os_str().as_encoded_bytes(), b"/"].concat(),
                        )
                    } else {
                        native.into_os_string()
                    }
                };
                #[cfg(not(unix))]
                let native = {
                    let _ = query.filter.path_directory;
                    native.into_os_string()
                };
                command_args.push(native);
            }
            let bytes = op
                .run(
                    &self.repository.worktree_root,
                    &command_args,
                    input.as_bytes(),
                )?
                .success()?;
            let rows = parse::graph_log(&bytes, search.as_deref(), author)?;
            let complete = rows.len() < batch as usize;
            for row in rows {
                if let Some(commit) = row {
                    if commits.len() == query.limit as usize {
                        return Ok((commits, Some(offset)));
                    }
                    commits.push(commit);
                }
                offset = offset.checked_add(1).ok_or_else(parse::malformed)?;
            }
            if complete {
                return Ok((commits, None));
            }
        }
        Ok((commits, Some(offset)))
    }
}
