import { open, test } from "nsh/test";

function check(condition: unknown, message: string): asserts condition {
  if (!condition) throw new Error(message);
}

function selected(app: any, selector: string): boolean {
  return app.accessibility(selector)?.selected === true;
}

test("Settings keeps its mounted state, syncs category, search and material transparency control", async () => {
  const app = await open("../../App.tsx", { width: 1180, height: 780, platform: "macos" });
  await app.waitFor("id:session-mounts-1");
  await app.press("id:open-settings");
  await app.waitFor("id:main-page-settings");
  const mountedBefore = app.count("id:main-page-settings");
  await app.press("id:settings-cat-fonts");
  await app.press("id:toggle-sidebar-search");
  await app.waitFor("id:settings-search");
  check(selected(app, "id:settings-cat-fonts"), "fonts category did not become selected");
  await app.type("id:settings-search", "fonts");
  await app.waitFor("id:settings-search-clear");
  await app.press("id:settings-search-clear");
  await app.waitFor("id:settings-search-clear", { state: "gone" });
  await app.press("id:settings-back");
  await app.waitFor("id:main-page-settings", { state: "gone" });
  await app.press("id:open-settings");
  await app.waitFor("id:main-page-settings");
  check(selected(app, "id:settings-cat-fonts"), "category state did not survive close/reopen");
  await app.press("id:settings-cat-appearance");
  await app.waitFor("id:settings-material-slider");
  check(app.shows("id:settings-material-slider"), "material transparency slider missing");
  check(app.count("id:main-page-settings") === mountedBefore, "settings slot did not stay mounted");
});
