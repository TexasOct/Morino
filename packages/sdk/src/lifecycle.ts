import type { CloseChoice, LifecycleEvent } from "morino-plugin-sdk/native";

export type { LifecycleEvent };

/** Decision returned before closing a plugin panel instance. */
export type CloseDecision =
  | { kind: "direct" }
  | { kind: "confirm"; prompt: string }
  | {
      kind: "decide";
      prompt: string;
      /** False or a rejected save keeps the panel open. */
      decide(choice: CloseChoice): boolean | Promise<boolean>;
    };
