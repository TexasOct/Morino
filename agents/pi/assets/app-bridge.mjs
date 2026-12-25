import liveness from "./liveness.mjs";
import subagents from "./subagents_bridge.mjs";
import observe from "./observer-parent.mjs";
import registerChildren from "./subagents-registration.mjs";

// Morino passes this file explicitly to Pi; no ambient extension discovery.
export default function appBridge(pi) {
  liveness(pi);
  subagents(pi, observe(pi, registerChildren));
}
