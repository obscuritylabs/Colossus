import assert from "node:assert/strict";
import { promises as fs } from "node:fs";
import { homedir, tmpdir } from "node:os";
import { dirname, join } from "node:path";
import test from "node:test";
import {
  openPreview,
  preparePreviewDirectories,
} from "./preview-model-cards.mjs";

async function close(server) {
  await new Promise((resolve, reject) => {
    server.close((error) => (error ? reject(error) : resolve()));
  });
}

test("the loopback demo keeps its connection and supports both streaming settings after a restart", async (t) => {
  // Windows temporary directories can grant other users replacement rights.
  const parent =
    process.platform === "win32"
      ? (process.env.COLOSSUS_NATIVE_TEST_ROOT ?? homedir())
      : tmpdir();
  const profile = await fs.mkdtemp(join(parent, "colossus model preview-"));
  t.after(() => fs.rm(profile, { recursive: true, force: true }));
  const layout = await preparePreviewDirectories(profile);
  const { root, workspace, home, workflows, temp } = layout;
  assert.deepEqual(await fs.readdir(profile), [".colossus-model-card-preview"]);
  for (const directory of [workspace, home, workflows, temp]) {
    assert.equal(dirname(directory), root);
  }
  const first = await openPreview(root);
  try {
    assert.deepEqual(await fs.readdir(workspace), []);
    await assert.rejects(openPreview(root), { code: "EADDRINUSE" });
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

  assert.deepEqual(await preparePreviewDirectories(profile), layout);
  const restarted = await openPreview(root);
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
    const { id, choices } = await complete.json();
    assert.match(id, /\S/u);
    assert.equal(choices[0].finish_reason, "stop");
    assert.match(
      choices[0].message.content,
      /demo\/long-context\. Output limit 2048\. Streaming off/,
    );

    const streamed = await turn(true);
    assert.equal(streamed.status, 200);
    assert.equal(streamed.headers.get("content-type"), "text/event-stream");
    const frames = (await streamed.text()).split(/\r?\n\r?\n/u);
    assert.equal(frames.pop(), "");
    assert.equal(frames.pop(), "data: [DONE]");
    const chunks = frames.map((frame) => {
      assert.ok(frame.startsWith("data: "));
      return JSON.parse(frame.slice("data: ".length));
    });
    assert.ok(chunks.length > 0);
    assert.match(chunks[0].id, /\S/u);
    for (const chunk of chunks) {
      assert.equal(chunk.id, chunks[0].id);
    }
    const streamedChoices = chunks.flatMap((chunk) => chunk.choices);
    assert.equal(streamedChoices.at(-1).finish_reason, "stop");
    assert.match(
      streamedChoices.map((choice) => choice.delta.content ?? "").join(""),
      /demo\/long-context\. Output limit 2048\. Streaming on/,
    );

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

  // Losing the key file must never replace the identity of a retained journal.
  await fs.writeFile(join(home, "state.redb"), "retained journal");
  const stateFile = join(root, "preview-state.json");
  await fs.unlink(stateFile);
  await assert.rejects(openPreview(root), /state|journal/i);
  await assert.rejects(fs.stat(stateFile), { code: "ENOENT" });

  // A linked workspace would make the private home visible to the TUI again.
  await fs.rmdir(workspace);
  await fs.symlink(home, workspace, "junction");
  await assert.rejects(preparePreviewDirectories(profile), /preview/i);
});
