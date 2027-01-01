import assert from "node:assert/strict";
import http from "node:http";
import test from "node:test";

import morinoTools from "../../assets/morino-tools.mjs";

function startMockMcp(expectedToken) {
  const seen = [];
  const server = http.createServer(async (req, res) => {
    const auth = req.headers.authorization;
    if (auth !== `Bearer ${expectedToken}`) {
      res.writeHead(401, { "Content-Type": "application/json" });
      res.end(JSON.stringify({ error: "unauthorized" }));
      return;
    }
    const chunks = [];
    for await (const chunk of req) chunks.push(chunk);
    const body = JSON.parse(Buffer.concat(chunks).toString("utf8"));
    seen.push(body);
    if (body.method === "notifications/initialized") {
      res.writeHead(202);
      res.end();
      return;
    }
    res.writeHead(200, { "Content-Type": "application/json" });
    if (body.method === "initialize") {
      res.end(
        JSON.stringify({
          jsonrpc: "2.0",
          id: body.id,
          result: { protocolVersion: "2025-03-26", capabilities: { tools: {} } },
        }),
      );
      return;
    }
    if (body.method === "tools/list") {
      res.end(
        JSON.stringify({
          jsonrpc: "2.0",
          id: body.id,
          result: {
            tools: [
              {
                name: "morino_list_workspaces",
                description: "List workspaces",
                inputSchema: { type: "object", properties: {} },
              },
              {
                name: "morino_fail",
                description: "Always errors",
                inputSchema: { type: "object", properties: {} },
              },
            ],
          },
        }),
      );
      return;
    }
    if (body.method === "tools/call") {
      if (body.params?.name === "morino_fail") {
        res.end(
          JSON.stringify({
            jsonrpc: "2.0",
            id: body.id,
            result: {
              content: [{ type: "text", text: "refused" }],
              isError: true,
            },
          }),
        );
        return;
      }
      res.end(
        JSON.stringify({
          jsonrpc: "2.0",
          id: body.id,
          result: {
            content: [{ type: "text", text: '{"workspaces":[]}' }],
            structuredContent: { workspaces: [] },
            isError: false,
          },
        }),
      );
      return;
    }
    res.end(JSON.stringify({ jsonrpc: "2.0", id: body.id, error: { code: -32601, message: "not found" } }));
  });
  return new Promise((resolve) => {
    server.listen(0, "127.0.0.1", () => {
      const addr = server.address();
      resolve({
        url: `http://127.0.0.1:${addr.port}/mcp`,
        seen,
        close: () => new Promise((done) => server.close(done)),
      });
    });
  });
}

test("morino-tools skips registration when env vars are unset", async () => {
  const prevUrl = process.env.MORINO_MCP_URL;
  const prevToken = process.env.MORINO_MCP_TOKEN;
  delete process.env.MORINO_MCP_URL;
  delete process.env.MORINO_MCP_TOKEN;
  try {
    const registered = [];
    await morinoTools({ registerTool: (def) => registered.push(def) });
    assert.equal(registered.length, 0);
  } finally {
    if (prevUrl !== undefined) process.env.MORINO_MCP_URL = prevUrl;
    if (prevToken !== undefined) process.env.MORINO_MCP_TOKEN = prevToken;
  }
});

test("morino-tools discovers and executes MCP tools with Bearer auth", async () => {
  const token = "secret-test-token";
  const mock = await startMockMcp(token);
  const prevUrl = process.env.MORINO_MCP_URL;
  const prevToken = process.env.MORINO_MCP_TOKEN;
  process.env.MORINO_MCP_URL = mock.url;
  process.env.MORINO_MCP_TOKEN = token;
  try {
    const registered = [];
    await morinoTools({ registerTool: (def) => registered.push(def) });
    assert.equal(registered.length, 2);
    const listTool = registered.find((tool) => tool.name === "morino_list_workspaces");
    assert.equal(listTool.promptSnippet, "List workspaces");
    assert.deepEqual(listTool.parameters, { type: "object", properties: {} });

    const ok = await listTool.execute("call-1", { include_archived: true });
    assert.equal(ok.isError, false);
    assert.deepEqual(ok.details, { workspaces: [] });
    assert.equal(ok.content[0].text, '{"workspaces":[]}');

    const failTool = registered.find((tool) => tool.name === "morino_fail");
    const err = await failTool.execute("call-2", {});
    assert.equal(err.isError, true);
    assert.equal(err.content[0].text, "refused");
  } finally {
    await mock.close();
    if (prevUrl === undefined) delete process.env.MORINO_MCP_URL;
    else process.env.MORINO_MCP_URL = prevUrl;
    if (prevToken === undefined) delete process.env.MORINO_MCP_TOKEN;
    else process.env.MORINO_MCP_TOKEN = prevToken;
  }
});
