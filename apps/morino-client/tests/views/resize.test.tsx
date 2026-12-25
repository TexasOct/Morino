import { open, test } from "nsh/test";

function check(condition: unknown, message: string): asserts condition {
  if (!condition) throw new Error(message);
}

test("sidebar width and sessions height grips resize with style and adjustable semantics", async () => {
  const app = await open("./fixtures/ContentHarness.tsx", {
    width: 1180,
    height: 780,
    platform: "macos",
  });
  await app.waitFor("Content B");
  check(app.accessibility("id:sidebar-resize-grip")?.role === "adjustable", "sidebar grip is adjustable");
  check(app.accessibility("id:sessions-resize-grip")?.role === "adjustable", "sessions grip is adjustable");

  const sidebarBefore = app.layout("id:sidebar")!;
  await app.drag("id:sidebar-resize-grip", { x: 60 });
  const sidebarAfter = app.layout("id:sidebar")!;
  check(sidebarAfter.width >= sidebarBefore.width + 40, "dragging sidebar grip widens sidebar");

  const sessionsBefore = app.layout("id:sidebar-sessions")!;
  await app.drag("id:sessions-resize-grip", { y: -40 });
  const sessionsAfter = app.layout("id:sidebar-sessions")!;
  check(sessionsAfter.height >= sessionsBefore.height + 30, "dragging sessions grip upward grows sessions section");

  const sidebarStyle = app.viewStyle("id:sidebar-resize-grip");
  check(sidebarStyle !== null, "resize grip style is inspectable");
  await app.drag("id:sidebar-resize-grip", { x: -60 });
  await app.drag("id:sessions-resize-grip", { y: 40 });
});
