#!/usr/bin/env python3
"""Unified test planner, linter, and runner for the Morino workspace.

Single machine-readable config: `tests/harness.toml`.
Zero third-party dependencies (stdlib Python 3.9+).

Subcommands:
    lint                    Validate harness.toml against Cargo metadata, suites, and docs
    list [--json]           List registered surfaces, targets, and full profiles
    plan [options]          Compute the minimal sufficient verification plan (fail-closed)
    explain <path>          Explain how a single path maps to surfaces and targets
    run [options]           Execute a plan or explicit profile in L0->L4 order
    full [profile]          List or execute an explicit full-gate profile
"""

from __future__ import annotations

import argparse
import fnmatch
import functools
import json
import os
import platform as py_platform
import re
import shutil
import subprocess
import sys
import time
from pathlib import Path
from typing import Any, Dict, Iterable, List, Optional, Sequence, Set, Tuple

ROOT = Path(__file__).resolve().parents[1]
DEFAULT_CONFIG = ROOT / "tests" / "harness.toml"
LAYER_ORDER = {"L0": 0, "L1": 1, "L2": 2, "L3": 3, "L4": 4}
ALLOWED_RUNNERS = frozenset(
    {
        "agent_text_audit",
        "sync_tsx_aliases",
        "sync_client_plugins",
        "harness_lint",
        "architecture",
        "check_macos_hosts",
        "rustqual",
        "cargo_fmt_check",
        "cargo_check_workspace",
        "cargo_clippy_workspace",
        "cargo_nextest_lib",
        "cargo_nextest_bin",
        "cargo_nextest_test",
        "cargo_test_target",
        "cargo_test_workspace_all",
        "cargo_doc_test",
        "service_suite",
        "service_all",
        "node_test",
        "python_unittest",
        "tsx_tsc",
        "nsh_test_compound",
        "nsh_check_compound",
        "gpui_probe",
        "ios_sim",
        "manual_note",
    }
)
COMPOUND_RUNNERS = frozenset({"nsh_test_compound", "nsh_check_compound"})
FULL_ONLY_RUNNERS = frozenset(
    {
        "cargo_check_workspace",
        "cargo_clippy_workspace",
        "cargo_test_workspace_all",
        "service_all",
    }
)
ID_RE = re.compile(r"^(?:L[0-4]|full)/[a-z0-9-]+/[A-Za-z0-9_.-]+$")
DOC_RULE_HINT_TOKENS = (".md", ".mdx", "README.md", "docs/", ".agents/", ".cursor/", ".claude/", "AGENTS.md", "CLAUDE.md", "DESIGN.md", "GLOSSARY.md")


# ---------------------------------------------------------------------------
# Minimal strict stdlib TOML loader (Python 3.9+ compatible)
# ---------------------------------------------------------------------------

def _strip_toml_comment(line: str) -> str:
    in_string = False
    quote_char = ""
    escaped = False
    for index, ch in enumerate(line):
        if in_string:
            if escaped:
                escaped = False
            elif quote_char == '"' and ch == "\\":
                escaped = True
            elif ch == quote_char:
                in_string = False
        else:
            if ch in ('"', "'"):
                in_string = True
                quote_char = ch
            elif ch == "#":
                return line[:index]
    return line


def _parse_toml_string(token: str) -> str:
    if token.startswith('"') and token.endswith('"') and len(token) >= 2:
        inner = token[1:-1]
        out: List[str] = []
        i = 0
        while i < len(inner):
            ch = inner[i]
            if ch == "\\" and i + 1 < len(inner):
                nxt = inner[i + 1]
                escapes = {"n": "\n", "t": "\t", "r": "\r", '"': '"', "\\": "\\"}
                if nxt in escapes:
                    out.append(escapes[nxt])
                else:
                    raise ValueError(f"unsupported TOML escape \\{nxt}")
                i += 2
            else:
                out.append(ch)
                i += 1
        return "".join(out)
    if token.startswith("'") and token.endswith("'") and len(token) >= 2:
        return token[1:-1]
    raise ValueError(f"invalid TOML string: {token!r}")


def _split_toml_array(raw: str) -> List[str]:
    items: List[str] = []
    buf: List[str] = []
    in_string = False
    quote_char = ""
    escaped = False
    depth = 0
    for ch in raw:
        if in_string:
            buf.append(ch)
            if escaped:
                escaped = False
            elif quote_char == '"' and ch == "\\":
                escaped = True
            elif ch == quote_char:
                in_string = False
        else:
            if ch in ('"', "'"):
                in_string = True
                quote_char = ch
                buf.append(ch)
            elif ch == "[":
                depth += 1
                buf.append(ch)
            elif ch == "]":
                depth -= 1
                buf.append(ch)
            elif ch == "," and depth == 0:
                piece = "".join(buf).strip()
                if piece:
                    items.append(piece)
                buf = []
            else:
                buf.append(ch)
    if in_string or depth != 0:
        raise ValueError(f"unterminated TOML array: {raw!r}")
    piece = "".join(buf).strip()
    if piece:
        items.append(piece)
    return items


def _parse_toml_value(raw: str) -> Any:
    value = raw.strip()
    if value == "true":
        return True
    if value == "false":
        return False
    if re.fullmatch(r"-?\d+", value):
        return int(value)
    if value.startswith(('"', "'")):
        return _parse_toml_string(value)
    if value.startswith("[") and value.endswith("]"):
        return [_parse_toml_value(item) for item in _split_toml_array(value[1:-1])]
    raise ValueError(f"unsupported TOML value: {raw!r}")


def _bracket_delta(text: str) -> int:
    in_string = False
    quote_char = ""
    escaped = False
    delta = 0
    for ch in text:
        if in_string:
            if escaped:
                escaped = False
            elif quote_char == '"' and ch == "\\":
                escaped = True
            elif ch == quote_char:
                in_string = False
        else:
            if ch in ('"', "'"):
                in_string = True
                quote_char = ch
            elif ch == "[":
                delta += 1
            elif ch == "]":
                delta -= 1
    return delta


def _split_key_path(header: str) -> List[str]:
    parts: List[str] = []
    buf: List[str] = []
    in_string = False
    quote_char = ""
    for ch in header:
        if in_string:
            buf.append(ch)
            if ch == quote_char:
                in_string = False
        elif ch in ('"', "'"):
            in_string = True
            quote_char = ch
            buf.append(ch)
        elif ch == ".":
            parts.append("".join(buf).strip())
            buf = []
        else:
            buf.append(ch)
    parts.append("".join(buf).strip())
    result: List[str] = []
    for part in parts:
        if not part:
            raise ValueError(f"invalid TOML header: {header!r}")
        if part.startswith(('"', "'")):
            result.append(_parse_toml_string(part))
        else:
            result.append(part)
    return result


def _parse_toml_subset(text: str) -> Dict[str, Any]:
    root: Dict[str, Any] = {}
    current: Dict[str, Any] = root
    lines = text.splitlines()
    idx = 0
    while idx < len(lines):
        line_no = idx + 1
        cleaned = _strip_toml_comment(lines[idx]).strip()
        idx += 1
        if not cleaned:
            continue
        if cleaned.startswith("[[") and cleaned.endswith("]]"):
            keys = _split_key_path(cleaned[2:-2].strip())
            node: Dict[str, Any] = root
            for key in keys[:-1]:
                nxt = node.setdefault(key, {})
                if isinstance(nxt, list):
                    node = nxt[-1]
                else:
                    node = nxt
            leaf_key = keys[-1]
            arr = node.setdefault(leaf_key, [])
            if not isinstance(arr, list):
                raise ValueError(f"line {line_no}: {leaf_key!r} is not an array of tables")
            entry: Dict[str, Any] = {}
            arr.append(entry)
            current = entry
            continue
        if cleaned.startswith("[") and cleaned.endswith("]"):
            keys = _split_key_path(cleaned[1:-1].strip())
            node = root
            for key in keys:
                nxt = node.setdefault(key, {})
                if not isinstance(nxt, dict):
                    raise ValueError(f"line {line_no}: {key!r} is not a table")
                node = nxt
            current = node
            continue
        if "=" not in cleaned:
            raise ValueError(f"line {line_no}: expected key = value, got {cleaned!r}")
        key, raw_val = cleaned.split("=", 1)
        key = key.strip()
        if key.startswith(('"', "'")):
            key = _parse_toml_string(key)
        val_text = raw_val.strip()
        delta = _bracket_delta(val_text)
        while delta > 0 and idx < len(lines):
            nxt_line = _strip_toml_comment(lines[idx]).strip()
            idx += 1
            if nxt_line:
                val_text = f"{val_text} {nxt_line}"
                delta += _bracket_delta(nxt_line)
        if delta != 0:
            raise ValueError(f"line {line_no}: unbalanced brackets in {key!r}")
        if key in current:
            raise ValueError(f"line {line_no}: duplicate key {key!r}")
        current[key] = _parse_toml_value(val_text)
    return root


def load_config(path: Path = DEFAULT_CONFIG) -> Dict[str, Any]:
    raw = path.read_text(encoding="utf-8")
    try:
        import tomllib  # type: ignore[import-not-found]
    except ImportError:
        return _parse_toml_subset(raw)
    return tomllib.loads(raw)


# ---------------------------------------------------------------------------
# Tooling & platform probes
# ---------------------------------------------------------------------------

def current_platform() -> str:
    system = py_platform.system().lower()
    if system == "darwin":
        return "macos"
    if system == "linux":
        return "linux"
    if system == "windows":
        return "windows"
    return system


def _search_paths() -> str:
    extras = [
        str(Path.home() / ".cargo" / "bin"),
        str(Path.home() / ".local" / "bin"),
        str(Path.home() / ".nsh" / "bin"),
        "/opt/homebrew/bin",
        "/usr/local/bin",
    ]
    current = os.environ.get("PATH", "")
    parts = [p for p in current.split(os.pathsep) if p]
    for extra in extras:
        if extra not in parts and Path(extra).is_dir():
            parts.append(extra)
    return os.pathsep.join(parts)


def find_tool(name: str) -> Optional[str]:
    if name == "python3":
        return sys.executable
    if name == "node" and os.environ.get("MORINO_NODE_PATH"):
        cand = os.environ["MORINO_NODE_PATH"]
        if Path(cand).is_file() and os.access(cand, os.X_OK):
            return cand
    if name == "tsc":
        return find_standalone_tsc()
    return shutil.which(name, path=_search_paths())


def find_standalone_tsc() -> Optional[str]:
    env_tsc = os.environ.get("NSH_TSC")
    if env_tsc and Path(env_tsc).is_file() and os.access(env_tsc, os.X_OK):
        return env_tsc
    found = shutil.which("tsc", path=_search_paths())
    if found:
        return found
    # NSH caches TypeScript 7 native binary without modifying PATH.
    cache_roots = [
        Path.home() / "Library" / "Caches" / "nsh",
        Path.home() / ".cache" / "nsh",
    ]
    for root in cache_roots:
        if not root.is_dir():
            continue
        candidates = sorted(root.glob("typescript-*/package/lib/tsc"), reverse=True)
        for cand in candidates:
            if cand.is_file() and os.access(cand, os.X_OK):
                return str(cand)
    return None


def tool_env() -> Dict[str, str]:
    env = os.environ.copy()
    env["PATH"] = _search_paths()
    node = find_tool("node")
    if node and not env.get("MORINO_NODE_PATH"):
        env["MORINO_NODE_PATH"] = node
    return env


# ---------------------------------------------------------------------------
# Path normalization & glob matching
# ---------------------------------------------------------------------------

def normalize_path(raw: str) -> str:
    value = raw.replace("\\", "/").strip()
    while value.startswith("./"):
        value = value[2:]
    return value.rstrip("/")


@functools.lru_cache(maxsize=512)
def _compile_glob(pattern: str) -> re.Pattern[str]:
    norm_pat = normalize_path(pattern)
    # Convert glob to regex carefully so `*` stays within one segment and `**` spans segments.
    regex_parts: List[str] = ["^"]
    i = 0
    while i < len(norm_pat):
        if norm_pat.startswith("**/", i):
            regex_parts.append("(?:.*/)?")
            i += 3
        elif norm_pat.startswith("**", i):
            regex_parts.append(".*")
            i += 2
        elif norm_pat[i] == "*":
            regex_parts.append("[^/]*")
            i += 1
        elif norm_pat[i] == "?":
            regex_parts.append("[^/]")
            i += 1
        else:
            regex_parts.append(re.escape(norm_pat[i]))
            i += 1
    regex_parts.append("$")
    return re.compile("".join(regex_parts))


def glob_matches(path: str, pattern: str) -> bool:
    """Match repo-relative POSIX path against a glob supporting `**` and `*`."""
    norm_path = normalize_path(path)
    norm_pat = normalize_path(pattern)
    if norm_pat.endswith("/**"):
        prefix = norm_pat[:-3]
        if norm_path == prefix or norm_path.startswith(prefix + "/"):
            return True
    return _compile_glob(norm_pat).match(norm_path) is not None


def is_ignored_path(path: str, meta: Dict[str, Any]) -> bool:
    norm = normalize_path(path)
    for prefix in meta.get("ignored_prefixes", []):
        if prefix.endswith("/"):
            if norm.startswith(prefix) or norm == prefix[:-1] or f"/{prefix}" in f"/{norm}":
                return True
        elif norm == prefix:
            return True
    return False


def is_doc_only_path(path: str, meta: Dict[str, Any]) -> bool:
    return any(glob_matches(path, pat) for pat in meta.get("doc_only_globs", []))


def rule_matches_docs(rule: Dict[str, Any]) -> bool:
    return any(
        any(tok in glob for tok in DOC_RULE_HINT_TOKENS)
        for glob in rule.get("globs", [])
    )


def matches_any_id(target_id: str, patterns: Sequence[str]) -> bool:
    return any(fnmatch.fnmatchcase(target_id, pat) for pat in patterns)


# ---------------------------------------------------------------------------
# Command construction (whitelisted builders only; no free shell strings)
# ---------------------------------------------------------------------------

def build_command(target: Dict[str, Any], root: Path = ROOT) -> Tuple[Optional[List[str]], Path, Optional[str]]:
    """Return (argv, cwd, unavailable_reason) for a target."""
    runner = target["runner"]
    cwd = root / target["cwd"] if target.get("cwd") else root
    cargo = find_tool("cargo") or "cargo"
    python = find_tool("python3") or sys.executable

    if runner == "manual_note":
        return None, cwd, target.get("description", "manual verification required")

    if runner == "agent_text_audit":
        return [python, "scripts/agent_text_audit.py", "check"], root, None

    if runner == "sync_tsx_aliases":
        return [python, "scripts/sync_tsx_aliases.py", "--check"], root, None

    if runner == "sync_client_plugins":
        return [python, "scripts/sync_client_plugins.py", "--check"], root, None

    if runner == "harness_lint":
        return [python, "scripts/test_harness.py", "lint"], root, None

    if runner == "architecture":
        return [
            cargo, "test", "-p", target.get("package", "morino-service-tests"),
            "--test", target.get("target", "architecture"), "--locked", "--offline",
        ], root, None

    if runner == "check_macos_hosts":
        return [python, "scripts/check_macos_client_hosts.py"], root, None

    if runner == "rustqual":
        rq = find_tool("rustqual")
        if not rq:
            return None, root, "missing tool: rustqual"
        return [
            rq, ".", "--no-fail", "--compare", "rustqual-baseline.json",
            "--fail-on-regression", "--fail-on-warnings",
        ], root, None

    if runner == "cargo_fmt_check":
        return [cargo, "fmt", "--all", "--", "--check"], root, None

    if runner == "cargo_check_workspace":
        return [cargo, "check", "--workspace", "--all-targets", "--locked", "--offline"], root, None

    if runner == "cargo_clippy_workspace":
        return [
            cargo, "clippy", "--workspace", "--all-targets", "--all-features",
            "--locked", "--offline", "--", "-D", "warnings",
        ], root, None

    if runner == "cargo_nextest_lib":
        cmd = [cargo, "nextest", "run", "-p", target["package"], "--lib", "--locked", "--offline"]
        if target.get("all_features"):
            cmd.append("--all-features")
        elif target.get("features"):
            cmd.extend(["--features", ",".join(target["features"])])
        if target.get("serial"):
            cmd.extend(["-j", "1"])
        return cmd, root, None

    if runner == "cargo_nextest_bin":
        cmd = [
            cargo, "nextest", "run", "-p", target["package"],
            "--bin", target["target"], "--locked", "--offline",
        ]
        if target.get("serial"):
            cmd.extend(["-j", "1"])
        return cmd, root, None

    if runner == "cargo_nextest_test":
        cmd = [
            cargo, "nextest", "run", "-p", target["package"],
            "--test", target["target"], "--locked", "--offline",
        ]
        if target.get("features"):
            cmd.extend(["--features", ",".join(target["features"])])
        if target.get("serial"):
            cmd.extend(["-j", "1"])
        return cmd, root, None

    if runner == "cargo_test_target":
        cmd = [cargo, "test", "-p", target["package"], "--test", target["target"], "--locked", "--offline"]
        if target.get("no_default_features"):
            cmd.append("--no-default-features")
        if target.get("features"):
            cmd.extend(["--features", ",".join(target["features"])])
        if target.get("serial"):
            cmd.extend(["--", "--test-threads=1"])
        return cmd, root, None

    if runner == "cargo_doc_test":
        return [cargo, "test", "-p", target["package"], "--doc", "--locked", "--offline"], root, None

    if runner == "cargo_test_workspace_all":
        return [
            python, "scripts/test_client_daemon.py", "--",
            cargo, "test", "--workspace", "--all-targets", "--locked", "--offline",
            "--", "--test-threads=1",
        ], root, None

    if runner == "service_suite":
        return [
            python, "scripts/test_client_daemon.py", "--",
            cargo, "nextest", "run", "-p", "morino-service-tests",
            "--test", target["target"], "--locked", "--offline",
        ], root, None

    if runner == "service_all":
        return [
            python, "scripts/test_client_daemon.py", "--",
            cargo, "nextest", "run", "-p", "morino-service-tests",
            "--locked", "--offline",
        ], root, None

    if runner == "node_test":
        node = find_tool("node")
        if not node:
            return None, root, "missing tool: node (set MORINO_NODE_PATH or install node)"
        return [node, "--test", *target["paths"]], root, None

    if runner == "python_unittest":
        return [
            python, "-B", "-m", "unittest", "discover",
            "-s", target["cwd"], "-p", target["pattern"], "-v",
        ], root, None

    if runner == "tsx_tsc":
        tsc = find_standalone_tsc()
        if not tsc:
            return None, root, (
                "standalone tsc/tsgo not found (set NSH_TSC or run `nsh check` once to populate cache); "
                "not falling back to compound `nsh check`"
            )
        return [tsc, "--noEmit", "-p", target["tsconfig"]], root, None

    if runner == "nsh_test_compound":
        nsh = find_tool("nsh")
        if not nsh:
            return None, cwd, "missing tool: nsh"
        cmd = [nsh, "test", "--offline"]
        if target.get("paths"):
            cmd.extend(target["paths"])
        return cmd, cwd, None

    if runner == "nsh_check_compound":
        nsh = find_tool("nsh")
        if not nsh:
            return None, cwd, "missing tool: nsh"
        return [nsh, "check", "--offline"], cwd, None

    if runner == "gpui_probe":
        return [
            cargo, "test", "-p", target.get("package", "morino-client"),
            "--no-default-features", "--features", "gpui-probes",
            "--locked", "--offline", "--test", target["target"],
        ], root, None

    if runner == "ios_sim":
        return [python, "scripts/test_ios_sim.py"], root, None

    raise ValueError(f"unsupported runner: {runner}")


def target_skip_reason(
    target: Dict[str, Any],
    host_platform: str,
    include_manual: bool = False,
) -> Optional[str]:
    req_platform = target.get("platform")
    if req_platform and req_platform != "any" and req_platform != host_platform:
        return f"requires platform {req_platform} (current: {host_platform})"
    if target.get("manual") and not include_manual:
        return f"manual/L4 target ({target.get('description', 'explicit run only')})"
    for tool in target.get("requires_tools", []):
        if find_tool(tool) is None:
            return f"missing required tool: {tool}"
    if target.get("runner") in ("cargo_nextest_lib", "cargo_nextest_bin", "cargo_nextest_test", "service_suite", "service_all"):
        if find_tool("cargo-nextest") is None:
            return "missing required tool: cargo-nextest"
    argv, _, unavail = build_command(target)
    if argv is None:
        return unavail or "unavailable"
    return None


def target_sort_key(target: Dict[str, Any]) -> Tuple[int, str]:
    return (LAYER_ORDER.get(target.get("layer", "L4"), 99), target["id"])


# ---------------------------------------------------------------------------
# Git changed-path discovery
# ---------------------------------------------------------------------------

def git_changed_paths(base: Optional[str] = None, staged: bool = False, root: Path = ROOT) -> List[str]:
    paths: Set[str] = set()
    if staged:
        out = subprocess.check_output(
            ["git", "diff", "--name-only", "--cached", "--diff-filter=ACMRTUXBD"],
            cwd=root,
            text=True,
        )
        paths.update(line.strip() for line in out.splitlines() if line.strip())
    elif base:
        out = subprocess.check_output(
            ["git", "diff", "--name-only", f"{base}...HEAD"],
            cwd=root,
            text=True,
        )
        paths.update(line.strip() for line in out.splitlines() if line.strip())
    else:
        for cmd in (
            ["git", "diff", "--name-only", "HEAD"],
            ["git", "ls-files", "--others", "--exclude-standard"],
        ):
            out = subprocess.check_output(cmd, cwd=root, text=True)
            paths.update(line.strip() for line in out.splitlines() if line.strip())
    return sorted(normalize_path(p) for p in paths if p.strip())


# ---------------------------------------------------------------------------
# Planner
# ---------------------------------------------------------------------------

def compute_plan(
    config: Dict[str, Any],
    paths: Sequence[str],
    host_platform: Optional[str] = None,
    include_manual: bool = False,
) -> Dict[str, Any]:
    host_platform = host_platform or current_platform()
    meta = config.get("meta", {})
    surfaces_cfg = config.get("surfaces", {})
    targets_by_id = {t["id"]: t for t in config.get("targets", [])}
    rules = config.get("rules", [])

    matched_surfaces: Set[str] = set()
    selected_reasons: Dict[str, Set[str]] = {}
    manual_ids: Set[str] = set()
    escalations: List[str] = []
    seen_escalations: Set[str] = set()
    unclassified: List[str] = []
    path_details: List[Dict[str, Any]] = []

    def add_escalation(msg: str) -> None:
        if msg not in seen_escalations:
            seen_escalations.add(msg)
            escalations.append(msg)

    for raw_path in paths:
        norm = normalize_path(raw_path)
        if not norm or is_ignored_path(norm, meta):
            continue
        doc_only = is_doc_only_path(norm, meta)
        matched_rules: List[Dict[str, Any]] = []
        for rule in rules:
            if doc_only and not rule_matches_docs(rule):
                continue
            if any(glob_matches(norm, glob) for glob in rule.get("globs", [])):
                matched_rules.append(rule)
        if not matched_rules:
            unclassified.append(norm)
            path_details.append(
                {
                    "path": norm,
                    "doc_only": doc_only,
                    "rules": [],
                    "surfaces": [],
                    "targets": [],
                    "manual": [],
                }
            )
            continue
        p_surfaces: Set[str] = set()
        p_targets: Set[str] = set()
        p_manual: Set[str] = set()
        for rule in matched_rules:
            rname = rule["name"]
            for s in rule.get("surfaces", []):
                matched_surfaces.add(s)
                p_surfaces.add(s)
            for tid in rule.get("targets", []):
                target = targets_by_id.get(tid)
                if not target:
                    raise ValueError(f"rule {rname!r} references unknown target {tid!r}")
                if target.get("full_only"):
                    raise ValueError(f"rule {rname!r} must not select full-only target {tid!r}")
                if target.get("manual") and not include_manual:
                    manual_ids.add(tid)
                    p_manual.add(tid)
                else:
                    selected_reasons.setdefault(tid, set()).add(f"{norm} (rule: {rname})")
                    p_targets.add(tid)
            for mid in rule.get("manual", []):
                manual_ids.add(mid)
                p_manual.add(mid)
            for esc in rule.get("escalate", []):
                add_escalation(esc)
        path_details.append(
            {
                "path": norm,
                "doc_only": doc_only,
                "rules": [r["name"] for r in matched_rules],
                "surfaces": sorted(p_surfaces),
                "targets": sorted(p_targets),
                "manual": sorted(p_manual),
            }
        )

    for sname in sorted(matched_surfaces):
        scfg = surfaces_cfg.get(sname, {})
        for tid in scfg.get("default_targets", []):
            selected_reasons.setdefault(tid, set()).add(f"surface default: {sname}")
        for esc in scfg.get("escalate", []):
            add_escalation(esc)

    # Order deterministically L0 -> L1 -> L2 -> L3 -> L4.
    ordered_ids = sorted(selected_reasons.keys(), key=lambda tid: target_sort_key(targets_by_id[tid]))

    planned: List[Dict[str, Any]] = []
    skipped: List[Dict[str, Any]] = []
    for tid in ordered_ids:
        target = targets_by_id[tid]
        argv, cwd, _ = build_command(target)
        reason = target_skip_reason(target, host_platform, include_manual=include_manual)
        entry = {
            "id": tid,
            "layer": target["layer"],
            "surface": target["surface"],
            "runner": target["runner"],
            "command": argv,
            "cwd": cwd.relative_to(ROOT).as_posix() if cwd != ROOT else ".",
            "serial": bool(target.get("serial", False)),
            "wrapper": target.get("wrapper"),
            "compound": bool(target.get("compound", False)),
            "reasons": sorted(selected_reasons[tid]),
        }
        if reason is not None:
            entry["skip_reason"] = reason
            skipped.append(entry)
        else:
            planned.append(entry)

    manual_required = []
    for mid in sorted(manual_ids, key=lambda x: target_sort_key(targets_by_id[x])):
        t = targets_by_id[mid]
        argv, cwd, _ = build_command(t)
        manual_required.append(
            {
                "id": mid,
                "layer": t["layer"],
                "surface": t["surface"],
                "runner": t["runner"],
                "command": argv,
                "cwd": cwd.relative_to(ROOT).as_posix() if cwd != ROOT else ".",
                "description": t.get("description", ""),
            }
        )

    return {
        "schema_version": config.get("schema_version", 1),
        "platform": host_platform,
        "paths": [normalize_path(p) for p in paths if normalize_path(p) and not is_ignored_path(p, meta)],
        "surfaces": sorted(matched_surfaces),
        "targets": planned,
        "skipped": skipped,
        "manual_required": manual_required,
        "escalations": escalations,
        "unclassified": sorted(unclassified),
        "path_details": path_details,
    }


def compute_profile_plan(
    config: Dict[str, Any],
    profile_name: str,
    host_platform: Optional[str] = None,
) -> Dict[str, Any]:
    host_platform = host_platform or current_platform()
    profiles = config.get("profiles", {})
    if profile_name not in profiles:
        known = ", ".join(sorted(profiles))
        raise ValueError(f"unknown full profile {profile_name!r} (available: {known})")
    targets_by_id = {t["id"]: t for t in config.get("targets", [])}
    profile = profiles[profile_name]
    planned: List[Dict[str, Any]] = []
    skipped: List[Dict[str, Any]] = []
    for tid in profile.get("targets", []):
        target = targets_by_id[tid]
        argv, cwd, _ = build_command(target)
        reason = target_skip_reason(target, host_platform, include_manual=True)
        entry = {
            "id": tid,
            "layer": target["layer"],
            "surface": target["surface"],
            "runner": target["runner"],
            "command": argv,
            "cwd": cwd.relative_to(ROOT).as_posix() if cwd != ROOT else ".",
            "serial": bool(target.get("serial", False)),
            "wrapper": target.get("wrapper"),
            "compound": bool(target.get("compound", False)),
            "reasons": [f"profile: {profile_name}"],
        }
        if reason is not None:
            entry["skip_reason"] = reason
            skipped.append(entry)
        else:
            planned.append(entry)
    return {
        "schema_version": config.get("schema_version", 1),
        "platform": host_platform,
        "profile": profile_name,
        "description": profile.get("description", ""),
        "surfaces": sorted({e["surface"] for e in planned + skipped}),
        "targets": planned,
        "skipped": skipped,
        "manual_required": [],
        "escalations": [],
        "unclassified": [],
        "path_details": [],
    }


# ---------------------------------------------------------------------------
# Linter
# ---------------------------------------------------------------------------

def load_cargo_metadata(root: Path = ROOT) -> Dict[str, Any]:
    cargo = find_tool("cargo") or "cargo"
    out = subprocess.check_output(
        [cargo, "metadata", "--no-deps", "--format-version", "1", "--offline"],
        cwd=root,
        env=tool_env(),
        text=True,
    )
    return json.loads(out)


def lint_config(config: Dict[str, Any], root: Path = ROOT, check_cargo: bool = True) -> List[str]:
    errors: List[str] = []
    surfaces = config.get("surfaces", {})
    targets = config.get("targets", [])
    rules = config.get("rules", [])
    profiles = config.get("profiles", {})

    if config.get("schema_version") != 1:
        errors.append(f"unexpected schema_version: {config.get('schema_version')!r}")

    targets_by_id: Dict[str, Dict[str, Any]] = {}
    for target in targets:
        tid = target.get("id", "")
        if not ID_RE.match(tid):
            errors.append(f"invalid target id format: {tid!r}")
        if tid in targets_by_id:
            errors.append(f"duplicate target id: {tid!r}")
        targets_by_id[tid] = target

        if target.get("layer") not in LAYER_ORDER:
            errors.append(f"{tid}: invalid layer {target.get('layer')!r}")
        if target.get("surface") not in surfaces:
            errors.append(f"{tid}: unknown surface {target.get('surface')!r}")
        runner = target.get("runner")
        if runner not in ALLOWED_RUNNERS:
            errors.append(f"{tid}: runner {runner!r} is not in whitelist")
        if "command" in target or "shell" in target:
            errors.append(f"{tid}: free shell/command strings are forbidden")
        if runner in COMPOUND_RUNNERS and not target.get("compound"):
            errors.append(f"{tid}: compound runner {runner!r} must set compound = true")
        if runner in FULL_ONLY_RUNNERS and not target.get("full_only"):
            errors.append(f"{tid}: aggregate runner {runner!r} must set full_only = true")
        if runner == "service_suite" and not target.get("target"):
            errors.append(f"{tid}: service_suite must name a single --test suite target")
        if runner == "node_test":
            for rel in target.get("paths", []):
                if not (root / rel).is_file():
                    errors.append(f"{tid}: missing node test file {rel}")

    # Validate surface default_targets and never constraints.
    for sname, scfg in surfaces.items():
        never = scfg.get("never", [])
        for tid in scfg.get("default_targets", []):
            if tid not in targets_by_id:
                errors.append(f"surface {sname}: unknown default target {tid!r}")
                continue
            target = targets_by_id[tid]
            if target.get("full_only"):
                errors.append(f"surface {sname}: default target {tid!r} cannot be full_only")
            if target.get("compound"):
                errors.append(f"surface {sname}: default target {tid!r} cannot be a compound runner")
            if matches_any_id(tid, never):
                errors.append(f"surface {sname}: default target {tid!r} violates never={never}")

    # Validate rules.
    seen_rules: Set[str] = set()
    for rule in rules:
        rname = rule.get("name", "<unnamed>")
        if rname in seen_rules:
            errors.append(f"duplicate rule name: {rname!r}")
        seen_rules.add(rname)
        if not rule.get("globs"):
            errors.append(f"rule {rname!r}: empty globs")
        rule_surfaces = rule.get("surfaces", [])
        if not rule_surfaces:
            errors.append(f"rule {rname!r}: empty surfaces")
        for sname in rule_surfaces:
            if sname not in surfaces:
                errors.append(f"rule {rname!r}: unknown surface {sname!r}")
        for field in ("targets", "manual"):
            for tid in rule.get(field, []):
                if tid not in targets_by_id:
                    errors.append(f"rule {rname!r}: unknown {field} target {tid!r}")
                    continue
                target = targets_by_id[tid]
                if field == "targets":
                    if target.get("full_only"):
                        errors.append(f"rule {rname!r}: cannot select full_only target {tid!r}")
                    if target.get("compound"):
                        errors.append(f"rule {rname!r}: cannot attach compound runner {tid!r} to a path rule")
                    for sname in rule_surfaces:
                        scfg = surfaces.get(sname, {})
                        if matches_any_id(tid, scfg.get("never", [])):
                            errors.append(
                                f"rule {rname!r}: target {tid!r} violates surface {sname} never constraint"
                            )

    # Validate profiles.
    for pname, pcfg in profiles.items():
        for tid in pcfg.get("targets", []):
            if tid not in targets_by_id:
                errors.append(f"profile {pname!r}: unknown target {tid!r}")

    # Validate Cargo metadata alignment.
    if check_cargo:
        try:
            meta = load_cargo_metadata(root)
        except Exception as exc:
            errors.append(f"failed to run cargo metadata: {exc}")
        else:
            ws_ids = set(meta["workspace_members"])
            ws_pkgs = {p["name"]: p for p in meta["packages"] if p["id"] in ws_ids}
            registered_pkg_tests: Set[Tuple[str, str]] = set()
            registered_pkgs: Set[str] = set()
            for target in targets:
                pkg_name = target.get("package")
                if not pkg_name:
                    continue
                if pkg_name not in ws_pkgs:
                    errors.append(f"{target['id']}: unknown workspace package {pkg_name!r}")
                    continue
                registered_pkgs.add(pkg_name)
                pkg = ws_pkgs[pkg_name]
                runner = target["runner"]
                if runner == "cargo_nextest_lib":
                    if not any("lib" in t["kind"] for t in pkg["targets"]):
                        errors.append(f"{target['id']}: package {pkg_name!r} has no lib target")
                elif runner == "cargo_nextest_bin":
                    tname = target.get("target")
                    if not any("bin" in t["kind"] and t["name"] == tname for t in pkg["targets"]):
                        errors.append(f"{target['id']}: package {pkg_name!r} has no bin target {tname!r}")
                elif runner in ("cargo_nextest_test", "cargo_test_target", "service_suite", "gpui_probe", "architecture") or (
                    runner == "manual_note" and target.get("target")
                ):
                    tname = target.get("target")
                    if not any("test" in t["kind"] and t["name"] == tname for t in pkg["targets"]):
                        errors.append(f"{target['id']}: package {pkg_name!r} has no [[test]] target {tname!r}")
                    else:
                        registered_pkg_tests.add((pkg_name, tname))

            for pkg_name, pkg in sorted(ws_pkgs.items()):
                if pkg_name not in registered_pkgs:
                    errors.append(f"workspace package {pkg_name!r} has no registered target in harness.toml")
                for t in pkg["targets"]:
                    if "test" in t["kind"]:
                        pair = (pkg_name, t["name"])
                        if pair not in registered_pkg_tests:
                            errors.append(
                                f"workspace [[test]] target {pkg_name}::{t['name']} is not registered in harness.toml"
                            )

            # Verify tests/README.md lists every morino-service-tests suite.
            service_pkg = ws_pkgs.get("morino-service-tests")
            tests_readme = root / "tests" / "README.md"
            if service_pkg and tests_readme.is_file():
                readme_text = tests_readme.read_text(encoding="utf-8")
                for t in service_pkg["targets"]:
                    if "test" in t["kind"]:
                        suite = t["name"]
                        if f"`cases/{suite}.rs`" not in readme_text:
                            errors.append(f"tests/README.md is missing service suite entry for `cases/{suite}.rs`")

    # Verify docs/engineering.md references test_harness.py.
    eng_doc = root / config.get("meta", {}).get("engineering_doc", "docs/engineering.md")
    if eng_doc.is_file():
        if "test_harness.py" not in eng_doc.read_text(encoding="utf-8"):
            errors.append(f"{eng_doc.relative_to(root)} must document scripts/test_harness.py")

    return errors


# ---------------------------------------------------------------------------
# Runner
# ---------------------------------------------------------------------------

def _reap_daemons(quiet: bool = False) -> int:
    sys.path.insert(0, str(ROOT / "scripts"))
    import daemon_gc  # type: ignore[import-not-found]
    if quiet:
        return len(daemon_gc.orphans())
    return daemon_gc.reap()


def execute_plan(
    plan: Dict[str, Any],
    only: Optional[Sequence[str]] = None,
    fail_fast: bool = True,
    dry_run: bool = False,
) -> Dict[str, Any]:
    targets = list(plan.get("targets", []))
    if only:
        only_set = set(only)
        unknown = sorted(only_set - {t["id"] for t in targets})
        if unknown:
            raise ValueError(f"--only requested target(s) not in plan: {', '.join(unknown)}")
        targets = [t for t in targets if t["id"] in only_set]

    env = tool_env()
    results: List[Dict[str, Any]] = []
    failed = False
    for entry in targets:
        if failed and fail_fast:
            results.append({"id": entry["id"], "status": "aborted", "exit_code": None, "duration_s": 0.0})
            continue
        argv = entry["command"]
        cwd = ROOT / entry["cwd"] if entry.get("cwd", ".") != "." else ROOT
        uses_daemon = entry.get("wrapper") == "test_client_daemon"
        if dry_run:
            results.append({"id": entry["id"], "status": "dry-run", "command": argv, "cwd": entry["cwd"], "exit_code": 0, "duration_s": 0.0})
            continue
        print(f"==> [{entry['layer']}] {entry['id']}: {' '.join(argv)}", file=sys.stderr, flush=True)
        if uses_daemon:
            _reap_daemons()
        start = time.monotonic()
        proc = subprocess.run(argv, cwd=cwd, env=env, check=False)
        duration = round(time.monotonic() - start, 3)
        if uses_daemon:
            _reap_daemons()
        status = "passed" if proc.returncode == 0 else "failed"
        if proc.returncode != 0:
            failed = True
        results.append(
            {
                "id": entry["id"],
                "layer": entry["layer"],
                "status": status,
                "exit_code": proc.returncode,
                "duration_s": duration,
                "command": argv,
                "cwd": entry["cwd"],
            }
        )

    return {
        "schema_version": plan.get("schema_version", 1),
        "platform": plan.get("platform"),
        "surfaces": plan.get("surfaces", []),
        "results": results,
        "skipped": plan.get("skipped", []),
        "manual_required": plan.get("manual_required", []),
        "escalations": plan.get("escalations", []),
        "unclassified": plan.get("unclassified", []),
        "ok": not failed and not plan.get("unclassified"),
    }


# ---------------------------------------------------------------------------
# Formatting
# ---------------------------------------------------------------------------

def print_plan(plan: Dict[str, Any], explain: bool = False) -> None:
    if plan.get("profile"):
        print(f"Profile: {plan['profile']} ({plan.get('description', '')})")
    print(f"Platform: {plan['platform']}")
    print(f"Surfaces: {', '.join(plan['surfaces']) or '(none)'}")
    print(f"Targets ({len(plan['targets'])}):")
    for t in plan["targets"]:
        cmd = " ".join(t["command"]) if t["command"] else "(manual)"
        flags = []
        if t.get("serial"):
            flags.append("serial")
        if t.get("wrapper"):
            flags.append(f"wrapper={t['wrapper']}")
        if t.get("compound"):
            flags.append("compound")
        suffix = f" [{', '.join(flags)}]" if flags else ""
        print(f"  - [{t['layer']}] {t['id']}{suffix}")
        print(f"      cmd: {cmd}" + (f" (cwd: {t['cwd']})" if t.get("cwd", ".") != "." else ""))
        if explain:
            for r in t.get("reasons", []):
                print(f"      why: {r}")
    if plan["skipped"]:
        print(f"Skipped / unverified ({len(plan['skipped'])}):")
        for s in plan["skipped"]:
            print(f"  - [{s['layer']}] {s['id']}: {s['skip_reason']}")
    if plan["manual_required"]:
        print(f"Manual / L4 required ({len(plan['manual_required'])}):")
        for m in plan["manual_required"]:
            print(f"  - {m['id']}: {m['description']}")
    if plan["escalations"]:
        print("Escalations (not auto-upgraded to full):")
        for esc in plan["escalations"]:
            print(f"  - {esc}")
    if plan["unclassified"]:
        print(f"Unclassified paths ({len(plan['unclassified'])}) [FAIL-CLOSED]:", file=sys.stderr)
        for p in plan["unclassified"]:
            print(f"  - {p}", file=sys.stderr)


def print_run_summary(summary: Dict[str, Any]) -> None:
    print("Run summary:")
    for r in summary["results"]:
        dur = f"{r['duration_s']:.2f}s" if r["status"] != "dry-run" else "-"
        code = "" if r["exit_code"] in (None, 0) else f" (exit {r['exit_code']})"
        print(f"  - {r['status'].upper():7s} {r['id']} [{dur}]{code}")
    if summary["skipped"]:
        print(f"Skipped / unverified: {len(summary['skipped'])}")
    if summary["manual_required"]:
        print(f"Manual / L4 required: {len(summary['manual_required'])}")
    if summary["escalations"]:
        print("Escalations:")
        for esc in summary["escalations"]:
            print(f"  - {esc}")


# ---------------------------------------------------------------------------
# CLI
# ---------------------------------------------------------------------------

def _resolve_paths(args: argparse.Namespace) -> List[str]:
    if args.paths:
        return [normalize_path(p) for p in args.paths]
    return git_changed_paths(base=args.base, staged=args.staged)


def cmd_lint(args: argparse.Namespace) -> int:
    config = load_config(Path(args.config))
    errors = lint_config(config, check_cargo=not args.no_cargo)
    if errors:
        print("test harness lint failures:", file=sys.stderr)
        for err in errors:
            print(f"- {err}", file=sys.stderr)
        return 1
    print("test harness lint: PASS")
    return 0


def cmd_list(args: argparse.Namespace) -> int:
    config = load_config(Path(args.config))
    targets = config.get("targets", [])
    if args.layer:
        targets = [t for t in targets if t["layer"] == args.layer]
    if args.surface:
        targets = [t for t in targets if t["surface"] == args.surface]
    targets = sorted(targets, key=target_sort_key)
    if args.json:
        print(
            json.dumps(
                {
                    "surfaces": config.get("surfaces", {}),
                    "targets": targets,
                    "profiles": config.get("profiles", {}),
                },
                ensure_ascii=False,
                indent=2,
            )
        )
        return 0
    print("Surfaces:")
    for name, scfg in sorted(config.get("surfaces", {}).items()):
        print(f"  - {name}: {scfg.get('description', '')}")
    print(f"Targets ({len(targets)}):")
    for t in targets:
        flags = []
        if t.get("full_only"):
            flags.append("full-only")
        if t.get("compound"):
            flags.append("compound")
        if t.get("manual"):
            flags.append("manual")
        if t.get("platform"):
            flags.append(t["platform"])
        extra = f" [{', '.join(flags)}]" if flags else ""
        print(f"  - [{t['layer']}] {t['id']} ({t['surface']}, {t['runner']}){extra}")
    print("Profiles:")
    for pname, pcfg in sorted(config.get("profiles", {}).items()):
        print(f"  - {pname}: {pcfg.get('description', '')}")
    return 0


def cmd_plan(args: argparse.Namespace) -> int:
    config = load_config(Path(args.config))
    paths = _resolve_paths(args)
    plan = compute_plan(
        config,
        paths,
        host_platform=args.platform,
        include_manual=args.include_manual,
    )
    if args.json:
        print(json.dumps(plan, ensure_ascii=False, indent=2))
    else:
        print_plan(plan, explain=args.explain)
    if plan["unclassified"] and not args.allow_unclassified:
        return 2
    return 0


def cmd_explain(args: argparse.Namespace) -> int:
    config = load_config(Path(args.config))
    plan = compute_plan(config, [args.path], host_platform=args.platform, include_manual=True)
    if args.json:
        print(json.dumps(plan, ensure_ascii=False, indent=2))
    else:
        print_plan(plan, explain=True)
    return 2 if plan["unclassified"] else 0


def cmd_run(args: argparse.Namespace) -> int:
    config = load_config(Path(args.config))
    paths = _resolve_paths(args)
    plan = compute_plan(
        config,
        paths,
        host_platform=args.platform,
        include_manual=args.include_manual,
    )
    if plan["unclassified"] and not args.allow_unclassified:
        if args.json:
            print(json.dumps(plan, ensure_ascii=False, indent=2))
        else:
            print_plan(plan, explain=True)
        return 2
    summary = execute_plan(
        plan,
        only=args.only,
        fail_fast=not args.keep_going,
        dry_run=args.dry_run,
    )
    if args.json:
        print(json.dumps(summary, ensure_ascii=False, indent=2))
    else:
        print_run_summary(summary)
    return 0 if summary["ok"] else 1


def cmd_full(args: argparse.Namespace) -> int:
    config = load_config(Path(args.config))
    profiles = config.get("profiles", {})
    if args.list or not args.profile:
        if args.json:
            print(json.dumps(profiles, ensure_ascii=False, indent=2))
        else:
            print("Explicit full-gate profiles:")
            for pname, pcfg in sorted(profiles.items()):
                print(f"  - {pname}: {pcfg.get('description', '')}")
                for tid in pcfg.get("targets", []):
                    print(f"      * {tid}")
        return 0
    plan = compute_profile_plan(config, args.profile, host_platform=args.platform)
    if args.dry_run:
        if args.json:
            print(json.dumps(plan, ensure_ascii=False, indent=2))
        else:
            print_plan(plan, explain=True)
        return 0
    summary = execute_plan(plan, fail_fast=not args.keep_going, dry_run=False)
    if args.json:
        print(json.dumps(summary, ensure_ascii=False, indent=2))
    else:
        print_run_summary(summary)
    return 0 if summary["ok"] else 1


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--config", default=str(DEFAULT_CONFIG), help="Path to harness TOML config")
    sub = parser.add_subparsers(dest="command", required=True)

    p_lint = sub.add_parser("lint", help="Validate harness.toml against repo reality")
    p_lint.add_argument("--no-cargo", action="store_true", help="Skip cargo metadata check")
    p_lint.set_defaults(func=cmd_lint)

    p_list = sub.add_parser("list", help="List surfaces, targets, and profiles")
    p_list.add_argument("--json", action="store_true")
    p_list.add_argument("--layer", choices=sorted(LAYER_ORDER))
    p_list.add_argument("--surface")
    p_list.set_defaults(func=cmd_list)

    def add_selector_args(p: argparse.ArgumentParser) -> None:
        p.add_argument("--base", help="Git ref to diff against (<base>...HEAD)")
        p.add_argument("--staged", action="store_true", help="Diff staged changes only")
        p.add_argument("--paths", nargs="+", help="Explicit repo-relative paths")
        p.add_argument("--platform", choices=["macos", "linux", "windows"], help="Override host platform")
        p.add_argument("--include-manual", action="store_true", help="Include L4 manual targets")
        p.add_argument("--allow-unclassified", action="store_true", help="Do not fail on unclassified paths")

    p_plan = sub.add_parser("plan", help="Compute minimal verification plan")
    add_selector_args(p_plan)
    p_plan.add_argument("--json", action="store_true")
    p_plan.add_argument("--explain", action="store_true")
    p_plan.set_defaults(func=cmd_plan)

    p_explain = sub.add_parser("explain", help="Explain routing for a single path")
    p_explain.add_argument("path")
    p_explain.add_argument("--platform", choices=["macos", "linux", "windows"])
    p_explain.add_argument("--json", action="store_true")
    p_explain.set_defaults(func=cmd_explain)

    p_run = sub.add_parser("run", help="Execute a computed plan")
    add_selector_args(p_run)
    p_run.add_argument("--only", action="append", help="Run only specific target ID(s) from the plan")
    p_run.add_argument("--fail-fast", action="store_true", help="Stop after first failure (default)")
    p_run.add_argument("--keep-going", action="store_true", help="Continue running remaining targets after failure")
    p_run.add_argument("--dry-run", action="store_true")
    p_run.add_argument("--json", action="store_true")
    p_run.set_defaults(func=cmd_run)

    p_full = sub.add_parser("full", help="List or execute an explicit full-gate profile")
    p_full.add_argument("profile", nargs="?", help="Profile name (e.g., workspace, macos, service)")
    p_full.add_argument("--list", action="store_true")
    p_full.add_argument("--platform", choices=["macos", "linux", "windows"])
    p_full.add_argument("--dry-run", action="store_true")
    p_full.add_argument("--keep-going", action="store_true")
    p_full.add_argument("--fail-fast", action="store_true")
    p_full.add_argument("--json", action="store_true")
    p_full.set_defaults(func=cmd_full)

    return parser


def main(argv: Optional[Sequence[str]] = None) -> int:
    parser = build_parser()
    args = parser.parse_args(argv)
    try:
        return args.func(args)
    except ValueError as exc:
        print(f"error: {exc}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    raise SystemExit(main())
