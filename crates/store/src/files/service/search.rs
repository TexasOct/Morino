//! Bounded, `.gitignore`-aware fuzzy workspace file search for composer `@` lookup.
//!
//! Traversal stays strictly inside the verified workspace root, never descends
//! through symlinks, and enforces entry/depth/time caps so large repositories
//! remain responsive without starting any agent runtime.

use std::{
    collections::VecDeque,
    fs,
    path::{Path, PathBuf},
    rc::Rc,
    time::{Duration, Instant},
};

use octarium_api::files::{
    MAX_WORKSPACE_FILE_SEARCH_LIMIT, MAX_WORKSPACE_FILE_SEARCH_QUERY_BYTES, WorkspaceFileMatch,
};
use octarium_domain::workspace::WorkspaceFileId;

use super::{WorkspaceError, WorkspaceService};

const MAX_DEPTH: usize = 16;
const MAX_VISITED_ENTRIES: usize = 12_000;
const MAX_SEARCH_DURATION: Duration = Duration::from_millis(250);
const MAX_GITIGNORE_BYTES: u64 = 128 * 1024;
const MAX_GITIGNORE_RULES_PER_FILE: usize = 512;

/// Always skipped regardless of `.gitignore`.
const ALWAYS_SKIPPED_NAMES: &[&str] = &[".git", ".hg", ".svn", ".DS_Store"];
/// Heavy build/dependency directories skipped by default unless explicitly queried.
const DEFAULT_NOISE_DIRS: &[&str] = &[
    "node_modules",
    "target",
    ".next",
    ".nuxt",
    "dist",
    "build",
    "__pycache__",
    ".venv",
    ".turbo",
    ".cache",
];

#[derive(Clone, Debug)]
struct IgnoreRule {
    negated: bool,
    dir_only: bool,
    anchored: bool,
    pattern: String,
    base_prefix: String,
}

#[derive(Clone, Debug, Default)]
struct IgnoreScope {
    parent: Option<Rc<IgnoreScope>>,
    rules: Vec<IgnoreRule>,
}

impl IgnoreScope {
    fn from_file(path: &Path, base_prefix: &str, parent: Option<Rc<IgnoreScope>>) -> Rc<Self> {
        let rules = load_gitignore_rules(path, base_prefix);
        if rules.is_empty() {
            return parent.unwrap_or_else(|| Rc::new(Self::default()));
        }
        Rc::new(Self { parent, rules })
    }

    fn is_ignored(&self, rel_path: &str, name: &str, is_dir: bool) -> bool {
        // Evaluate outer scopes first, then inner scopes; last matching rule wins.
        let mut chain = Vec::new();
        let mut cursor = Some(self);
        while let Some(scope) = cursor {
            chain.push(scope);
            cursor = scope.parent.as_deref();
        }
        let mut ignored = false;
        for scope in chain.into_iter().rev() {
            for rule in &scope.rules {
                if rule.matches(rel_path, name, is_dir) {
                    ignored = !rule.negated;
                }
            }
        }
        ignored
    }
}

impl IgnoreRule {
    fn parse(raw_line: &str, base_prefix: &str) -> Option<Self> {
        let trimmed = raw_line.trim_end_matches(['\r', '\n']);
        let line = trimmed.trim_start();
        if line.is_empty() || line.starts_with('#') {
            return None;
        }
        let (negated, rest) = match line.strip_prefix('!') {
            Some(stripped) => (true, stripped),
            None => (false, line),
        };
        let rest = rest.strip_prefix("\\#").map_or(rest, |s| s);
        let rest = rest.trim_end();
        if rest.is_empty() {
            return None;
        }
        let (dir_only, rest) = match rest.strip_suffix('/') {
            Some(stripped) => (true, stripped),
            None => (false, rest),
        };
        let (leading_slash, rest) = match rest.strip_prefix('/') {
            Some(stripped) => (true, stripped),
            None => (false, rest),
        };
        if rest.is_empty() {
            return None;
        }
        let anchored = leading_slash || rest.contains('/');
        Some(Self {
            negated,
            dir_only,
            anchored,
            pattern: rest.to_owned(),
            base_prefix: base_prefix.to_owned(),
        })
    }

    fn matches(&self, rel_path: &str, name: &str, is_dir: bool) -> bool {
        if self.dir_only && !is_dir {
            return false;
        }
        let local_rel = if self.base_prefix.is_empty() {
            rel_path
        } else if let Some(rest) = rel_path.strip_prefix(&self.base_prefix) {
            rest.strip_prefix('/').unwrap_or(rest)
        } else {
            return false;
        };
        if self.anchored {
            glob_match(&self.pattern, local_rel)
        } else if self.pattern.contains("**") {
            glob_match(&self.pattern, local_rel)
        } else {
            glob_match(&self.pattern, name)
        }
    }
}

fn load_gitignore_rules(path: &Path, base_prefix: &str) -> Vec<IgnoreRule> {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return Vec::new();
    };
    if !meta.file_type().is_file() || meta.len() > MAX_GITIGNORE_BYTES {
        return Vec::new();
    }
    let Ok(content) = fs::read_to_string(path) else {
        return Vec::new();
    };
    content
        .lines()
        .filter_map(|line| IgnoreRule::parse(line, base_prefix))
        .take(MAX_GITIGNORE_RULES_PER_FILE)
        .collect()
}

/// Non-backtracking iterative DP glob matcher supporting `*`, `?`, and `**`.
fn glob_match(pattern: &str, text: &str) -> bool {
    let pat: Vec<char> = pattern.chars().collect();
    let txt: Vec<char> = text.chars().collect();
    let m = pat.len();
    let n = txt.len();
    if m > 256 || n > 1024 {
        return false;
    }
    let mut dp = vec![false; n + 1];
    let mut next = vec![false; n + 1];
    dp[0] = true;

    let mut i = 0;
    while i < m {
        next.fill(false);
        if pat[i] == '*' && i + 1 < m && pat[i + 1] == '*' {
            // Consume consecutive `*`s as a single `**` matching any chars including `/`.
            while i + 1 < m && pat[i + 1] == '*' {
                i += 1;
            }
            // Handle `**/` matching zero or more path segments.
            let trailing_slash = i + 1 < m && pat[i + 1] == '/';
            if trailing_slash {
                i += 1;
                let mut reachable = false;
                for j in 0..=n {
                    if dp[j] {
                        reachable = true;
                        next[j] = true;
                    }
                    if reachable && j > 0 && txt[j - 1] == '/' {
                        next[j] = true;
                    }
                }
            } else {
                let mut seen = false;
                for j in 0..=n {
                    seen |= dp[j];
                    next[j] = seen;
                }
            }
        } else if pat[i] == '*' {
            // Single `*` matches zero or more non-`/` characters.
            let mut active = false;
            for j in 0..=n {
                if j > 0 && txt[j - 1] == '/' {
                    active = false;
                }
                if dp[j] {
                    active = true;
                }
                next[j] = active;
            }
        } else if pat[i] == '?' {
            for j in 0..n {
                if dp[j] && txt[j] != '/' {
                    next[j + 1] = true;
                }
            }
        } else {
            let expected = pat[i];
            for j in 0..n {
                if dp[j] && txt[j] == expected {
                    next[j + 1] = true;
                }
            }
        }
        std::mem::swap(&mut dp, &mut next);
        i += 1;
    }
    dp[n]
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
struct MatchScore {
    /// Lower is better (0 = exact filename, 6 = fuzzy subsequence).
    tier: u8,
    /// Prefer regular files over directories at equal match quality.
    is_dir: bool,
    /// Penalty inside the tier (earlier index / tighter span / more boundary hits).
    sub_penalty: u32,
    depth: usize,
    path_len: usize,
}

fn normalize_query(raw: &str) -> String {
    let trimmed = raw.trim();
    let bounded = if trimmed.len() > MAX_WORKSPACE_FILE_SEARCH_QUERY_BYTES {
        let mut end = MAX_WORKSPACE_FILE_SEARCH_QUERY_BYTES;
        while end > 0 && !trimmed.is_char_boundary(end) {
            end -= 1;
        }
        &trimmed[..end]
    } else {
        trimmed
    };
    let replaced = bounded.replace('\\', "/");
    let stripped = replaced.trim_start_matches("./").trim_start_matches('/');
    stripped.to_ascii_lowercase()
}

fn query_explicitly_names(query_lower: &str, name: &str) -> bool {
    let target = name.to_ascii_lowercase();
    !query_lower.is_empty()
        && query_lower.split('/').any(|seg| {
            !seg.is_empty() && (seg == target || target.starts_with(seg) && seg.len() >= 3)
        })
}

fn score_match(query_lower: &str, rel_path: &str, name: &str, is_dir: bool) -> Option<MatchScore> {
    let depth = rel_path.bytes().filter(|&b| b == b'/').count();
    let path_len = rel_path.len();
    if query_lower.is_empty() {
        return Some(MatchScore {
            tier: 0,
            is_dir,
            sub_penalty: 0,
            depth,
            path_len,
        });
    }
    let name_lower = name.to_ascii_lowercase();
    let path_lower = rel_path.to_ascii_lowercase();

    if name_lower == query_lower {
        return Some(MatchScore {
            tier: 0,
            is_dir,
            sub_penalty: 0,
            depth,
            path_len,
        });
    }
    if name_lower.starts_with(query_lower) {
        return Some(MatchScore {
            tier: 1,
            is_dir,
            sub_penalty: (name_lower.len().saturating_sub(query_lower.len())) as u32,
            depth,
            path_len,
        });
    }
    if path_lower.starts_with(query_lower) {
        return Some(MatchScore {
            tier: 2,
            is_dir,
            sub_penalty: 0,
            depth,
            path_len,
        });
    }
    if let Some(pos) = segment_prefix_pos(&path_lower, query_lower) {
        return Some(MatchScore {
            tier: 3,
            is_dir,
            sub_penalty: pos as u32,
            depth,
            path_len,
        });
    }
    if let Some(pos) = name_lower.find(query_lower) {
        return Some(MatchScore {
            tier: 4,
            is_dir,
            sub_penalty: pos as u32,
            depth,
            path_len,
        });
    }
    if let Some(pos) = path_lower.find(query_lower) {
        return Some(MatchScore {
            tier: 5,
            is_dir,
            sub_penalty: pos as u32,
            depth,
            path_len,
        });
    }
    let fuzzy_penalty = fuzzy_subsequence_penalty(query_lower, &path_lower)?;
    Some(MatchScore {
        tier: 6,
        is_dir,
        sub_penalty: fuzzy_penalty,
        depth,
        path_len,
    })
}

fn segment_prefix_pos(path_lower: &str, query_lower: &str) -> Option<usize> {
    let mut offset = 0;
    for segment in path_lower.split('/') {
        if segment.starts_with(query_lower) {
            return Some(offset);
        }
        offset += segment.len() + 1;
    }
    None
}

fn fuzzy_subsequence_penalty(query_lower: &str, path_lower: &str) -> Option<u32> {
    let q_bytes = query_lower.as_bytes();
    let p_bytes = path_lower.as_bytes();
    let mut qi = 0usize;
    let mut prev_match: Option<usize> = None;
    let mut gaps: u32 = 0;
    let mut non_boundary_hits: u32 = 0;
    for (pi, &byte) in p_bytes.iter().enumerate() {
        if qi < q_bytes.len() && byte == q_bytes[qi] {
            if let Some(prev) = prev_match {
                let gap = pi.saturating_sub(prev + 1);
                gaps = gaps.saturating_add(gap as u32);
            } else {
                gaps = gaps.saturating_add((pi.min(255)) as u32);
            }
            let at_boundary =
                pi == 0 || matches!(p_bytes[pi - 1], b'/' | b'_' | b'-' | b'.' | b' ');
            if !at_boundary && prev_match != Some(pi.saturating_sub(1)) {
                non_boundary_hits = non_boundary_hits.saturating_add(1);
            }
            prev_match = Some(pi);
            qi += 1;
            if qi == q_bytes.len() {
                break;
            }
        }
    }
    (qi == q_bytes.len()).then_some(gaps.saturating_mul(2).saturating_add(non_boundary_hits * 4))
}

impl WorkspaceService {
    /// Bounded, `.gitignore`-aware fuzzy search across workspace files.
    pub fn search_files(
        &self,
        raw_query: &str,
        limit: usize,
    ) -> Result<Vec<WorkspaceFileMatch>, WorkspaceError> {
        let limit = limit.clamp(1, MAX_WORKSPACE_FILE_SEARCH_LIMIT as usize);
        let query_lower = normalize_query(raw_query);

        // Verify workspace root integrity before walking.
        #[cfg(unix)]
        {
            let (dir, handle) = self.verified_read_handle(Path::new(""), true, || {})?;
            self.revalidate_read_handle(Path::new(""), &dir, &handle)?;
        }
        #[cfg(not(unix))]
        {
            let path = self.resolve_existing(Path::new(""))?;
            let meta = fs::metadata(&path).map_err(super::map_io_error)?;
            self.portable_validate_read_path(Path::new(""), &path, &meta)?;
        }

        let root = self.root();
        let exclude_scope =
            IgnoreScope::from_file(&root.join(".git").join("info").join("exclude"), "", None);
        let root_scope = IgnoreScope::from_file(&root.join(".gitignore"), "", Some(exclude_scope));

        let started = Instant::now();
        let mut queue: VecDeque<(PathBuf, String, usize, Rc<IgnoreScope>)> = VecDeque::new();
        queue.push_back((root.to_path_buf(), String::new(), 0, root_scope));

        let mut visited: usize = 0;
        let mut candidates: Vec<(MatchScore, WorkspaceFileMatch)> = Vec::new();

        while let Some((abs_dir, rel_dir, depth, scope)) = queue.pop_front() {
            if visited >= MAX_VISITED_ENTRIES || started.elapsed() >= MAX_SEARCH_DURATION {
                break;
            }
            let Ok(read_dir) = fs::read_dir(&abs_dir) else {
                continue;
            };
            let mut entries: Vec<(String, PathBuf, fs::FileType)> = Vec::new();
            for entry in read_dir.flatten() {
                let Ok(file_type) = entry.file_type() else {
                    continue;
                };
                let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                    continue;
                };
                entries.push((name, entry.path(), file_type));
            }
            entries.sort_by(|a, b| a.0.cmp(&b.0));

            for (name, abs_path, file_type) in entries {
                visited += 1;
                if visited > MAX_VISITED_ENTRIES || started.elapsed() >= MAX_SEARCH_DURATION {
                    break;
                }
                if ALWAYS_SKIPPED_NAMES.contains(&name.as_str()) {
                    continue;
                }
                // Never follow symlinks during recursive search to prevent cycles or escapes.
                if file_type.is_symlink() {
                    continue;
                }
                let is_dir = file_type.is_dir();
                let is_file = file_type.is_file();
                if !is_dir && !is_file {
                    continue;
                }
                if is_dir
                    && DEFAULT_NOISE_DIRS.contains(&name.as_str())
                    && !query_explicitly_names(&query_lower, &name)
                {
                    continue;
                }
                let rel_path = if rel_dir.is_empty() {
                    name.clone()
                } else {
                    format!("{rel_dir}/{name}")
                };
                if WorkspaceFileId::new(&rel_path).is_err() {
                    continue;
                }
                if scope.is_ignored(&rel_path, &name, is_dir) {
                    continue;
                }

                // Score files always; score directories only when query is non-empty
                // so bare `@` leads with concrete files.
                if (is_file || !query_lower.is_empty())
                    && let Some(score) = score_match(&query_lower, &rel_path, &name, is_dir)
                {
                    candidates.push((
                        score,
                        WorkspaceFileMatch {
                            relative_path: rel_path.clone(),
                            name: name.clone(),
                            is_directory: is_dir,
                        },
                    ));
                }

                if is_dir && depth + 1 < MAX_DEPTH {
                    let child_scope = IgnoreScope::from_file(
                        &abs_path.join(".gitignore"),
                        &rel_path,
                        Some(Rc::clone(&scope)),
                    );
                    queue.push_back((abs_path, rel_path, depth + 1, child_scope));
                }
            }
        }

        candidates.sort_by(|(sa, ma), (sb, mb)| {
            sa.cmp(sb)
                .then_with(|| ma.relative_path.cmp(&mb.relative_path))
        });
        candidates.truncate(limit);
        Ok(candidates.into_iter().map(|(_, item)| item).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn respects_gitignore_negation_and_nested_rules_and_skips_symlinks() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path();
        fs::write(root.join(".gitignore"), "*.log\nignored_dir/\n!keep.log\n").unwrap();
        fs::write(root.join("README.md"), "readme").unwrap();
        fs::write(root.join("debug.log"), "ignored").unwrap();
        fs::write(root.join("keep.log"), "kept").unwrap();
        fs::create_dir_all(root.join("ignored_dir")).unwrap();
        fs::write(root.join("ignored_dir/secret.txt"), "nope").unwrap();
        fs::create_dir_all(root.join("src/nested")).unwrap();
        fs::write(root.join("src/.gitignore"), "generated.rs\n").unwrap();
        fs::write(root.join("src/main.rs"), "fn main() {}").unwrap();
        fs::write(root.join("src/generated.rs"), "gen").unwrap();
        fs::write(root.join("src/nested/helper.rs"), "pub fn help() {}").unwrap();

        #[cfg(unix)]
        {
            let outside = tempfile::tempdir().expect("outside");
            fs::write(outside.path().join("escape.txt"), "secret").unwrap();
            std::os::unix::fs::symlink(outside.path(), root.join("link_out")).unwrap();
            std::os::unix::fs::symlink(
                outside.path().join("escape.txt"),
                root.join("link_file.txt"),
            )
            .unwrap();
        }

        let service = WorkspaceService::new(root).expect("service");
        let all = service.search_files("", 50).expect("search all");
        let paths: Vec<&str> = all.iter().map(|m| m.relative_path.as_str()).collect();
        assert!(paths.contains(&"README.md"));
        assert!(paths.contains(&"keep.log"));
        assert!(paths.contains(&"src/main.rs"));
        assert!(paths.contains(&"src/nested/helper.rs"));
        assert!(!paths.contains(&"debug.log"));
        assert!(!paths.contains(&"ignored_dir/secret.txt"));
        assert!(!paths.contains(&"src/generated.rs"));
        assert!(
            !paths
                .iter()
                .any(|p| p.contains("escape") || p.contains("link_"))
        );

        let fuzzy = service.search_files("nhlp", 10).expect("fuzzy");
        assert_eq!(
            fuzzy.first().map(|m| m.relative_path.as_str()),
            Some("src/nested/helper.rs")
        );

        let exact = service.search_files("main.rs", 10).expect("exact");
        assert_eq!(
            exact.first().map(|m| m.relative_path.as_str()),
            Some("src/main.rs")
        );
    }

    #[test]
    fn glob_matcher_handles_double_star_and_single_star() {
        assert!(glob_match("*.rs", "main.rs"));
        assert!(!glob_match("*.rs", "src/main.rs"));
        assert!(glob_match("**/*.rs", "main.rs"));
        assert!(glob_match("**/*.rs", "src/nested/main.rs"));
        assert!(glob_match("src/**/helper.rs", "src/helper.rs"));
        assert!(glob_match("src/**/helper.rs", "src/a/b/helper.rs"));
        assert!(!glob_match("src/**/helper.rs", "other/helper.rs"));
    }
}
