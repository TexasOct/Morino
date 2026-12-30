import { open, test } from "nsh/test";

function check(condition: unknown, message: string): asserts condition {
  if (!condition) throw new Error(message);
}

test("desktop user messages stay within bubble bounds and clamp overly tall prompts", async () => {
  const app = await open("./fixtures/SessionsUserMessageHarness.tsx", {
    width: 1480,
    height: 980,
    platform: "macos",
  });
  await app.waitFor("id:session-transcript-list");
  await app.waitFor("id:session-user-bubble-short-1");
  await app.waitFor("id:session-user-bubble-long-1");
  await app.waitFor("id:session-user-toggle-long-1");
  await app.waitFor("id:session-user-bubble-tall-narrow-1");
  await app.waitFor("id:session-user-toggle-tall-narrow-1");
  await app.waitFor("id:session-row-assistant-asst-1");
  await app.wait(80);

  const list = app.layout("id:session-transcript-list");
  check(list, "transcript list layout missing");

  // 1. Short user message stays tight and right-aligned with no toggle or scroll viewport.
  const shortRow = app.layout("id:session-row-user-short-1");
  const shortBubble = app.layout("id:session-user-bubble-short-1");
  check(shortRow && shortBubble, "short user message geometry missing");
  check(shortBubble.width < 140, `short bubble stretched too wide: ${shortBubble.width}`);
  check(shortBubble.x >= shortRow.x - 1, "short bubble overflowed left edge");
  check(
    shortBubble.x + shortBubble.width <= shortRow.x + shortRow.width + 1,
    "short bubble overflowed right edge",
  );
  check(app.layout("id:session-user-toggle-short-1") === null, "short message must not show toggle");
  check(app.layout("id:session-user-scroll-short-1") === null, "short message must not wrap in scroll");

  // 2. Wide + tall user message respects 70% cap, never overflows left/right, and collapses to <= 280pt.
  const longRow = app.layout("id:session-row-user-long-1");
  const longBubble = app.layout("id:session-user-bubble-long-1");
  const longScroll = app.layout("id:session-user-scroll-long-1");
  const longContent = app.layout("id:session-user-content-long-1");
  check(longRow && longBubble && longScroll && longContent, "long user message geometry missing");
  check(longRow.width <= 656, `user row escaped reading lane: ${longRow.width}`);
  check(
    longRow.x >= list.x - 1 && longRow.x + longRow.width <= list.x + list.width + 1,
    "user row overflowed transcript list bounds",
  );
  check(
    longBubble.width <= longRow.width * 0.7 + 2,
    `long bubble exceeded 70% maxWidth: ${longBubble.width} > ${longRow.width * 0.7}`,
  );
  check(
    longBubble.x >= longRow.x - 1,
    `long bubble overflowed left edge: bubble.x=${longBubble.x} row.x=${longRow.x}`,
  );
  check(
    longBubble.x + longBubble.width <= longRow.x + longRow.width + 1,
    "long bubble overflowed right edge",
  );
  check(
    longContent.width <= longBubble.width + 1,
    `content wider than bubble: ${longContent.width} > ${longBubble.width}`,
  );
  check(longContent.x >= longBubble.x - 1, "content overflowed bubble left edge");
  check(longScroll.height <= 281, `collapsed viewport too tall: ${longScroll.height}`);
  check(
    longContent.height > longScroll.height + 200,
    `expected tall content to exceed collapsed viewport: ${longContent.height} <= ${longScroll.height}`,
  );
  check(longContent.clipped, "tall collapsed user content must be clipped");

  // Expand long user message.
  await app.press("id:session-user-toggle-long-1");
  await app.waitFor("Show less");
  await app.wait(80);
  const expandedBubble = app.layout("id:session-user-bubble-long-1");
  check(
    expandedBubble && expandedBubble.height > 600,
    `expanded user bubble stayed collapsed: ${expandedBubble?.height}`,
  );
  check(
    expandedBubble.width <= longRow.width * 0.7 + 2 && expandedBubble.x >= longRow.x - 1,
    "expanded user bubble escaped 70% bounds",
  );
  check(
    app.layout("id:session-user-scroll-long-1") === null,
    "expanded user message must drop collapsed scroll viewport",
  );

  // Re-collapse long user message.
  await app.press("id:session-user-toggle-long-1");
  await app.waitFor("Show more");
  await app.wait(80);
  const recollapsedScroll = app.layout("id:session-user-scroll-long-1");
  check(
    recollapsedScroll && recollapsedScroll.height <= 281,
    `re-collapsed viewport too tall: ${recollapsedScroll?.height}`,
  );

  // 3. Narrow tall user message keeps sensible width and clamps height.
  const narrowBubble = app.layout("id:session-user-bubble-tall-narrow-1");
  const narrowScroll = app.layout("id:session-user-scroll-tall-narrow-1");
  check(narrowBubble && narrowScroll, "narrow tall user message geometry missing");
  check(narrowBubble.width >= 60, `narrow tall bubble collapsed width: ${narrowBubble.width}`);
  check(narrowScroll.height <= 281, `narrow tall viewport too tall: ${narrowScroll.height}`);

  // 4. Assistant message is not collapsed.
  const asstRow = app.layout("id:session-row-assistant-asst-1");
  check(asstRow, "assistant row geometry missing");
  check(asstRow.height > 600, `assistant row unexpectedly collapsed: ${asstRow.height}`);
  check(asstRow.width <= 656, `assistant row escaped reading lane: ${asstRow.width}`);
  check(
    app.layout("id:session-user-toggle-asst-1") === null,
    "assistant row must not show user message toggle",
  );
});

test("mobile user messages respect 84% maxWidth, 220pt clamp, and 44pt toggle target", async () => {
  const app = await open("./fixtures/SessionsUserMessageHarness.tsx", {
    width: 390,
    height: 844,
    platform: "ios",
  });
  await app.waitFor("id:session-transcript-list");
  await app.waitFor("id:session-user-bubble-long-1");
  await app.waitFor("id:session-user-toggle-long-1");
  await app.wait(80);

  const row = app.layout("id:session-row-user-long-1");
  const bubble = app.layout("id:session-user-bubble-long-1");
  const scroll = app.layout("id:session-user-scroll-long-1");
  const toggle = app.layout("id:session-user-toggle-long-1");
  check(row && bubble && scroll && toggle, "mobile user message geometry missing");
  check(
    bubble.width <= row.width * 0.84 + 2,
    `mobile bubble exceeded 84% maxWidth: ${bubble.width} > ${row.width * 0.84}`,
  );
  check(bubble.x >= row.x - 1, `mobile bubble overflowed left edge: ${bubble.x} < ${row.x}`);
  check(
    bubble.x + bubble.width <= row.x + row.width + 1,
    "mobile bubble overflowed right edge",
  );
  check(scroll.height <= 221, `mobile collapsed viewport too tall: ${scroll.height}`);
  check(toggle.height >= 44, `mobile toggle target smaller than 44pt: ${toggle.height}`);

  await app.press("id:session-user-toggle-long-1");
  await app.waitFor("Show less");
  await app.wait(80);
  check(
    app.layout("id:session-user-scroll-long-1") === null,
    "mobile expanded user message must drop collapsed scroll viewport",
  );
  await app.press("id:session-user-toggle-long-1");
  await app.waitFor("Show more");
  await app.wait(80);
  const recollapsed = app.layout("id:session-user-scroll-long-1");
  check(
    recollapsed && recollapsed.height <= 221,
    `mobile re-collapsed viewport too tall: ${recollapsed?.height}`,
  );
});
