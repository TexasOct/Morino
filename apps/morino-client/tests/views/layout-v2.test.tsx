import { test } from "nsh/test";
import { MorinoLayout } from "morino-client/native";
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
