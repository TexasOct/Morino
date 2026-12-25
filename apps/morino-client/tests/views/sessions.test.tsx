import { open, test } from "nsh/test";

test("fresh workspace shows the shared Rust empty draft without a placeholder panel", async () => {
  const app = await open("./fixtures/SessionWorkspaceHarness.tsx", { width: 1180, height: 780 });
  await app.waitFor("id:session-empty-draft");
  if (app.count("id:session-mounts-1") !== 0) {
    throw new Error("placeholder session wrapper must not be mounted");
  }
});
