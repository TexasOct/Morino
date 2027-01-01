import { isTouchCompact, scaleUiFont, TYPE } from "@morino/kit";
import type { HostContext } from "@morino/sdk";
import {
  effect,
  keymap,
  Scroll,
  signal,
  token,
  type InputRef,
  type PasteEvent,
  type ScrollRef,
} from "nsh";
import { Input } from "nsh/base";
import { dispatchSessionCommand } from "../state/store";
import type { ComposerSnapshotDto } from "../state/types";

interface RawSelection {
  anchor: number;
  head: number;
}

interface RawEditorSnapshot {
  text: string;
  selection: RawSelection;
  editable: boolean;
}

interface RawProposal {
  source?: unknown;
  authority_request?: number;
  predecessor?: [number, RawEditorSnapshot] | null;
  request?: {
    request_id?: number;
    text?: string;
    editable?: boolean;
    selection?: RawSelection | null;
  };
}

interface EmittedState {
  requestId: number;
  text: string;
  anchor: number;
  head: number;
  marked: boolean;
}

export interface SourceEditorHandle {
  commitComposition(): void;
  focus(): void;
  sendNow(): boolean;
}

const MAX_PASTE_IMAGE_BYTES = 4 * 1024 * 1024;
const MAX_PASTE_FILES = 16;

export function fileUriToPath(uri: string): string {
  if (!uri.startsWith("file://")) return uri;
  const withoutScheme = uri.startsWith("file://localhost")
    ? uri.slice("file://localhost".length)
    : uri.slice("file://".length);
  try {
    return decodeURIComponent(withoutScheme);
  } catch {
    return withoutScheme;
  }
}

function parseJson(raw: string | null): unknown {
  if (!raw) return null;
  try {
    return JSON.parse(raw);
  } catch {
    return null;
  }
}

function forwardNativeEvent(
  sessionKeyJson: string,
  eventName: "editor" | "send" | "completion" | "attachmentPaste",
  payload: unknown,
  host?: HostContext,
) {
  dispatchSessionCommand(
    {
      type: "composerEditorEvent",
      sessionKeyJson,
      eventName,
      dataJson: JSON.stringify(payload ?? null),
    },
    host,
  );
}

/**
 * Unified cross-platform composer editor built on NSH `<Input multiline>`.
 *
 * Speaks the exact Rust `morino_ui_sessions::composer::{binding,protocol}`
 * snake_case / PascalCase JSON contract (`request_id`, `authority_request`,
 * `predecessor`, `Adopted` / `Changed` / `Rejected` / `Quarantined`),
 * auto-grows without vertical bounce while content fits, and routes keyboard
 * send, `/compact` Enter submit, completion navigation, IME commit, and
 * clipboard attachment paste through NSH APIs.
 */
export function SourceEditor(props: {
  sessionKeyJson: () => string;
  composer: () => ComposerSnapshotDto;
  onFocusChange?: (focused: boolean) => void;
  onHasTextChange?: (hasText: boolean) => void;
  editorRef?: (handle: SourceEditorHandle | null) => void;
  host?: HostContext;
}) {
  const text = signal("");
  const editable = signal(true);
  const composing = signal(false);
  const focused = signal(false);
  const measuredHeight = signal<number | null>(null);

  let inputRef: InputRef | null = null;
  let scrollRef: ScrollRef | null = null;
  let scrollOffsetY = 0;
  let scrollViewportH = 0;
  let currentText = "";
  let currentEditable = true;
  let adoptedSessionKey: string | null = null;
  let adoptedIncarnation: number | null | undefined = undefined;
  let adoptedId: number | null = null;
  let adoptedSource: unknown = null;
  let adoptedAuthority: number | null = null;
  let adoptedProposal: RawProposal | null = null;
  let caret: RawSelection = { anchor: 0, head: 0 };
  let lastEmitted: EmittedState | null = null;
  let lastRejectedId: number | null = null;
  let lastReportedHasText: boolean | null = null;

  const reportHasText = (value: string) => {
    const next = value.trim().length > 0;
    if (next === lastReportedHasText) return;
    lastReportedHasText = next;
    props.onHasTextChange?.(next);
  };

  const emitChanged = (nextText: string, marked: boolean, force = false) => {
    if (adoptedId === null) return;
    if (
      !force &&
      lastEmitted &&
      lastEmitted.requestId === adoptedId &&
      lastEmitted.text === nextText &&
      lastEmitted.anchor === caret.anchor &&
      lastEmitted.head === caret.head &&
      lastEmitted.marked === marked
    ) {
      return;
    }
    lastEmitted = {
      requestId: adoptedId,
      text: nextText,
      anchor: caret.anchor,
      head: caret.head,
      marked,
    };
    forwardNativeEvent(
      props.sessionKeyJson(),
      "editor",
      {
        kind: "Changed",
        request_id: adoptedId,
        current: {
          text: nextText,
          selection: caret,
          editable: currentEditable,
        },
        source: adoptedSource,
        authority_request: adoptedAuthority,
        marked,
      },
      props.host,
    );
  };

  const sendNow = (): boolean => {
    inputRef?.commitComposition();
    if (!currentEditable || adoptedId === null || props.composer().sendPending) {
      return false;
    }
    forwardNativeEvent(
      props.sessionKeyJson(),
      "send",
      {
        kind: "Changed",
        request_id: adoptedId,
        current: {
          text: currentText,
          selection: caret,
          editable: currentEditable,
        },
        source: adoptedSource,
        authority_request: adoptedAuthority,
        marked: false,
      },
      props.host,
    );
    return true;
  };

  const handle: SourceEditorHandle = {
    commitComposition() {
      inputRef?.commitComposition();
    },
    focus() {
      inputRef?.focus();
    },
    sendNow,
  };

  effect(() => {
    props.editorRef?.(handle);
    return () => {
      props.editorRef?.(null);
    };
  });

  // Session-switch reset + Proposal adoption: defer while an IME composition
  // is active so marked text is never interrupted. Reads plain mirrors
  // (`currentText`, `currentEditable`) and defers signal writes into a
  // microtask so NSH does not re-run the reactive graph inside this effect.
  effect(() => {
    const key = props.sessionKeyJson();
    const comp = props.composer();
    const nextIncarnation = comp.incarnation ?? null;
    const sessionChanged = key !== adoptedSessionKey;
    const incarnationChanged = nextIncarnation !== adoptedIncarnation;
    if (sessionChanged || incarnationChanged) {
      adoptedSessionKey = key;
      adoptedIncarnation = nextIncarnation;
      adoptedId = null;
      adoptedSource = null;
      adoptedAuthority = null;
      adoptedProposal = null;
      lastEmitted = null;
      lastRejectedId = null;
      if (sessionChanged) {
        queueMicrotask(() => {
          if (adoptedSessionKey === key && currentText.length === 0) {
            measuredHeight.set(null);
            scrollOffsetY = 0;
            scrollRef?.scrollTo({ y: 0, animated: false });
          }
        });
      }
    }

    const raw = comp.proposalJson;
    if (composing()) return;
    const parsed = parseJson(raw) as RawProposal | null;
    const req = parsed?.request;
    if (!parsed || !req || typeof req.request_id !== "number") {
      if (sessionChanged) {
        currentText = "";
        queueMicrotask(() => {
          if (adoptedSessionKey === key && adoptedId === null) {
            if (text() !== "") text.set("");
            reportHasText("");
          }
        });
      }
      return;
    }
    if (adoptedId === req.request_id) return;

    // Predecessor race check: only reject genuine intervening edits against the
    // exact confirmed owner (`adoptedId === predId`). Defer off the reactive
    // effect and deduplicate per request_id so rejection can never spin-loop.
    if (adoptedId !== null && Array.isArray(parsed.predecessor)) {
      const [predId, predSnap] = parsed.predecessor;
      if (
        adoptedId === predId &&
        (currentText !== predSnap.text || currentEditable !== predSnap.editable)
      ) {
        const rejectedId = req.request_id;
        if (lastRejectedId === rejectedId) return;
        lastRejectedId = rejectedId;
        const snapshotText = currentText;
        const snapshotCaret = caret;
        const snapshotEditable = currentEditable;
        const rejectedSource = parsed.source ?? null;
        const rejectedAuthority =
          typeof parsed.authority_request === "number"
            ? parsed.authority_request
            : null;
        queueMicrotask(() => {
          emitChanged(snapshotText, false, true);
          forwardNativeEvent(
            key,
            "editor",
            {
              kind: "Rejected",
              request_id: rejectedId,
              current: {
                text: snapshotText,
                selection: snapshotCaret,
                editable: snapshotEditable,
              },
              source: rejectedSource,
              authority_request: rejectedAuthority,
              marked: false,
            },
            props.host,
          );
        });
        return;
      }
    }

    lastRejectedId = null;

    const nextText = typeof req.text === "string" ? req.text : "";
    const nextEditable = req.editable !== false;
    const reqSelection = req.selection ?? null;
    const nextCaret: RawSelection = reqSelection ?? {
      anchor: nextText.length,
      head: nextText.length,
    };

    currentText = nextText;
    currentEditable = nextEditable;
    adoptedId = req.request_id;
    adoptedSource = parsed.source ?? null;
    adoptedAuthority =
      typeof parsed.authority_request === "number" ? parsed.authority_request : null;
    adoptedProposal = parsed;
    caret = nextCaret;
    lastEmitted = {
      requestId: req.request_id,
      text: nextText,
      anchor: nextCaret.anchor,
      head: nextCaret.head,
      marked: false,
    };

    const requestId = req.request_id;
    const source = adoptedSource;
    const authorityRequest = adoptedAuthority;
    queueMicrotask(() => {
      if (nextText !== text()) {
        text.set(nextText);
      }
      reportHasText(nextText);
      if (nextEditable !== editable()) {
        editable.set(nextEditable);
      }
      if (nextText.length === 0 && measuredHeight() !== null) {
        measuredHeight.set(null);
        scrollOffsetY = 0;
        scrollRef?.scrollTo({ y: 0, animated: false });
      }
      if (reqSelection) {
        inputRef?.setSelection(reqSelection.anchor, reqSelection.head);
      }
      forwardNativeEvent(
        key,
        "editor",
        {
          kind: "Adopted",
          request_id: requestId,
          current: {
            text: nextText,
            selection: nextCaret,
            editable: nextEditable,
          },
          source,
          authority_request: authorityRequest,
          marked: false,
        },
        props.host,
      );
    });
  });

  // Focus-scoped completion navigation, `/compact` Enter submit, and send shortcut.
  effect(() => {
    const isFocused = focused();
    const isComposing = composing();
    const comp = props.composer();
    const currentText = text();
    if (!isFocused || isComposing) return;

    const unbind: Array<() => void> = [];
    const bindOpts = { when: "always" as const, forFocus: true, overFocused: true };

    const policy = parseJson(comp.completionPolicyJson);
    if (policy !== null) {
      const emitCompletion = (keyName: "Up" | "Down" | "Accept" | "Dismiss") => {
        forwardNativeEvent(
          props.sessionKeyJson(),
          "completion",
          { key: keyName, policy },
          props.host,
        );
      };
      unbind.push(
        keymap.bind("up", () => emitCompletion("Up"), bindOpts),
        keymap.bind("down", () => emitCompletion("Down"), bindOpts),
        keymap.bind("enter", () => emitCompletion("Accept"), bindOpts),
        keymap.bind("tab", () => emitCompletion("Accept"), bindOpts),
        keymap.bind("escape", () => emitCompletion("Dismiss"), bindOpts),
      );
    } else if (currentText.trim() === "/compact") {
      unbind.push(
        keymap.bind(
          "enter",
          () => {
            if (!props.composer().sendDisabled) {
              sendNow();
            }
          },
          bindOpts,
        ),
      );
    }

    const sendStroke =
      comp.sendShortcut?.trim().replace(/-/g, "+") || "mod+enter";
    unbind.push(
      keymap.bind(
        sendStroke,
        () => {
          if (!props.composer().sendDisabled) {
            sendNow();
          }
        },
        bindOpts,
      ),
    );

    return () => {
      for (const remove of unbind) remove();
    };
  });

  const FADE_PAD = 12;
  const FADE_LENGTH = 18;
  const minInnerHeight = () => (isTouchCompact() ? 28 : 40);
  const maxInnerHeight = () => (isTouchCompact() ? 140 : 180);
  const minViewportHeight = () => minInnerHeight() + FADE_PAD * 2;
  const maxViewportHeight = () => maxInnerHeight() + FADE_PAD * 2;
  const inputHeight = () =>
    Math.max(minInnerHeight(), measuredHeight() ?? minInnerHeight());
  const overflowing = () => (measuredHeight() ?? 0) > maxInnerHeight();

  const keepCaretInView = (bounds: { y: number; height: number }) => {
    const caretTop = bounds.y + FADE_PAD;
    const caretBottom = caretTop + Math.max(22, bounds.height);
    const viewH = scrollViewportH > 0 ? scrollViewportH : maxViewportHeight();
    if (caretBottom > scrollOffsetY + viewH - FADE_PAD) {
      const nextY = Math.max(0, caretBottom + FADE_PAD - viewH);
      scrollOffsetY = nextY;
      scrollRef?.scrollTo({ y: nextY, animated: false });
    } else if (caretTop < scrollOffsetY + FADE_PAD) {
      const nextY = Math.max(0, caretTop - FADE_PAD);
      scrollOffsetY = nextY;
      scrollRef?.scrollTo({ y: nextY, animated: false });
    }
  };

  const handlePaste = (e: PasteEvent) => {
    if (!editable() || composing() || !adoptedProposal) return;
    const key = props.sessionKeyJson();
    const proposal = adoptedProposal;
    const snapshot: RawEditorSnapshot = {
      text: text(),
      selection: caret,
      editable: editable(),
    };

    if (e.uris.length > 0) {
      const paths = e.uris.map(fileUriToPath).filter((p) => p.length > 0);
      const tooLarge = paths.length > MAX_PASTE_FILES;
      forwardNativeEvent(
        key,
        "attachmentPaste",
        {
          proposal,
          snapshot,
          files: tooLarge ? [] : paths,
          image: null,
          failure: tooLarge ? "TooLarge" : null,
        },
        props.host,
      );
      return;
    }

    if (e.files.length > 0) {
      const file = e.files[0];
      const mime = file.type || "image/png";
      void file
        .arrayBuffer()
        .then((buf) => {
          const b64 = Buffer.from(new Uint8Array(buf)).toString("base64");
          forwardNativeEvent(
            key,
            "attachmentPaste",
            {
              proposal,
              snapshot,
              files: [],
              image: `data:${mime};base64,${b64}`,
              failure: null,
            },
            props.host,
          );
        })
        .catch(() => {
          forwardNativeEvent(
            key,
            "attachmentPaste",
            {
              proposal,
              snapshot,
              files: [],
              image: null,
              failure: "Unsupported",
            },
            props.host,
          );
        });
      return;
    }

    if (e.tooLarge.length > 0) {
      forwardNativeEvent(
        key,
        "attachmentPaste",
        {
          proposal,
          snapshot,
          files: [],
          image: null,
          failure: "TooLarge",
        },
        props.host,
      );
    }
  };

  return (
    <Scroll
      testID="session-composer-scroll"
      ref={(r) => {
        scrollRef = r;
      }}
      class="w-full flex-none"
      style={{
        minHeight: minViewportHeight(),
        maxHeight: maxViewportHeight(),
      }}
      contentClass="py-[12px]"
      scrollbar={overflowing()}
      bounces={false}
      fadingEdgeLength={{ start: FADE_LENGTH, end: FADE_LENGTH }}
      onScroll={(e) => {
        scrollOffsetY = e.offset.y;
        scrollViewportH = e.size.height;
      }}
    >
      <Input
        testID="session-composer-input"
        ref={(r) => {
          inputRef = r;
        }}
        value={text()}
        placeholder={props.composer().placeholder}
        accessibilityLabel={props.composer().placeholder}
        multiline
        readonly={!editable()}
        submitBehavior="newline"
        returnKeyType="default"
        scrollbar={false}
        pasteBehavior="insert"
        pasteMaxSize={MAX_PASTE_IMAGE_BYTES}
        onFocus={() => {
          focused.set(true);
          props.onFocusChange?.(true);
        }}
        onBlur={() => {
          focused.set(false);
          props.onFocusChange?.(false);
        }}
        onCompositionChange={(e: { composing: boolean }) => {
          composing.set(e.composing);
          emitChanged(text(), e.composing);
        }}
        onChange={(e) => {
          const prev = currentText;
          const delta = e.value.length - prev.length;
          const nextPos = Math.max(0, Math.min(e.value.length, caret.head + delta));
          caret = { anchor: nextPos, head: nextPos };
          currentText = e.value;
          text.set(e.value);
          reportHasText(e.value);
          emitChanged(e.value, composing());
        }}
        onSelectionChange={(e: { start: number; end: number }) => {
          caret = { anchor: e.start, head: e.end };
          emitChanged(currentText, composing());
        }}
        onCaretMove={(e) => {
          if (e.bounds.size.height > 0) {
            keepCaretInView({ y: e.bounds.origin.y, height: e.bounds.size.height });
          }
        }}
        onContentSizeChange={(e) => {
          const nextH = Math.ceil(e.size.height);
          measuredHeight.set(nextH);
          if (nextH > maxInnerHeight() && caret.head >= currentText.length) {
            queueMicrotask(() => {
              const targetY = Math.max(0, nextH + FADE_PAD * 2 - maxViewportHeight());
              scrollOffsetY = targetY;
              scrollRef?.scrollTo({ y: targetY, animated: false });
            });
          }
        }}
        onPaste={handlePaste}
        style={{
          minHeight: minInnerHeight(),
          height: inputHeight(),
          ...scaleUiFont(isTouchCompact() ? 16 : 14.5, isTouchCompact() ? 24 : 22),
          placeholderColor: token("muted-foreground"),
          caretColor: token("foreground"),
          selectionColor: token("text-selection"),
        }}
        class={`w-full bg-transparent ${
          isTouchCompact() ? TYPE.mobileBody : "text-[14.5px] leading-[22px]"
        } text-foreground placeholder:text-muted-foreground`}
      />
    </Scroll>
  );
}
