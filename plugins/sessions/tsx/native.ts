import { nativeComponent } from "nsh";

/**
 * Retained native composer input editor registered by the Rust host
 * (`morino_ui_sessions::composer::NATIVE_COMPONENT`).
 */
type ComposerNativeProps = {
  proposal: unknown;
  focused: boolean;
  placeholder: string;
};

type ComposerNativeEvents = {
  composer: unknown;
};

export const ComposerNativeView = nativeComponent<
  ComposerNativeProps,
  ComposerNativeEvents
>("morino/session-composer", {
  props: ["proposal", "focused", "placeholder"],
  events: ["composer"],
});
