// OpenAI-compatible fake endpoint: two models, no network, no costs.
// The user text controls it: "/tool NAME {JSON}" calls a tool, "/slow" writes slowly,
// "/wait SECONDS" stays silent first, like a server still loading its model, "/fail" fails. Everything else
// comes back as an echo.

import { createServer } from "node:http";

const textOf = (m) => typeof m.content === "string" ? m.content : (m.content ?? []).map((p) => p.text ?? "").join("\n");

export async function fakeOpenai() {
  const requests = [], keys = new Set();
  const server = createServer(async (req, res) => {
    let body = "";
    try { for await (const chunk of req) body += chunk; } catch { return; } // An injected message aborts this.
    const json = (status, value) => { res.writeHead(status, { "content-type": "application/json" }); res.end(JSON.stringify(value)); };
    keys.add(req.headers.authorization);
    if (req.url.endsWith("/models")) return json(200, { object: "list", data: ["fake-1", "fake-2"].map((id) => ({ id, object: "model" })) });
    if (!body) return json(404, { error: { message: "not found" } }); // The CLI also looks for servers like Ollama.
    const query = JSON.parse(body);
    requests.push(query);
    const usage = { prompt_tokens: 12000, completion_tokens: 20, total_tokens: 12020 };
    if (!query.stream) return json(200, { id: "x", object: "chat.completion", model: query.model, usage, choices: [{ index: 0, finish_reason: "stop", message: { role: "assistant", content: "Title" } }] });

    // The CLI appends notes of its own to the input. The last real input since the last answer counts.
    const answered = query.messages.findLastIndex((m) => m.role === "assistant");
    const fresh = query.messages.slice(answered + 1), results = fresh.filter((m) => m.role === "tool");
    const said = fresh.filter((m) => m.role === "user").map(textOf).findLast((text) => !/^(<system-reminder>|\[Konklave\] The images)/.test(text)) ?? "";
    const order = said.match(/^(?:\[[^\]]*\] )?\/(tool|slow|wait|fail)\b ?(\S*) ?(.*)$/m);
    if (order?.[1] === "fail") return json(400, { error: { message: "failed on purpose", type: "invalid_request_error" } });

    if (order?.[1] === "wait") await new Promise((r) => setTimeout(r, Number(order[2]) * 1000));
    res.writeHead(200, { "content-type": "text/event-stream" });
    const send = (delta, finish_reason = null, extra = {}) => res.write(`data: ${JSON.stringify({ id: `x${requests.length}`, object: "chat.completion.chunk", created: 1, model: query.model, choices: [{ index: 0, delta, finish_reason }], ...extra })}\n\n`);
    if (order?.[1] === "tool" && !results.length) {
      const name = query.tools.map((t) => t.function.name).find((n) => n === order[2] || n.endsWith(`__${order[2]}`)) ?? order[2];
      send({ role: "assistant", tool_calls: [{ index: 0, id: `call_${requests.length}`, type: "function", function: { name, arguments: order[3] || "{}" } }] });
      send({}, "tool_calls", { usage });
    } else {
      const answer = results.length ? `Tool says: ${results.map(textOf).join("\n")}` : order?.[1] === "slow" ? "slowly ".repeat(60) : `Echo: ${said}`;
      for (const word of answer.split(/(?<= )/)) {
        if (res.destroyed) return;
        send({ content: word });
        if (order?.[1] === "slow") await new Promise((r) => setTimeout(r, 80));
      }
      send({}, "stop", { usage });
    }
    res.end("data: [DONE]\n\n");
  });
  await new Promise((done) => server.listen(0, "127.0.0.1", done));
  return { url: `http://127.0.0.1:${server.address().port}/v1`, requests, keys, close: () => { server.closeAllConnections(); server.close(); } };
}
