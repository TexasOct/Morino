import { open, test } from "nsh/test";
import { MorinoPlugins } from "morino-client/native";

function check(condition: unknown, message: string): asserts condition {
  if (!condition) throw new Error(message);
}

test("pure Rust plugin manifest mounts a panel and invokes its backend without TSX plugin code", async () => {
  const app = await open("../../App.tsx", { width: 1180, height: 780, platform: "macos" });
  await app.waitFor("id:session-mounts-1");

  await app.press("id:add-tab-trigger");
  await app.waitFor("Rust Demo");
  await app.press("Rust Demo");
  await app.waitFor("id:rust-plugin-output-rust-demo");

  // Generic Rust plugin host invoked `status` through MorinoPlugins.
  await app.waitUntil(
    () => app.texts("id:rust-plugin-output-rust-demo").join("").includes("rust-demo"),
    { timeout: 5000 },
  );
  check(
    app.texts("id:rust-plugin-output-rust-demo").join("").includes("rust-demo"),
    "Rust backend status was not invoked",
  );

  await app.press("id:rust-plugin-invoke-rust-demo");
  await app.waitUntil(
    () => app.texts("id:rust-plugin-output-rust-demo").join("").includes("rust-demo"),
    { timeout: 5000 },
  );
});


test("real Sessions plugin is registered from TSX and paired with its Rust backend", async () => {
  const sessions = MorinoPlugins.listBackends().find((backend) => backend.id === "sessions");
  check(sessions, "sessions Rust backend not registered");
  check(!sessions.pureRust, "sessions must be registered from TSX");
  check(
    sessions.panels.length === 0,
    "hybrid sessions UI manifest must stay in TSX",
  );
  check(
    sessions.capabilities.includes("transcript-projection"),
    "sessions Rust capabilities missing",
  );
  const rustDemo = MorinoPlugins.listBackends().find((backend) => backend.id === "rust-demo");
  check(rustDemo?.pureRust === true, "rust-demo must be registered from Rust");
  check(
    rustDemo.panels.some((panel) => panel.kind === "rust-demo"),
    "pure-Rust plugin manifest missing",
  );

  const app = await open("../../App.tsx", { width: 1180, height: 780, platform: "macos" });
  await app.waitFor("Ask anything to start a session in this workspace.");
  await app.waitFor("id:session-composer-send");
});
