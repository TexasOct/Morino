import { definePlugin } from "@morino/sdk";
import { test } from "nsh/test";
import { getHostContext } from "@/host/context";
import { installBuiltinPlugins } from "@/plugins/catalog";
import {
  getPanelContribution,
  getPanelSpec,
  getPluginDiagnostics,
  getRegisteredPlugins,
  registerPlugin,
  unregisterPlugin,
} from "@/plugins/registry";
import { openPanel, resetFrameForTest } from "@/surface/store";

function check(condition: unknown, message: string): asserts condition {
  if (!condition) throw new Error(message);
}

test("single registry separates Rust pure entry from TSX hybrid and TSX plugins", () => {
  installBuiltinPlugins();
  try {
    const summaries = getRegisteredPlugins();
    check(
      summaries.some((entry) => entry.id === "sessions" && entry.rustBackendId === "sessions"),
      "hybrid plugin must be registered from TSX with its Rust backend id",
    );
    check(
      summaries.some((entry) => entry.id === "rust:rust-demo" && entry.rustBackendId === "rust-demo"),
      "pure-Rust plugin must come from the Rust entry",
    );
    check(
      summaries.some((entry) => entry.id === "sample-pure-tsx" && entry.rustBackendId === null),
      "pure-TSX plugin must come from the TSX entry",
    );
    check(
      getPanelSpec("file")?.title === "Files",
      "hybrid UI manifest must stay authoritative in TSX",
    );
    check(
      getPanelSpec("morino.files") === null,
      "Rust runtime provider metadata must not register a second TSX panel",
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

test("fixed panels reject drag and move policies", async () => {
  installBuiltinPlugins();
  resetFrameForTest();
  registerPlugin(definePlugin({
    id: "fixed-drag-plugin",
    name: "Fixed drag plugin",
    panels: [{
      kind: "fixed-drag-panel",
      title: "Fixed",
      icon: "dots",
      slot: "tiling",
      mountMode: "inline",
      dragPolicy: "fixed",
      render: () => null,
    }],
  }));
  try {
    const fixed = openPanel("fixed-drag-panel", null, "leaf-1", "fixed-drag:1");
    check(fixed !== null, "fixed panel opened");
    const accepted = await getHostContext().actions.dispatch({ type: "BeginTabDrag", resource: fixed.id });
    check(!accepted, "fixed panel accepted a tab drag");
    check(getPanelContribution("fixed-drag-panel") !== null, "fixed contribution registered");
  } finally {
    unregisterPlugin("fixed-drag-plugin");
    resetFrameForTest();
  }
});
