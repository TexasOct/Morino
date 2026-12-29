import { open, test } from "nsh/test";

test("connected project without workspaces shows workspace-creation guide instead of session draft", async () => {
  const app = await open("./fixtures/NoWorkspaceHarness.tsx", { width: 1180, height: 780 });
  await app.waitFor("id:surface-no-workspaces-empty");
  await app.waitFor("id:empty-create-workspace");
  if (app.count("id:session-empty-draft") !== 0) {
    throw new Error("session draft must not be rendered when no workspace is active");
  }
  await app.press("id:empty-create-workspace");
  await app.waitFor("id:project-action-dialog");
  await app.waitFor("id:project-action-input");
  await app.waitFor("OneHOT");
  if (!app.shows("Project: OneHOT") && !app.shows("项目: OneHOT")) {
    throw new Error("expected create-workspace dialog to identify project OneHOT");
  }
});
