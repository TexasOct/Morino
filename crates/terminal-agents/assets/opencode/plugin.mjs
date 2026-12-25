import { Plugin } from "@opencode/plugin";

// Register the package with the private server so its ./tui entry is available.
// Only the TUI observer publishes state: mixing server and TUI streams would
// lose selected-session authority and collide sequence numbers.
export default Plugin.define({
  id: "morino-terminal-observer",
  setup() {},
});
