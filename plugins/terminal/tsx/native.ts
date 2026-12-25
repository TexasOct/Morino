import { nativeComponent } from "nsh";

/**
 * Retained native terminal grid view registered by the Rust host
 * (`morino_ui_terminal::view::COMPONENT`).
 */
export const TerminalGridView = nativeComponent<
  { frame?: object | null; clipboard?: object | null },
  { terminal: unknown }
>("morino/terminal-grid", {
  props: ["frame", "clipboard"],
  events: ["terminal"],
});
