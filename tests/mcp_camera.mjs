#!/usr/bin/env node
// Small MCP server over stdio that returns an image like Blender does. For tests only.

import { createInterface } from "node:readline";
import { png } from "./client.mjs";

const width = Number(process.env.CAMERA_SIZE ?? 160);
const answers = {
  initialize: (p) => ({ protocolVersion: p.protocolVersion, capabilities: { tools: {} }, serverInfo: { name: "camera", version: "1" } }),
  ping: () => ({}),
  "tools/list": () => ({ tools: [{ name: "snapshot", description: "Returns an image of the current view.", inputSchema: { type: "object", properties: {} } }] }),
  "tools/call": () => ({ content: [{ type: "text", text: `View for ${process.env.CAMERA_NAME ?? "nobody"}` }, { type: "image", data: png(width, width * 0.625).toString("base64"), mimeType: "image/png" }] }),
};
for await (const line of createInterface({ input: process.stdin })) {
  const { id, method, params } = JSON.parse(line);
  if (id === undefined) continue;
  const answer = answers[method];
  console.log(JSON.stringify({ jsonrpc: "2.0", id, ...(answer ? { result: answer(params) } : { error: { code: -32601, message: "unknown" } }) }));
}
