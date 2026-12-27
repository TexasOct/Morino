import type { HostContext } from "@morino/sdk";
import { gitI18n } from "../locales";
import type { DiffContentDto, GitChangeSide, HeadDto } from "./types";

export function tr(host: HostContext, key: string): string {
  if (gitI18n.has(key)) {
    const native = host.i18n.trPlugin?.("git", key);
    if (native && native !== key) return native;
    return gitI18n.t(host.i18n.locale(), key);
  }
  return host.i18n.tr(key);
}

export function trArgs(
  host: HostContext,
  key: string,
  args: Record<string, string | number>,
): string {
  if (gitI18n.has(key)) {
    const native = host.i18n.trPlugin?.("git", key, args);
    if (native && native !== key) return native;
    return gitI18n.t(host.i18n.locale(), key, args);
  }
  if (host.i18n.trArgs) {
    return host.i18n.trArgs(key, args);
  }
  let text = host.i18n.tr(key);
  for (const [name, value] of Object.entries(args)) {
    text = text.replace(`{${name}}`, String(value));
  }
  return text;
}

export function trCount(host: HostContext, key: string, count: number): string {
  return trArgs(host, key, { count });
}

export function changeLabelKey(change: string | null | undefined): string {
  switch (change) {
    case "added":
      return "git-added";
    case "deleted":
      return "git-deleted";
    case "renamed":
      return "git-renamed";
    case "copied":
      return "git-copied";
    case "typeChanged":
      return "git-type-changed";
    case "unmerged":
      return "git-conflict";
    case "untracked":
      return "git-untracked";
    default:
      return "git-modified";
  }
}

export function diffSideLabelKey(side: GitChangeSide | null | undefined): string {
  switch (side) {
    case "staged":
      return "git-diff-staged";
    case "untracked":
      return "git-diff-untracked";
    default:
      return "git-diff-unstaged";
  }
}

export function headTitle(host: HostContext, head: HeadDto | null): string {
  if (!head) return "";
  return head.branch ?? tr(host, "git-detached");
}

export function headDetail(host: HostContext, head: HeadDto | null): string {
  if (!head) return "";
  const parts: string[] = [head.shortOid ?? tr(host, "git-unborn")];
  if (head.upstream) {
    parts.push(head.upstream);
    const divergence: string[] = [];
    if (head.ahead && head.ahead > 0) divergence.push(`↑${head.ahead}`);
    if (head.behind && head.behind > 0) divergence.push(`↓${head.behind}`);
    if (divergence.length > 0) parts.push(divergence.join(" "));
  } else {
    parts.push(tr(host, "git-local-only"));
  }
  return parts.join(" · ");
}

export function nonTextDiffMessage(host: HostContext, content: DiffContentDto): string {
  switch (content.kind) {
    case "binary":
      return `${tr(host, "git-diff-binary")}\n${content.beforeBytes} → ${content.afterBytes}`;
    case "tooLarge":
      return trArgs(host, "git-diff-limit", {
        count: content.actualBytes,
        window: content.limit,
      });
    case "unsupportedEncoding":
      return tr(host, "git-diff-encoding");
    case "submodule":
      return tr(host, "git-diff-submodule");
    case "metadataOnly":
      return tr(host, "git-diff-metadata");
    case "conflict":
      return tr(host, "git-diff-conflict");
    case "unsupported":
      return tr(host, "git-diff-unsupported");
    default:
      return "";
  }
}
