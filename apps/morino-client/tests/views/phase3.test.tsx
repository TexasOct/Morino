import { test } from "nsh/test";
import { MorinoHost, MorinoOcclusion } from "morino-client/native";
import { hostProfile, quantizeWindowGeometry } from "@/state";

function check(condition: unknown, message: string): asserts condition {
  if (!condition) throw new Error(message);
}

async function settle() {
  for (let i = 0; i < 4; i += 1) await Promise.resolve();
}

test("preference and locale projections update reactively from the shared core", async () => {
  const { open } = await import("nsh/test");
  const app = await open("./fixtures/Phase3Harness.tsx", {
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

test("host profile exposes geometry quantum", () => {
  const profile = MorinoHost.hostProfile();
  check(profile.host === "appkit" || profile.host === "gpui", `unexpected host ${profile.host}`);
  const local = hostProfile();
  check(local.geometryQuantum === profile.geometryQuantum, "store host profile drifted");
  if (profile.geometryQuantum > 0) {
    check(quantizeWindowGeometry(1180.4) === Math.round(1180.4 / profile.geometryQuantum) * profile.geometryQuantum, "geometry quantum did not snap");
  } else {
    check(quantizeWindowGeometry(1180.4) === 1180.4, "exact host must not snap geometry");
  }
});

test("occlusion bridge ref-counts acquire and release per reason", async () => {
  MorinoOcclusion.clearReasons();
  MorinoOcclusion.acquire("phase3:overlay");
  MorinoOcclusion.acquire("phase3:overlay");
  MorinoOcclusion.acquire("phase3:dialog");
  check(MorinoOcclusion.activeCount("phase3:overlay") === 2, "same reason must ref-count");
  check(MorinoOcclusion.activeCount("") === 3, "total lease count wrong");
  MorinoOcclusion.release("phase3:overlay");
  check(MorinoOcclusion.activeCount("phase3:overlay") === 1, "partial release cleared too much");
  MorinoOcclusion.release("phase3:overlay");
  check(MorinoOcclusion.activeCount("phase3:overlay") === 0, "final release did not clear");
  check(MorinoOcclusion.activeCount("phase3:dialog") === 1, "other reason was affected");
  MorinoOcclusion.release("phase3:dialog");
  check(MorinoOcclusion.activeCount("") === 0, "all leases should be released");
});
