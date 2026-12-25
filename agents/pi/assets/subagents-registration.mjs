import { createRequire } from "node:module";
import { isAbsolute } from "node:path";
import { pathToFileURL } from "node:url";

/** Optional public integration; the observer itself knows no plugin internals. */
export default async function registerChildren(pi, sessionId, path) {
  const source = pi.getAllTools?.().find((tool) => tool.name === "subagent")
    ?.sourceInfo?.path;
  if (typeof source !== "string" || !isAbsolute(source)) return undefined;
  const entry = createRequire(source).resolve(
    "pi-subagents/required-child-extensions",
  );
  const module = await import(pathToFileURL(entry).href);
  if (typeof module.registerRequiredChildExtensions !== "function")
    return undefined;
  return module.registerRequiredChildExtensions({
    sessionId,
    extensions: [{ id: "morino-observer", path }],
  });
}
