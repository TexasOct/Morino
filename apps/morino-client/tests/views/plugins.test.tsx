import { definePlugin } from "@morino/sdk";
import { test } from "nsh/test";
import { getHostContext } from "@/host/context";
import { installBuiltinPlugins, selectBuiltinPlugins } from "@/plugins/catalog";
import { BUILTIN_CLIENT_PLUGINS } from "@/plugins/catalog.generated";
import {
  getPanelContribution,
  getPanelSpec,
  getPluginDiagnostics,
  getRegisteredPlugins,
  getRustBackends,
  installClientPlugins,
  registerPlugin,
  unregisterClientPluginForTest,
  unregisterPlugin,
  type ClientPluginManifestEntry,
} from "@/plugins/registry";
import { collectLeaves } from "@/surface/model";
import { getActiveStageId, getOpenPanels, getStages, openPanel, resetFrameForTest } from "@/surface/store";

function check(condition: unknown, message: string): asserts condition {
  if (!condition) throw new Error(message);
}

function expectThrows(fn: () => void, substring: string, message: string) {
  let thrown: unknown = null;
  try {
    fn();
  } catch (error) {
    thrown = error;
  }
  if (!thrown) throw new Error(`${message} (did not throw)`);
  const text = thrown instanceof Error ? thrown.message : String(thrown);
  if (!text.includes(substring)) {
    throw new Error(`${message} (expected '${substring}', got '${text}')`);
  }
}

test("single registry unifies hybrid, pure-Rust, and pure-TSX plugins from manifests", () => {
  installBuiltinPlugins();
  try {
    const summaries = getRegisteredPlugins();
    check(summaries.length === 7, `expected 7 built-in plugins, got ${summaries.length}`);
    check(
      summaries.filter((entry) => entry.kind === "hybrid").length === 5,
      "expected 5 hybrid plugins",
    );
    check(
      summaries.filter((entry) => entry.kind === "rust").length === 1,
      "expected 1 pure-Rust plugin",
    );
    check(
      summaries.filter((entry) => entry.kind === "tsx").length === 1,
      "expected 1 pure-TSX plugin",
    );
    check(
      !summaries.some((entry) => entry.id === "settings"),
      "settings is a core capability and must not be registered as a plugin",
    );
    check(
      summaries.some(
        (entry) =>
          entry.id === "sessions" &&
          entry.kind === "hybrid" &&
          entry.source === "tsx" &&
          entry.rustBackendId === "sessions" &&
          entry.capabilities.includes("transcript-projection"),
      ),
      "hybrid plugin must be registered with its manifest id, kind, and backend capabilities",
    );
    check(
      summaries.some(
        (entry) =>
          entry.id === "rust-demo" &&
          entry.kind === "rust" &&
          entry.source === "rust" &&
          entry.rustBackendId === "rust-demo",
      ),
      "pure-Rust plugin must use real manifest id 'rust-demo'",
    );
    check(
      !summaries.some((entry) => entry.id.startsWith("rust:")),
      "legacy 'rust:' prefix must not be used for pure-Rust plugin ids",
    );
    check(
      summaries.some(
        (entry) =>
          entry.id === "sample-pure-tsx" &&
          entry.kind === "tsx" &&
          entry.source === "tsx" &&
          entry.rustBackendId === null &&
          entry.capabilities.length === 0,
      ),
      "pure-TSX plugin must have no Rust backend or capabilities",
    );
    const releaseEntries = selectBuiltinPlugins(BUILTIN_CLIENT_PLUGINS, false);
    check(
      releaseEntries.length === 5 &&
        !releaseEntries.some((entry) => entry.id === "rust-demo" || entry.id === "sample-pure-tsx"),
      `release plugin filter must exclude dev-only plugins, got ${releaseEntries.map((e) => e.id).join(", ")}`,
    );
    check(
      getPanelSpec("file")?.title === "Files",
      "hybrid UI manifest must stay authoritative in TSX",
    );
    check(
      getPanelSpec("morino.files") === null,
      "Rust runtime provider metadata must not register a second TSX panel",
    );
    check(
      getPluginDiagnostics().length === 0,
      `unexpected built-in plugin diagnostics: ${JSON.stringify(getPluginDiagnostics())}`,
    );

    const blocked = definePlugin({
      id: "bad-pure-rust-claim",
      name: "Bad pure Rust claim",
      rustBackend: { id: "rust-demo" },
    });
    registerPlugin(blocked);
    check(
      getPluginDiagnostics().some(
        (entry) =>
          entry.pluginId === blocked.id &&
          entry.message.includes("pure-Rust plugin registered from Rust"),
      ),
      "TSX entry must not claim a pure-Rust backend",
    );
    unregisterPlugin(blocked.id);
  } finally {
    unregisterPlugin("bad-pure-rust-claim");
  }
});

test("unified registry rejects duplicate ids/panels and blocks manifest drift", () => {
  installBuiltinPlugins();
  const baseBackends = getRustBackends();

  try {
    expectThrows(
      () =>
        registerPlugin(
          definePlugin({
            id: "sessions",
            name: "Duplicate Sessions",
          }),
        ),
      "Duplicate registration",
      "duplicate plugin id must throw",
    );

    expectThrows(
      () =>
        registerPlugin(
          definePlugin({
            id: "dup-panel-plugin",
            name: "Duplicate Panel",
            panels: [
              {
                kind: "session",
                slot: "tiling",
                mountMode: "inline",
                title: "Dup",
                icon: "message",
                render: () => null,
              },
            ],
          }),
        ),
      "Duplicate registration",
      "duplicate panel kind must throw",
    );

    // Missing backend for hybrid manifest -> error diagnostic & blocked.
    const missingBackendEntry: ClientPluginManifestEntry = {
      id: "missing-hybrid",
      name: "Missing Hybrid",
      kind: "hybrid",
      capabilities: ["cap-a"],
      panels: [],
      drawers: [],
      ui: definePlugin({
        id: "missing-hybrid",
        name: "Missing Hybrid",
        rustBackend: { id: "missing-hybrid", requiredCapabilities: ["cap-a"] },
      }),
    };
    installClientPlugins([missingBackendEntry], baseBackends);
    check(
      getPluginDiagnostics().some(
        (d) =>
          d.pluginId === "missing-hybrid" &&
          d.level === "error" &&
          d.message.includes("Missing required Rust plugin backend"),
      ),
      "missing hybrid backend must emit error diagnostic",
    );
    unregisterClientPluginForTest("missing-hybrid");

    // Pure-TSX manifest declaring rustBackend -> error diagnostic & blocked.
    const badPureTsx: ClientPluginManifestEntry = {
      id: "bad-pure-tsx",
      name: "Bad Pure TSX",
      kind: "tsx",
      capabilities: [],
      panels: [],
      drawers: [],
      ui: definePlugin({
        id: "bad-pure-tsx",
        name: "Bad Pure TSX",
        rustBackend: { id: "sessions" },
      }),
    };
    installClientPlugins([badPureTsx], baseBackends);
    check(
      getPluginDiagnostics().some(
        (d) =>
          d.pluginId === "bad-pure-tsx" &&
          d.level === "error" &&
          d.message.includes("must not declare rustBackend"),
      ),
      "pure-TSX plugin with rustBackend must emit error diagnostic",
    );
    unregisterClientPluginForTest("bad-pure-tsx");

    // Static panel contract mismatch -> error diagnostic & blocked.
    const driftedPanel: ClientPluginManifestEntry = {
      id: "drifted-panel",
      name: "Drifted Panel",
      kind: "tsx",
      capabilities: [],
      panels: [
        {
          kind: "drifted-panel-kind",
          surfaceKind: "drifted-panel-kind",
          slot: "tiling",
          mountMode: "retained",
          persisted: true,
          requiresBackend: false,
          occludesNative: false,
          primaryCandidate: false,
          singleton: false,
          listedInSidebar: false,
          closeOrderWeight: 50,
          headerDivider: "hairline",
          dragPolicy: "movable",
          minWidth: 320,
          minHeight: 180,
          icon: "info-circle",
        },
      ],
      drawers: [],
      ui: definePlugin({
        id: "drifted-panel",
        name: "Drifted Panel",
        panels: [
          {
            kind: "drifted-panel-kind",
            slot: "tiling",
            mountMode: "inline",
            title: "Drifted",
            icon: "info-circle",
            render: () => null,
          },
        ],
      }),
    };
    installClientPlugins([driftedPanel], baseBackends);
    check(
      getPluginDiagnostics().some(
        (d) =>
          d.pluginId === "drifted-panel" &&
          d.level === "error" &&
          d.message.includes("mountMode"),
      ),
      "panel contract drift must emit error diagnostic",
    );
    unregisterClientPluginForTest("drifted-panel");

    // Missing / non-pureRust backend for pure-Rust manifest -> error diagnostic.
    const badPureRust: ClientPluginManifestEntry = {
      id: "bad-pure-rust",
      name: "Bad Pure Rust",
      kind: "rust",
      capabilities: ["rust-only"],
      panels: [],
      drawers: [],
      ui: null,
    };
    installClientPlugins([badPureRust], baseBackends);
    check(
      getPluginDiagnostics().some(
        (d) =>
          d.pluginId === "bad-pure-rust" &&
          d.level === "error" &&
          d.message.includes("Missing pure-Rust plugin backend"),
      ),
      "missing pure-Rust backend must emit error diagnostic",
    );
    unregisterClientPluginForTest("bad-pure-rust");

    installClientPlugins([badPureRust], [
      ...baseBackends,
      {
        id: "bad-pure-rust",
        name: "Not Pure",
        pureRust: false,
        capabilities: ["rust-only"],
        panels: [],
        commands: [],
      },
    ]);
    check(
      getPluginDiagnostics().some(
        (d) =>
          d.pluginId === "bad-pure-rust" &&
          d.level === "error" &&
          d.message.includes("not declared pure_rust"),
      ),
      "non-pureRust backend for rust manifest must emit error diagnostic",
    );
    unregisterClientPluginForTest("bad-pure-rust");
  } finally {
    for (const id of [
      "dup-panel-plugin",
      "missing-hybrid",
      "bad-pure-tsx",
      "drifted-panel",
      "bad-pure-rust",
    ]) {
      unregisterClientPluginForTest(id);
    }
  }
});

test("fixed panels reject drag and move policies", async () => {
  installBuiltinPlugins();
  resetFrameForTest();
  registerPlugin(
    definePlugin({
      id: "fixed-drag-plugin",
      name: "Fixed drag plugin",
      panels: [
        {
          kind: "fixed-drag-panel",
          title: "Fixed",
          icon: "dots",
          slot: "tiling",
          mountMode: "inline",
          dragPolicy: "fixed",
          render: () => null,
        },
      ],
    }),
  );
  try {
    const fixed = openPanel("fixed-drag-panel", null, "leaf-1", "fixed-drag:1");
    check(fixed !== null, "fixed panel opened");
    const accepted = await getHostContext().actions.dispatch({
      type: "BeginTabDrag",
      resource: fixed.id,
    });
    check(!accepted, "fixed panel accepted a tab drag");
    check(getPanelContribution("fixed-drag-panel") !== null, "fixed contribution registered");
  } finally {
    unregisterPlugin("fixed-drag-plugin");
    resetFrameForTest();
  }
});

test("opening a subagent panel with appendToStage splits into current stage and deduplicates", async () => {
  installBuiltinPlugins();
  resetFrameForTest();
  try {
    const parentResource = `session:${JSON.stringify({
      workspace: { backend: "local", workspace: "ws-1" },
      session: "parent-1",
    })}`;
    const childResource = `subagent:${JSON.stringify({
      session: { workspace: { backend: "local", workspace: "ws-1" }, session: "parent-1" },
      selector: {
        kind: "child",
        owner_session_uuid: "owner-1",
        provider_id: "claude",
        run_id: "run-1",
      },
    })}`;
    const parent = openPanel("session", null, "leaf-1", parentResource);
    const stageBefore = getActiveStageId();
    const countBefore = getOpenPanels().length;
    const ok = await getHostContext().actions.dispatch({
      type: "OpenPanel",
      kind: "subagent",
      resource: childResource,
      placement: "appendToStage",
    });
    check(ok, "OpenPanel for subagent should succeed");
    const stagesAfter = getStages();
    check(stagesAfter.length === 1, `expected subagent to stay in current stage, got ${stagesAfter.length} stages`);
    check(getActiveStageId() === stageBefore, "active stage must not change");
    const leaves = collectLeaves(stagesAfter[0]!.root);
    check(leaves.length === 2, `expected 2 split leaves in current stage, got ${leaves.length}`);
    const panelsAfter = getOpenPanels();
    check(
      panelsAfter.length === countBefore + 1,
      `expected ${countBefore + 1} open panels, got ${panelsAfter.length}`,
    );
    const subPanel = panelsAfter.find((p) => p.kind === "subagent");
    check(Boolean(subPanel), "subagent panel must exist");
    check(subPanel!.resourceKey === childResource, `unexpected resourceKey: ${subPanel!.resourceKey}`);
    check(parent.id !== subPanel!.id, "parent and subagent must be distinct panels");

    // Re-opening the same child focuses the existing panel without creating a duplicate.
    const okAgain = await getHostContext().actions.dispatch({
      type: "OpenPanel",
      kind: "subagent",
      resource: childResource,
      placement: "appendToStage",
    });
    check(okAgain, "re-opening subagent should succeed");
    check(getOpenPanels().length === countBefore + 1, "re-opening same subagent must deduplicate");
    check(collectLeaves(getStages()[0]!.root).length === 2, "re-opening must not add a third split leaf");
  } finally {
    resetFrameForTest();
  }
});
