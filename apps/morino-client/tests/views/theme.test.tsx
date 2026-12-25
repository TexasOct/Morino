import { open, test } from "nsh/test";
import { MorinoPreferences } from "morino-client/native";

test("TSX setTheme applies Rust theme tokens for the selected preset", async () => {
  const blue = MorinoPreferences.themeTokens("blue");
  const primary = blue.colors.find((color) => color.name === "primary");
  const pane = blue.colors.find((color) => color.name === "pane");
  const border = blue.colors.find((color) => color.name === "border");
  if (!primary || !pane || !border) throw new Error("blue theme tokens missing");
  if (primary.light === "#1c1c1eff") throw new Error("blue preset kept original primary");
  const app = await open("./fixtures/ThemeHarness.tsx", { width: 420, height: 220 });
  await app.waitFor("id:theme-primary");
  const primaryText = app.texts("id:theme-primary").join("").trim();
  const paneText = app.texts("id:theme-pane").join("").trim();
  const borderText = app.texts("id:theme-border").join("").trim();
  if (primaryText !== primary.light) {
    throw new Error(`primary token ${primaryText} != Rust ${primary.light}`);
  }
  if (paneText !== pane.light) {
    throw new Error(`pane token ${paneText} != Rust ${pane.light}`);
  }
  if (borderText !== border.light) {
    throw new Error(`border token ${borderText} != Rust ${border.light}`);
  }
});
