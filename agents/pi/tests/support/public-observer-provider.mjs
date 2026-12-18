// Offline fixture computation only. Gates do not inject observer/protocol facts.
import assert from "node:assert/strict";
import { readFileSync, writeFileSync, existsSync } from "node:fs";
import { join } from "node:path";
import { pathToFileURL } from "node:url";

const config = JSON.parse(readFileSync(process.env.MORINO_OBSERVER_FIXTURE_CONFIG, "utf8"));
const { createAssistantMessageEventStream } = await import(pathToFileURL(join(config.sdk, "../pi-ai/dist/index.js")).href);

async function gate(name, signal) {
  writeFileSync(join(config.root, `${name}.entered`), "fixture provider entered", { mode: 0o600 });
  while (!existsSync(join(config.root, `${name}.release`))) {
    if (signal?.aborted) throw new Error("fixture provider aborted");
    assert.ok(Date.now() < config.deadline, `fixture gate expired: ${name}`);
    await new Promise(resolve => setTimeout(resolve, 10));
  }
}

export default function provider(pi) {
  pi.registerProvider("observer-fixture", {
    api: "observer-fixture", baseUrl: "http://unused.invalid", apiKey: "fixture-only",
    models: ["parent", "child", "grandchild"].map(id => ({ id, name: id, reasoning: false, input: ["text"],
      cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 }, contextWindow: 32000, maxTokens: 4096 })),
    streamSimple(model, context, options) {
      const stream = createAssistantMessageEventStream();
      const message = { role: "assistant", api: model.api, provider: model.provider, model: model.id, timestamp: Date.now(),
        content: [], stopReason: "pending", usage: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0, totalTokens: 0,
          cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0, total: 0 } } };
      const text = value => {
        const ix = message.content.length;
        message.content.push({ type: "text", text: "" });
        stream.push({ type: "text_start", contentIndex: ix, partial: message });
        message.content[ix].text = value;
        stream.push({ type: "text_delta", contentIndex: ix, delta: value, partial: message });
        stream.push({ type: "text_end", contentIndex: ix, content: value, partial: message });
      };
      const delegate = (id, agent, asynchronous) => {
        const toolCall = { type: "toolCall", id, name: "subagent", arguments: { agent, task: "Offline observer acceptance", async: asynchronous } };
        const ix = message.content.length;
        message.content.push(toolCall);
        stream.push({ type: "toolcall_start", contentIndex: ix, partial: message });
        stream.push({ type: "toolcall_delta", contentIndex: ix, delta: JSON.stringify(toolCall.arguments), partial: message });
        stream.push({ type: "toolcall_end", contentIndex: ix, toolCall, partial: message });
        message.stopReason = "toolUse";
      };
      const result = id => context.messages.some(m => m.role === "toolResult" && m.toolCallId === id);
      queueMicrotask(async () => {
        try {
          stream.push({ type: "start", partial: message });
          if (model.id === "parent" && !result("delegate")) {
            delegate("delegate", "observer-child", config.scenario !== "foreground");
          } else if (model.id === "child" && config.scenario === "nested" && !result("nested-delegate")) {
            text("Direct child live before nested delegation");
            await gate("child", options?.signal);
            delegate("nested-delegate", "observer-grandchild", false);
          } else if (model.id === "grandchild") {
            text("Grandchild live while parent is settled");
            await gate("grandchild", options?.signal);
            text("Observed grandchild fixture response");
            message.stopReason = "stop";
          } else {
            text(model.id === "child" ? "Observed child fixture response" : "Parent fixture done");
            message.stopReason = "stop";
          }
          stream.push({ type: "done", reason: message.stopReason, message });
        } catch (error) {
          message.stopReason = options?.signal?.aborted ? "aborted" : "error";
          message.errorMessage = error.message;
          stream.push({ type: "error", reason: message.stopReason, error: message });
        } finally { stream.end(); }
      });
      return stream;
    },
  });
}
