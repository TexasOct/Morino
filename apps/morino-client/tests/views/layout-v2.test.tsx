import { definePlugin } from "@morino/sdk";
import { test } from "nsh/test";
import { MorinoLayout } from "morino-client/native";
import { installBuiltinPlugins } from "@/plugins/catalog";
import { registerPlugin, unregisterPlugin } from "@/plugins/registry";
import { resetFrameForTest } from "@/surface/store";
import {
  deserializeWorkspaceLayout,
  serializeWorkspaceLayout,
  type PersistedWorkspaceLayout,
} from "./fixtures/layoutPersistence";
import type { TilingNode } from "@/surface/model";

function check(condition: unknown, message: string): asserts condition {
  if (!condition) throw new Error(message);
}

test("workspace layouts serialize to Rust Schema V2 and round-trip through MorinoLayout", () => {
  const root: TilingNode = {
    type: "split",
    id: "split-2",
    axis: "horizontal",
    ratio: 0.4,
    first: { type: "leaf", id: "leaf-1", tabIds: ["session-1"], activeTabId: "session-1" },
    second: { type: "leaf", id: "leaf-2", tabIds: ["git-2"], activeTabId: "git-2" },
  };
  const serialized = serializeWorkspaceLayout({
    root,
    panels: [
      { id: "session-1", kind: "session", title: "Session", resourceKey: "session:primary", workspaceKey: "ws-v2" },
      { id: "git-2", kind: "git", title: "Git", resourceKey: "git:1", workspaceKey: "ws-v2" },
    ],
    focusedLeafId: "leaf-2",
    activeDrawerId: "git-drawer",
    drawerVisible: true,
    drawerWidth: 360,
    workspaceKey: "ws-v2",
  });
  const doc = JSON.parse(serialized) as Record<string, unknown>;
  check(doc.schema_version === 2, "schema_version must be Rust V2");
  check(Array.isArray(doc.stages) && (doc.stages as unknown[]).length === 1, "stages must be serialized");
  check(typeof doc.drawer === "object" && doc.drawer !== null, "drawer snapshot missing");
  check(MorinoLayout.saveAll("ws-v2", JSON.stringify({ "ws-v2": doc })), "Rust layout store rejected V2 document");
  const loaded = MorinoLayout.loadAll();
  check(loaded.activeWorkspace === "ws-v2", "active workspace not preserved");
  const map = JSON.parse(loaded.layoutsJson) as Record<string, unknown>;
  check(map["ws-v2"] !== undefined, "layout missing after Rust store round-trip");
  const restored = deserializeWorkspaceLayout(JSON.stringify(map["ws-v2"]), (kind) => kind === "session" || kind === "git");
  check(restored !== null, "Rust V2 document failed deserialize");
  const panel = restored as PersistedWorkspaceLayout;
  check(panel.version === 2 && panel.panels.length === 2, "problem panel count");
  check(panel.activeDrawerId === "git-drawer" && panel.drawerVisible === true && panel.drawerWidth === 360, "drawer state lost");
  MorinoLayout.saveAll(null, "{}");
});

test("layout persistence filters non-persisted panels, validates resources and rejects extra panes", () => {
  installBuiltinPlugins();
  resetFrameForTest();
  registerPlugin(definePlugin({
    id: "ephemeral-panel-plugin",
    name: "Ephemeral panel",
    panels: [{
      kind: "ephemeral-panel",
      title: "Ephemeral",
      icon: "dots",
      slot: "tiling",
      mountMode: "inline",
      persisted: false,
      render: () => null,
    }],
  }));
  try {
    const root: TilingNode = {
      type: "leaf",
      id: "leaf-1",
      tabIds: ["s1", "e1"],
      activeTabId: "s1",
    };
    const label = "😀".repeat(600);
    const serialized = serializeWorkspaceLayout({
      root,
      panels: [
        { id: "s1", kind: "session", title: label, resourceKey: "session:1", workspaceKey: "ws-v2" },
        { id: "e1", kind: "ephemeral-panel", title: "Ephemeral", resourceKey: "eph:1", workspaceKey: "ws-v2" },
      ],
      focusedLeafId: "leaf-1",
      activeDrawerId: "files-drawer",
      drawerVisible: false,
      workspaceKey: "ws-v2",
    });
    const doc = JSON.parse(serialized) as Record<string, any>;
    const items = doc.stages[0].panes[0].items as { kind: string; label?: string }[];
    check(items.length === 1 && items[0]!.kind === "session", "non-persisted resource was serialized");
    let labelBytes = 0;
    for (const ch of items[0]!.label ?? "") {
      const cp = ch.codePointAt(0) ?? 0;
      labelBytes += cp <= 0x7f ? 1 : cp <= 0x7ff ? 2 : cp <= 0xffff ? 3 : 4;
    }
    check(labelBytes <= 2048, `label exceeds 2048 bytes: ${labelBytes}`);
    check(MorinoLayout.saveAll("ws-v2", JSON.stringify({ "ws-v2": doc })), "Rust store rejected label-safe document");
    MorinoLayout.saveAll(null, "{}");

    const rejected = deserializeWorkspaceLayout(
      serialized,
      (kind) => kind === "session",
      (kind) => kind !== "session",
    );
    check(rejected === null, "acceptsPersisted false was ignored");
    const restored = deserializeWorkspaceLayout(serialized, (kind) => kind === "session");
    check(restored !== null && restored.panels.length === 1, "valid doc did not restore");

    const extra = JSON.parse(serialized) as Record<string, any>;
    extra.stages[0].panes.push({ leaf_id: 99, items: [], selected: null });
    check(deserializeWorkspaceLayout(JSON.stringify(extra), (kind) => kind === "session") === null, "extra pane snapshot accepted");
  } finally {
    unregisterPlugin("ephemeral-panel-plugin");
    resetFrameForTest();
  }
});
