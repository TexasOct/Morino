import { TYPE, WaveDots } from "@morino/kit";
import { cleanup, signal, Text, View } from "nsh";

/** Formats elapsed whole seconds matching Rust `work_time::whole_duration_text`. */
export function formatWholeSeconds(totalSec: number): string {
  const sec = Math.max(0, Math.floor(totalSec));
  if (sec >= 3600) {
    return `${Math.floor(sec / 3600)}h ${Math.floor((sec % 3600) / 60)}m ${sec % 60}s`;
  }
  if (sec >= 60) {
    return `${Math.floor(sec / 60)}m ${sec % 60}s`;
  }
  return `${sec}s`;
}

/** Live elapsed clock with wave-dots pill for running turns or compact inline readout. */
export function LiveWorkClock(props: { initialMs: () => number; pill?: boolean }) {
  const startedAt = Date.now() - props.initialMs();
  const sampleSec = () => Math.max(0, Math.floor((Date.now() - startedAt) / 1000));
  const elapsedSec = signal(sampleSec());
  const timer = setInterval(() => {
    const next = sampleSec();
    if (next !== elapsedSec()) elapsedSec.set(next);
  }, 100);
  cleanup(() => clearInterval(timer));
  return (
    <If
      when={props.pill !== false}
      else={
        <Text class={`${TYPE.secondary} text-muted-foreground`} style={{ fontVariant: ["tabular-nums"] }}>
          {formatWholeSeconds(elapsedSec())}
        </Text>
      }
    >
      <View
        testID="session-working-pill"
        class="flex-row items-center self-start px-[12px] py-[4px] gap-[8px] rounded-full bg-primary/10 border border-primary/20"
      >
        <WaveDots dotSize={4} trackHeight={14} active />
        <Text
          class={`${TYPE.secondary} text-primary`}
          style={{ fontVariant: ["tabular-nums"] }}
        >
          {formatWholeSeconds(elapsedSec())}
        </Text>
      </View>
    </If>
  );
}
