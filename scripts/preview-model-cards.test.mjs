import assert from "node:assert/strict";
import { promises as fs } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
import { openPreview } from "./preview-model-cards.mjs";

async function close(server) {
  await new Promise((resolve, reject) => {
    server.close((error) => (error ? reject(error) : resolve()));
  });
}

test("the loopback demo keeps its connection and supports both streaming settings after a restart", async (t) => {
  const workspace = await fs.mkdtemp(join(tmpdir(), "colossus-model-preview-"));
  t.after(async () => {
    await fs.rm(join(workspace, "preview-state.json"), { force: true });
    await fs.rmdir(workspace);
  });
  const first = await openPreview(workspace);
  try {
    await assert.rejects(openPreview(workspace), { code: "EADDRINUSE" });
    const response = await fetch(`${first.origin}/v1/models`);
    assert.equal(response.status, 200);
    const { data } = await response.json();
    assert.deepEqual(
      data.map((model) => model.id),
      ["demo/quick", "demo/long-context"],
    );
    assert.deepEqual(data[1].input_modalities, ["text", "image"]);
    assert.equal(data[1].max_output_tokens, 32000);
  } finally {
    await close(first.server);
  }

  const restarted = await openPreview(workspace);
  try {
    assert.equal(restarted.origin, first.origin);
    assert.deepEqual(restarted.state, first.state);
    const turn = (stream) =>
      fetch(`${restarted.origin}/v1/chat/completions`, {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({
          model: "demo/long-context",
          max_tokens: 2048,
          stream,
        }),
      });
    const complete = await turn(false);
    assert.equal(complete.status, 200);
    const { choices } = await complete.json();
    assert.match(
      choices[0].message.content,
      /demo\/long-context\. Output limit 2048\. Streaming off/,
    );

    const streamed = await turn(true);
    assert.equal(streamed.headers.get("content-type"), "text/event-stream");
    const events = await streamed.text();
    assert.match(
      events,
      /demo\/long-context\. Output limit 2048\. Streaming on/,
    );
    assert.match(events, /data: \[DONE\]\n\n$/u);

    const invalid = await turn("auto");
    assert.equal(invalid.status, 400);
    await invalid.text();

    const oversized = await fetch(`${restarted.origin}/v1/chat/completions`, {
      method: "POST",
      body: Buffer.alloc(1024 * 1024 + 1),
    });
    assert.equal(oversized.status, 413);
    await oversized.text();
  } finally {
    await close(restarted.server);
  }
});
