import type { PanelRenderContext } from "@morino/sdk";
import { View } from "nsh";
import { ComposerPanel } from "./composer/ComposerPanel";
import {
  resourceKeyToSessionJson,
  useSessionDemand,
  useSessionSnapshot,
  useSessionVisibility,
} from "./state/store";
import { TranscriptView } from "./transcript/TranscriptView";

/** Retained TSX session panel mounting the virtualized transcript and composer. */
export function SessionPane(props: { ctx: PanelRenderContext }) {
  const sessionKey = () => resourceKeyToSessionJson(props.ctx.instance().resourceKey);
  const snapshot = useSessionSnapshot(sessionKey);

  useSessionDemand(`tsx:${props.ctx.instance().id}`, sessionKey);
  useSessionVisibility(
    sessionKey,
    () => true,
    () => props.ctx.active(),
  );

  return (
    <View
      testID="session-pane"
      class="flex-1 w-full h-full flex-col min-w-0 min-h-0"
    >
      <TranscriptView snapshot={snapshot} host={props.ctx.host} />
      <If when={Boolean(sessionKey())}>
        <ComposerPanel
          sessionKeyJson={() => sessionKey() ?? ""}
          composer={() => snapshot().composer}
          agentMarkKey={() => snapshot().agentMarkKey}
          host={props.ctx.host}
        />
      </If>
    </View>
  );
}
