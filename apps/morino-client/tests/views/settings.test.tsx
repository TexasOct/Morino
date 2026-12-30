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
  await app.waitFor("id:titlebar-settings-breadcrumb-group");
  const fontsGroup = app.texts("id:titlebar-settings-breadcrumb-group").join("").trim();
  const fontsActive = app.texts("id:titlebar-settings-breadcrumb-active").join("").trim();
  check(/Interface|界面/.test(fontsGroup), `expected Interface group breadcrumb on fonts, got ${JSON.stringify(fontsGroup)}`);
  check(/Fonts|字体/.test(fontsActive), `expected Fonts active breadcrumb, got ${JSON.stringify(fontsActive)}`);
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
  await app.press("id:settings-cat-about");
  await app.waitUntil(
    () => /Preferences|使用偏好/.test(app.texts("id:titlebar-settings-breadcrumb-group").join("")),
    { timeout: 3000 },
  );
  const aboutActive = app.texts("id:titlebar-settings-breadcrumb-active").join("").trim();
  check(/About|关于/.test(aboutActive), `expected About active breadcrumb, got ${JSON.stringify(aboutActive)}`);
  await app.press("id:settings-cat-appearance");
  await app.waitFor("id:settings-material-slider");
  await app.waitUntil(
    () => /Interface|界面/.test(app.texts("id:titlebar-settings-breadcrumb-group").join("")),
    { timeout: 3000 },
  );
  const appearanceActive = app.texts("id:titlebar-settings-breadcrumb-active").join("").trim();
  check(/Appearance|外观/.test(appearanceActive), `expected Appearance active breadcrumb, got ${JSON.stringify(appearanceActive)}`);
  check(app.shows("id:settings-material-slider"), "material transparency slider missing");
  await app.press("id:settings-theme-preset-violet");
  await app.waitFor("id:settings-theme-intensity-popover");
  await app.waitFor("id:settings-theme-intensity-track");
  const initialLevel = app.texts("id:settings-theme-intensity-value").join("").trim();
  check(initialLevel === "5", `expected initial intensity 5, got ${JSON.stringify(initialLevel)}`);
  await app.drag("id:settings-theme-intensity-track", { x: 80 });
  check(app.shows("id:settings-theme-intensity-popover"), "intensity popover closed after dragging ruler");
  const draggedLevel = Number(app.texts("id:settings-theme-intensity-value").join("").trim());
  check(
    Number.isFinite(draggedLevel) && draggedLevel > 5,
    `expected dragged intensity > 5, got ${JSON.stringify(draggedLevel)}`,
  );
  check(app.count("id:main-page-settings") === mountedBefore, "settings slot did not stay mounted after drag");
  await app.press("id:settings-theme-intensity-default");
  await app.waitUntil(
    () => app.texts("id:settings-theme-intensity-value").join("").trim() === "5",
    { timeout: 3000 },
  );
  check(app.shows("id:settings-theme-intensity-popover"), "intensity popover closed after default reset");
  await app.keyboard.press("escape");
  await app.waitFor("id:settings-theme-intensity-popover", { state: "gone" });
  await app.press("id:settings-theme-preset-original");
  check(app.count("id:main-page-settings") === mountedBefore, "settings slot did not stay mounted");
});
