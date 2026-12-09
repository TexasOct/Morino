#!/usr/bin/env python3
"""Inventory agent-facing text and enforce its executable contracts.

The inventory is intentionally line/block based. It gives every tracked
Markdown file a byte size and classifies each claim into the three audit
buckets requested by the repository audit. `check` validates the facts that
can be made independent of agent attention.
"""

from __future__ import annotations

import argparse
import json
import re
import subprocess
import sys
from dataclasses import asdict, dataclass
from pathlib import Path
from urllib.parse import urlsplit

ROOT = Path(__file__).resolve().parents[1]

CLAIM_RE = re.compile(r"[^\s](?:.*[^\s])?", re.DOTALL)
COMMAND_RE = re.compile(r"(?:^|[`$ ])(?:cargo|python3|node|rustqual|git)\s+", re.I)
DIRECTIVE_RE = re.compile(
    r"\b(?:must|only|never|do not|should|shall|required|forbidden|cannot|always|avoid|verify|check|run|delete|keep)\b"
    r"|(?:必须|只|不要|不能|应当|应该|唯一|禁止|不允许|验证|检查|运行|删除|保留)"
    ,
    re.I,
)
CODE_RE = re.compile(
    r"`[^`]+`|\b(?:Cargo\.toml|Cargo\.lock|[A-Za-z0-9_-]+::[A-Za-z0-9_:-]+|\w+\.rs|\w+/\w+)\b"
)
MARKDOWN_LINK_RE = re.compile(r"(?<!!)\[[^\]]+\]\(([^)]+)\)")
SKILL_LINK_RE = re.compile(r"\[[^\]]+\]\(([^)]+)\)")


@dataclass(frozen=True)
class ClaimCounts:
    restates_code_or_types: int = 0
    mechanically_enforceable: int = 0
    irreducible_judgment: int = 0

    @property
    def total(self) -> int:
        return sum(asdict(self).values())


@dataclass(frozen=True)
class InventoryRow:
    path: str
    bytes: int
    scope: str
    claims: ClaimCounts


def tracked_markdown() -> list[Path]:
    output = subprocess.check_output(
        ["git", "ls-files", "--cached", "--others", "--exclude-standard", "--", "*.md", "*.mdx"],
        cwd=ROOT,
        text=True,
    )
    return sorted(
        {
            Path(line)
            for line in output.splitlines()
            if line and (ROOT / line).is_file() and line != "docs/agent-text-audit.md"
        }
    )


def scope_for(path: Path) -> str:
    value = path.as_posix()
    if path.name == "AGENTS.md" or path.name == "CLAUDE.md":
        return "root-agent"
    if value.startswith(".cursor/") or value.startswith(".cursorrules"):
        return "cursor-rule"
    if value.startswith(".agents/skills/") or path.name == "SKILL.md":
        return "skill"
    if value == "DESIGN.md" or value.endswith("/nsh/README.md"):
        return "design-contract"
    if value.startswith("docs/architecture/") or value.startswith("docs/plans/"):
        return "architecture-spec"
    if value.startswith("docs/"):
        return "project-doc"
    if path.name == "README.md" or value.endswith("/README.md"):
        return "readme"
    return "other"


def claim_units(text: str) -> list[str]:
    units: list[str] = []
    current: list[str] = []
    in_fence = False
    for line in text.splitlines():
        stripped = line.strip()
        if stripped.startswith("```"):
            if current:
                units.append(" ".join(current))
                current = []
            in_fence = not in_fence
            if in_fence:
                current.append(stripped)
            else:
                units.append(" ".join(current))
                current = []
            continue
        if not stripped:
            if current:
                units.append(" ".join(current))
                current = []
            continue
        if stripped.startswith("#"):
            if current:
                units.append(" ".join(current))
                current = []
            continue
        if stripped.startswith(("- ", "* ", "+ ", "| ")) and current:
            units.append(" ".join(current))
            current = []
        current.append(stripped)
    if current:
        units.append(" ".join(current))
    return [unit for unit in units if CLAIM_RE.fullmatch(unit)]


def classify_claim(claim: str) -> str:
    if COMMAND_RE.search(claim) or DIRECTIVE_RE.search(claim):
        return "mechanically_enforceable"
    if CODE_RE.search(claim):
        return "restates_code_or_types"
    return "irreducible_judgment"


def classify(text: str) -> ClaimCounts:
    counts = {key: 0 for key in asdict(ClaimCounts())}
    for claim in claim_units(text):
        counts[classify_claim(claim)] += 1
    return ClaimCounts(**counts)


def inventory() -> list[InventoryRow]:
    rows: list[InventoryRow] = []
    for path in tracked_markdown():
        text = (ROOT / path).read_text(encoding="utf-8", errors="replace")
        rows.append(
            InventoryRow(
                path=path.as_posix(),
                bytes=(ROOT / path).stat().st_size,
                scope=scope_for(path),
                claims=classify(text),
            )
        )
    return rows


def row_dict(row: InventoryRow) -> dict:
    result = asdict(row)
    result["claims"] = asdict(row.claims)
    result["claims"]["total"] = row.claims.total
    return result


def markdown_report(rows: list[InventoryRow]) -> str:
    totals = ClaimCounts(
        **{
            key: sum(getattr(row.claims, key) for row in rows)
            for key in asdict(ClaimCounts())
        }
    )
    lines = [
        "# Agent-facing text audit",
        "",
        "Generated by `scripts/agent_text_audit.py`. Claim categories use a deterministic block-level classifier. Code and type references are counted as restatements, directive or command blocks as mechanically enforceable, and the remaining claims as judgment calls.",
        "",
        f"Inventory contains {len(rows)} Markdown files and {sum(row.bytes for row in rows):,} bytes.",
        "",
        "| path | bytes | scope | restates code/types | mechanically enforceable | irreducible judgment | claims |",
        "| --- | ---: | --- | ---: | ---: | ---: | ---: |",
    ]
    for row in rows:
        c = row.claims
        lines.append(
            f"| `{row.path}` | {row.bytes} | {row.scope} | {c.restates_code_or_types} | {c.mechanically_enforceable} | {c.irreducible_judgment} | {c.total} |"
        )
    lines += [
        f"| **total** | **{sum(row.bytes for row in rows)}** |  | **{totals.restates_code_or_types}** | **{totals.mechanically_enforceable}** | **{totals.irreducible_judgment}** | **{totals.total}** |",
        "",
        "## Executable checks",
        "",
        "The `check` command validates local Markdown links, skill frontmatter and references, exact NSH dependency versioning, dependency-layer boundaries, tracked JavaScript suffixes, and raw production tracing macros. Rust architecture tests remain the owner for module registration and client/UI dependency graph rules.",
        "",
    ]
    return "\n".join(lines)


def local_target(source: Path, target: str) -> Path | None:
    target = target.strip().split()[0] if target.strip() else ""
    if not target or target.startswith(("http://", "https://", "mailto:", "#")):
        return None
    target = target.split("#", 1)[0]
    target = target.split("?", 1)[0]
    if not target:
        return None
    if target.startswith("/"):
        return ROOT / target.lstrip("/")
    return (ROOT / source.parent / target).resolve()


def markdown_link_errors() -> list[str]:
    errors: list[str] = []
    for source in tracked_markdown():
        text = (ROOT / source).read_text(encoding="utf-8", errors="replace")
        for match in MARKDOWN_LINK_RE.finditer(text):
            target = match.group(1).strip()
            path = local_target(source, target)
            if path is not None and not path.exists():
                errors.append(f"{source}: missing link target {target}")
    return errors


def skill_errors() -> list[str]:
    errors: list[str] = []
    for skill in sorted((ROOT / ".agents/skills").glob("*/SKILL.md")):
        text = skill.read_text(encoding="utf-8", errors="replace")
        if not text.startswith("---\n") or "\n---\n" not in text[4:]:
            errors.append(f"{skill.relative_to(ROOT)}: missing YAML frontmatter")
            continue
        frontmatter = text[4 : text.find("\n---\n", 4)]
        if not re.search(r"(?m)^name:\s*[^\n]+$", frontmatter):
            errors.append(f"{skill.relative_to(ROOT)}: missing name")
        if not re.search(r"(?m)^description:\s*[^\n]+$", frontmatter):
            errors.append(f"{skill.relative_to(ROOT)}: missing description")
        for match in SKILL_LINK_RE.finditer(text):
            target = match.group(1).strip()
            path = local_target(skill.relative_to(ROOT), target)
            if path is not None and not path.exists():
                errors.append(f"{skill.relative_to(ROOT)}: missing link target {target}")
    return errors


def workspace_manifests() -> list[Path]:
    result = [ROOT / "Cargo.toml"]
    for path in sorted(ROOT.glob("**/Cargo.toml")):
        if path != ROOT / "Cargo.toml" and not any(
            part == "target" or part.startswith(".") for part in path.parts
        ):
            result.append(path)
    return result


def nsh_version_errors() -> list[str]:
    errors: list[str] = []
    root_text = (ROOT / "Cargo.toml").read_text(encoding="utf-8")
    workspace_match = re.search(
        r"(?ms)^\[workspace\.dependencies\]\s*(.*?)(?=^\[|\Z)", root_text
    )
    if workspace_match is None:
        return ["Cargo.toml: missing [workspace.dependencies]"]
    versions: dict[str, str] = {}
    for line in workspace_match.group(1).splitlines():
        match = re.match(
            r"^\s*(nsh-[A-Za-z0-9_-]+)\s*=\s*(?:\"([^\"]+)\"|\{[^}]*?version\s*=\s*\"([^\"]+)\")",
            line,
        )
        if match:
            versions[match.group(1)] = match.group(2) or match.group(3)
    if not versions:
        errors.append("Cargo.toml: no workspace nsh-* dependencies found")
    expected = set(versions.values())
    if len(expected) != 1:
        errors.append(f"Cargo.toml: nsh-* workspace versions differ: {sorted(expected)}")
    for path in workspace_manifests()[1:]:
        text = path.read_text(encoding="utf-8")
        section = ""
        for line in text.splitlines():
            header = re.match(r"^\s*\[([^]]+)\]", line)
            if header:
                section = header.group(1)
                continue
            if "dependencies" not in section:
                continue
            match = re.match(r"^\s*(nsh-[A-Za-z0-9_-]+)\s*=\s*(.*)$", line)
            if match and not re.search(r"workspace\s*=\s*true", match.group(2)):
                errors.append(f"{path.relative_to(ROOT)}: {match.group(1)} must use workspace = true")
    return errors


def dependency_boundary_errors() -> list[str]:
    errors: list[str] = []
    no_dependency_packages = {
        "crates/domain/Cargo.toml": "octarium-domain",
        "crates/protocol/Cargo.toml": "octarium-protocol",
    }
    adapter_paths = {
        "agents/acp/Cargo.toml",
        "agents/claude/Cargo.toml",
        "agents/codex/Cargo.toml",
        "agents/pi/Cargo.toml",
    }
    forbidden_adapter_dependencies = {
        "octarium-acp",
        "octarium-claude",
        "octarium-codex",
        "octarium-pi",
        "octarium-host",
        "octarium-service",
        "octarium-sessions",
        "octarium-store",
        "octarium-git",
        "octarium-terminal-agents",
        "octarium-daemon-manager",
        "octarium-quic",
    }
    for relative, package_name in no_dependency_packages.items():
        path = ROOT / relative
        section = ""
        for line in path.read_text(encoding="utf-8").splitlines():
            header = re.match(r"^\s*\[([^]]+)\]", line)
            if header:
                section = header.group(1)
                continue
            if "dependencies" in section and "dev-dependencies" not in section and re.match(
                r"^\s*octarium-[A-Za-z0-9_-]+\s*=", line
            ):
                errors.append(f"{relative}: {package_name} must stay dependency-free")
    for relative in adapter_paths:
        path = ROOT / relative
        section = ""
        for line in path.read_text(encoding="utf-8").splitlines():
            header = re.match(r"^\s*\[([^]]+)\]", line)
            if header:
                section = header.group(1)
                continue
            if "dependencies" not in section or "dev-dependencies" in section:
                continue
            match = re.match(r"^\s*(octarium-[A-Za-z0-9_-]+)\s*=", line)
            if match and match.group(1) in forbidden_adapter_dependencies:
                errors.append(f"{relative}: production adapter dependency {match.group(1)} is forbidden")
    return errors


def source_contract_errors() -> list[str]:
    errors: list[str] = []
    for path in ROOT.rglob("*.rs"):
        if any(part in {".git", "target"} for part in path.parts):
            continue
        relative = path.relative_to(ROOT).as_posix()
        if "/tests/" in relative or relative.endswith("/tests.rs"):
            continue
        text = path.read_text(encoding="utf-8", errors="ignore")
        if re.search(r"\b(?:tracing::)?(?:info|warn|error|debug|trace)!\s*\(", text):
            errors.append(f"{relative}: raw tracing macro in production source")
    for path in subprocess.check_output(
        ["git", "ls-files", "--cached", "--others", "--exclude-standard", "--", "*.js", "*.cjs"],
        cwd=ROOT,
        text=True,
    ).splitlines():
        if path:
            errors.append(f"{path}: project JavaScript must use .mjs")
    return errors


def check() -> list[str]:
    return markdown_link_errors() + skill_errors() + nsh_version_errors() + dependency_boundary_errors() + source_contract_errors()


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("command", choices=["inventory", "check", "report"])
    parser.add_argument("--json", action="store_true")
    parser.add_argument("--output", type=Path)
    args = parser.parse_args()

    if args.command == "check":
        errors = check()
        if errors:
            print("agent text contract failures:", file=sys.stderr)
            print("\n".join(f"- {error}" for error in errors), file=sys.stderr)
            return 1
        print("agent text contracts: PASS")
        return 0

    rows = inventory()
    if args.command == "report":
        content = markdown_report(rows)
        if args.output:
            args.output.write_text(content + "\n", encoding="utf-8")
        else:
            print(content)
        return 0

    data = [row_dict(row) for row in rows]
    if args.json:
        print(json.dumps(data, ensure_ascii=False, indent=2))
    else:
        print(markdown_report(rows))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
