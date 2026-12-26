import { open, test } from "nsh/test";

function check(condition: unknown, message: string): asserts condition {
  if (!condition) throw new Error(message);
}

test("preference and locale projections update reactively from the shared core", async () => {
  const app = await open("./fixtures/PreferencesHarness.tsx", {
    width: 640,
    height: 420,
    platform: "macos",
  });
  await app.waitFor("id:prefs-ui-family");
  check(app.texts("id:live-resize").join("") === "false", "live resize should start settled");
  check(app.texts("id:env-lang").join("").length > 0, "system environment language missing");
  await app.press("id:load-fonts");
  await app.waitUntil(() => app.texts("id:font-count").join("") !== "-1", { timeout: 3000 });
  check(Number.isFinite(Number(app.texts("id:font-count").join(""))), "font families promise did not resolve");
  check(app.shows("id:locale-title"), "locale title missing");
  const initialLocaleTitle = app.texts("id:locale-title").join("");
  check(
    initialLocaleTitle.includes("Settings") || initialLocaleTitle.includes("设置"),
    `initial locale title wrong: ${initialLocaleTitle}`,
  );

  await app.press("id:set-fonts");
  await app.waitUntil(() => app.texts("id:prefs-ui-family").join("") === "Inter", { timeout: 3000 });
  await app.waitUntil(
    () => app.texts("id:prefs-terminal-family").join("") === "JetBrains Mono",
    { timeout: 3000 },
  );
  await app.waitUntil(
    () => app.texts("id:prefs-file-family").join("") === "JetBrains Mono",
    { timeout: 3000 },
  );
  const lineHeight = Number(app.texts("id:prefs-line-height").join(""));
  check(lineHeight > 1, "line height scale missing from snapshot");

  await app.press("id:set-zh");
  await app.waitUntil(() => app.texts("id:locale-title").join("").includes("设置"), { timeout: 3000 });
  await app.press("id:set-en");
  await app.waitUntil(() => app.texts("id:locale-title").join("").includes("Settings"), { timeout: 3000 });
  await app.press("id:reset-fonts");
});
