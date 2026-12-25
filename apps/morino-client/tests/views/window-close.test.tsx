import { open, test } from "nsh/test";

test("native window close choice closes the main window after approval", async () => {
  const app = await open("../../App.tsx", { width: 1180, height: 780, platform: "macos" });
  await app.waitFor("id:session-mounts-1");
  if (!app.windowIds().includes("main")) throw new Error("main window missing");
  await app.window("main").pressClose();
  await app.waitFor("id:close-choice-dialog");
  await app.press("id:close-choice-close");
  await app.waitUntil(() => app.window("main").state() === null, { timeout: 5000 });
});
