import { open, test } from "nsh/test";

test("probe git drawer and panel for infinite loop", async () => {
  console.log("STEP 1: open");
  const app = await open("../../App.tsx", { width: 1180, height: 780 });
  await app.waitFor("主线开发");
  console.log("STEP 2: select workspace");
  await new Promise((r) => setTimeout(r, 400));
  try {
    await app.press("通知系统开发");
  } catch {
    await app.press("主线开发");
  }
  await new Promise((r) => setTimeout(r, 400));
  console.log("STEP 3: open drawer");
  await app.press("id:toggle-drawer");
  await app.waitFor("id:files-drawer-host");
  console.log("STEP 4: switch to git drawer");
  await app.press("id:drawer-tab-git-drawer");
  await app.waitFor("id:git-drawer-host");
  await new Promise((r) => setTimeout(r, 500));
  console.log("STEP 5: click drawer commit history");
  try {
    await app.press("提交历史");
    await new Promise((r) => setTimeout(r, 500));
  } catch (e) {
    console.log("drawer history tab:", String(e));
  }
  console.log("STEP 6: close drawer");
  await app.press("id:toggle-drawer");
  await new Promise((r) => setTimeout(r, 200));
  console.log("STEP 7: open git tiling panel");
  await app.press("id:add-tab-trigger");
  await new Promise((r) => setTimeout(r, 200));
  await app.press("打开 Git 窗口");
  await app.waitFor("id:git-panel-host");
  console.log("STEP 8: git tiling panel mounted");
  await new Promise((r) => setTimeout(r, 600));
  console.log("STEP 9: done");
});
