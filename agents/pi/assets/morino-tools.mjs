// Embedded Pi extension that discovers Morino's host-hosted loopback MCP
// tools and registers them as native Pi tools. Returns immediately when the
// daemon did not inject MORINO_MCP_URL / MORINO_MCP_TOKEN (e.g. standalone Pi
// or naming jobs).

const STARTUP_TIMEOUT_MS = 2500;
const MCP_PROTOCOL_VERSION = "2025-03-26";

async function mcpPost(url, token, payload, signal) {
  const response = await fetch(url, {
    method: "POST",
    headers: {
      "Content-Type": "application/json",
      Authorization: `Bearer ${token}`,
    },
    body: JSON.stringify(payload),
    signal,
  });
  if (!response.ok) {
    throw new Error(`Morino MCP HTTP ${response.status}`);
  }
  if (response.status === 202) {
    return null;
  }
  const body = await response.json();
  if (body?.error) {
    throw new Error(body.error.message || `Morino MCP error ${body.error.code}`);
  }
  return body?.result ?? null;
}

export default async function morinoTools(pi) {
  const url = process.env.MORINO_MCP_URL?.trim();
  const token = process.env.MORINO_MCP_TOKEN?.trim();
  if (!url || !token) return;

  let tools;
  try {
    const startupSignal = AbortSignal.timeout(STARTUP_TIMEOUT_MS);
    await mcpPost(
      url,
      token,
      {
        jsonrpc: "2.0",
        id: 1,
        method: "initialize",
        params: {
          protocolVersion: MCP_PROTOCOL_VERSION,
          capabilities: {},
          clientInfo: { name: "morino-pi-bridge", version: "1.0.0" },
        },
      },
      startupSignal,
    );
    await mcpPost(
      url,
      token,
      { jsonrpc: "2.0", method: "notifications/initialized" },
      startupSignal,
    );
    const listed = await mcpPost(
      url,
      token,
      { jsonrpc: "2.0", id: 2, method: "tools/list", params: {} },
      startupSignal,
    );
    tools = Array.isArray(listed?.tools) ? listed.tools : [];
  } catch {
    // A slow or unreachable MCP endpoint must never prevent Pi from starting.
    return;
  }

  let nextCallId = 10;
  for (const tool of tools) {
    if (!tool || typeof tool.name !== "string" || !tool.name) continue;
    const description =
      typeof tool.description === "string" && tool.description.trim()
        ? tool.description.trim()
        : tool.name;
    const parameters =
      tool.inputSchema && typeof tool.inputSchema === "object"
        ? tool.inputSchema
        : { type: "object", properties: {} };

    pi.registerTool({
      name: tool.name,
      label: tool.name,
      description,
      promptSnippet: description,
      parameters,
      async execute(_toolCallId, params, signal) {
        try {
          const result = await mcpPost(
            url,
            token,
            {
              jsonrpc: "2.0",
              id: nextCallId++,
              method: "tools/call",
              params: {
                name: tool.name,
                arguments: params && typeof params === "object" ? params : {},
              },
            },
            signal,
          );
          const content = Array.isArray(result?.content)
            ? result.content
            : [{ type: "text", text: JSON.stringify(result ?? {}) }];
          return {
            content,
            details: result?.structuredContent,
            isError: Boolean(result?.isError),
          };
        } catch (error) {
          return {
            content: [{ type: "text", text: String(error?.message || error) }],
            isError: true,
          };
        }
      },
    });
  }
}
