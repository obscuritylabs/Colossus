// Deterministic OpenAI-compatible provider for the source Compose acceptance lane.
const assert = require('node:assert/strict');
const fs = require('node:fs');
const http = require('node:http');
const path = require('node:path');
const endpoint = 'http://127.0.0.1:18972';

const expected = marker => 'Evaluator returned ' + [...marker].reverse().join('');

function configure() {
  const file = path.join(__dirname, '.local/material/controller/config.json');
  const config = JSON.parse(fs.readFileSync(file, 'utf8'));
  assert(config.chat.code_evaluator);
  const runtime = config.chat.projects.local.runtime;
  assert.equal(runtime.providers.profiles.main.kind, 'echo');
  runtime.providers.profiles.main = {kind: 'open_ai_compatible', baseUrl: endpoint + '/v1'};
  runtime.models.profiles.main.model = 'compose-cell-test';
  runtime.sandbox.networkDestinations.push(endpoint);
  fs.writeFileSync(file, JSON.stringify(config));
}

function completion(body) {
  const marker = JSON.stringify(body.messages.filter(message => message.role === 'user'))
    .match(/Compose smoke [a-f0-9-]{36}/)?.[0];
  const tool = body.messages.findLast(message => message.role === 'tool');
  if (tool) {
    assert(marker && tool.tool_call_id === 'compose-code-cell');
    assert(JSON.stringify(tool.content).includes(expected(marker)), 'missing evaluator output');
    return {delta: {content: expected(marker)}, finish_reason: 'stop'};
  }
  if (!body.tools?.length) return {delta: {content: 'Compose verification'}, finish_reason: 'stop'};
  assert(marker);
  assert.deepEqual(body.tools.map(tool => tool.function.name), ['code_exec']);
  const code = 'const result = await tools.call("echo", {text: ' + JSON.stringify(marker) +
    '}); return "Evaluator returned " + [...result.output].reverse().join("");';
  return {delta: {tool_calls: [{index: 0, id: 'compose-code-cell', type: 'function',
    function: {name: 'code_exec', arguments: JSON.stringify({code})}}]}, finish_reason: 'tool_calls'};
}

if (require.main === module) {
  if (process.argv[2] === '--configure') configure();
  else http.createServer(async (req, res) => {
    try {
      assert.equal(req.method, 'POST');
      assert.equal(req.url, '/v1/chat/completions');
      let body = '';
      for await (const chunk of req) {
        body += chunk;
        assert(Buffer.byteLength(body) < 1024 * 1024);
      }
      const choice = completion(JSON.parse(body));
      res.writeHead(200, {'Content-Type': 'text/event-stream'});
      res.end('data: ' + JSON.stringify({id: 'compose-test', choices: [{index: 0, ...choice}]}) + '\n\ndata: [DONE]\n\n');
    } catch {
      res.writeHead(422).end('Unexpected Compose model request');
    }
  }).listen(18972, '127.0.0.1');
}

module.exports = {expected};
