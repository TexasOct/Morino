import { test } from "nsh/test";
import {
  getCachedAttachmentDataUri,
  getCachedImageDataUri,
  getEmptyDraftText,
  getMediaCacheStatsForTest,
  isRowExpanded,
  pruneSessionUiState,
  setEmptyDraftText,
  setSessionsBridgeAdapter,
  toggleRowExpanded,
} from "../../../../plugins/sessions/views/state/store";
import { createMockSessions } from "../../../../plugins/sessions/tests/views/harness";

function assert(cond: unknown, msg: string): asserts cond {
  if (!cond) throw new Error(msg);
}

test("sessions media cache enforces byte budget, skips oversized items, and prunes evicted sessions", () => {
  const mock = createMockSessions();
  const payloadByKey = new Map<string, string>();
  mock.adapter.imageDataUri = (sessionKeyJson, sectionKey) =>
    payloadByKey.get(`${sessionKeyJson}\0${sectionKey}`) ?? null;
  mock.adapter.composerAttachmentDataUri = (sessionKeyJson, attachmentId) =>
    payloadByKey.get(`${sessionKeyJson}\0${attachmentId}`) ?? null;
  setSessionsBridgeAdapter(mock.adapter);

  try {
    // Oversized item (> 6 MB UTF-16 = > 3M chars) must be returned without being retained.
    const huge = "x".repeat(3_200_000);
    payloadByKey.set("s0\0big", huge);
    const gotHuge = getCachedImageDataUri("s0", "big");
    assert(gotHuge === huge, "oversized image should still be returned");
    assert(
      getMediaCacheStatsForTest().imageEntries === 0 &&
        getMediaCacheStatsForTest().imageBytes === 0,
      "oversized image must not be retained in cache",
    );

    // Byte budget (12 MiB UTF-16) evicts oldest entries cleanly.
    const chunk = "a".repeat(2_200_000); // ~4.4 MB UTF-16 each -> 3 entries exceed 12 MiB
    for (let i = 1; i <= 4; i += 1) {
      payloadByKey.set(`s${i}\0img`, chunk);
      getCachedImageDataUri(`s${i}`, "img");
      payloadByKey.set(`s${i}\0att`, chunk);
      getCachedAttachmentDataUri(`s${i}`, "att");
    }
    const stats = getMediaCacheStatsForTest();
    assert(
      stats.imageBytes <= 12 * 1024 * 1024 && stats.imageEntries <= 2,
      `expected image cache <= 12MB and <= 2 entries, got ${stats.imageEntries} entries / ${stats.imageBytes} bytes`,
    );
    assert(
      stats.attachmentBytes <= 12 * 1024 * 1024 && stats.attachmentEntries <= 2,
      `expected attachment cache <= 12MB and <= 2 entries, got ${stats.attachmentEntries} entries / ${stats.attachmentBytes} bytes`,
    );

    // Explicit prune clears disclosures and cached media for a closed session.
    toggleRowExpanded("s4", "row-1");
    assert(isRowExpanded("s4", "row-1"), "row should be expanded");
    pruneSessionUiState("s4");
    assert(!isRowExpanded("s4", "row-1"), "pruned session disclosure should be removed");

    // Disclosure sessions LRU is capped at 32.
    for (let i = 0; i < 40; i += 1) {
      toggleRowExpanded(`lru-${i}`, "row-1");
    }
    assert(
      getMediaCacheStatsForTest().disclosureSessions <= 32,
      `expected <= 32 disclosure sessions, got ${getMediaCacheStatsForTest().disclosureSessions}`,
    );

    // Empty draft workspaces LRU is capped at 32 and empty string removes entry.
    for (let i = 0; i < 40; i += 1) {
      setEmptyDraftText(`ws-${i}`, `draft-${i}`);
    }
    assert(
      getMediaCacheStatsForTest().emptyDraftWorkspaces <= 32,
      `expected <= 32 empty draft workspaces, got ${getMediaCacheStatsForTest().emptyDraftWorkspaces}`,
    );
    assert(getEmptyDraftText("ws-0") === "", "oldest draft workspace should have been evicted");
    assert(getEmptyDraftText("ws-39") === "draft-39", "newest draft workspace should be retained");
    setEmptyDraftText("ws-39", "");
    assert(getEmptyDraftText("ws-39") === "", "setting empty draft text removes entry");
  } finally {
    setSessionsBridgeAdapter(null);
  }
});
