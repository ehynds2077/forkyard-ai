// Run by the opt-in Rust test. This executes the exact shipped extension module.
import assert from 'node:assert/strict';
import { readFileSync, readdirSync, statSync } from 'node:fs';
import { pathToFileURL } from 'node:url';

const hooks = new Map();
let mcp;
const pi = {
  registerMcpServer(name, config) { mcp = { name, config }; },
  on(name, handler) { hooks.set(name, handler); },
};
const { default: extension } = await import(pathToFileURL(process.argv[2]));
extension(pi);
assert.equal(mcp.name, 'forkyard');
assert.equal(mcp.config.command, process.env.FORKYARD_HELPER);
assert.deepEqual(mcp.config.args, ['--mcp']);
assert.equal(mcp.config.env.FORKYARD_CONTROL_TOKEN, 'test-token');
assert.equal(mcp.config.env.FORKYARD_ROLE, process.env.FORKYARD_ROLE);
assert.equal(mcp.config.exposure, 'direct');
assert.equal((await hooks.get('before_agent_start')({ systemPrompt: 'Original' })).systemPrompt, 'Original\nLiteral instructions $(data)');
let toolsExpanded = true;
const ctx = { sessionManager: { getSessionFile: () => '/tmp/pi-session.jsonl' }, isIdle: () => false, ui: { setToolsExpanded(value) { toolsExpanded = value; } } };
await hooks.get('session_start')({}, ctx);
assert.equal(toolsExpanded, false, 'Forkyard sessions collapse Pi tool output');
await hooks.get('message_start')({ message: { role: 'assistant' } }, ctx);
await hooks.get('message_update')({ assistantMessageEvent: { type: 'text_delta', delta: 'Hello ' } }, ctx);
const streamFile = readdirSync(process.env.FORKYARD_HOOK_DIR).sort().at(-1);
const streamId = JSON.parse(readFileSync(process.env.FORKYARD_HOOK_DIR + '/' + streamFile)).forkyardMessageId;
await hooks.get('message_update')({ assistantMessageEvent: { type: 'text_delta', delta: 'Pi' } }, ctx);
await hooks.get('message_end')({ message: { role: 'assistant', stopReason: 'stop', usage: { totalTokens: 420 } } },
  { getContextUsage: () => ({tokens: 400, contextWindow: 2000}) });
assert.deepEqual(JSON.parse(readFileSync(process.env.FORKYARD_USAGE_PATH)), {
  context: {tokens: 400, capacity: 2000, estimated: true, last_request: 420},
});
assert(streamId.startsWith('pi-stream:'));
for (const type of ['agent_start', 'ui_prompt_start', 'ui_prompt_end', 'tool_execution_start', 'tool_execution_update', 'tool_execution_end', 'agent_settled', 'session_shutdown']) {
  assert.equal(await hooks.get(type)({ type, toolCallId: 'call', toolName: 'bash', isError: true }, ctx), undefined, 'Observation must not alter Pi events or approvals');
}
await hooks.get('tool_execution_update')({ type: 'tool_execution_update', toolCallId: 'large', partialResult: { content: [{ type: 'text', text: 'x'.repeat(1100000) }] } }, ctx);
await hooks.get('message_end')({ type: 'message_end', message: { role: 'assistant', stopReason: 'error', errorMessage: 'No credentials' } });
await hooks.get('agent_settled')({ type: 'agent_settled' }, ctx);
await hooks.get('agent_start')({ type: 'agent_start' }, ctx);
await hooks.get('message_end')({ type: 'message_end', message: { role: 'assistant', stopReason: 'stop', content: [{ type: 'text', text: 'From transcript' }] } });
await hooks.get('agent_settled')({ type: 'agent_settled' }, ctx);
assert(!hooks.has('agent_end'), 'Intermediate agent_end is not completion');
const files = readdirSync(process.env.FORKYARD_HOOK_DIR).sort();
assert(files.every(file => file.endsWith('.json')), 'Only complete records published');
const records = files.map(file => {
  const path = process.env.FORKYARD_HOOK_DIR + '/' + file;
  if (process.platform !== 'win32') assert.equal(statSync(path).mode & 0o777, 0o600);
  const data = readFileSync(path);
  assert(data.length <= 1048576);
  return JSON.parse(data);
});
assert.deepEqual(records.map(record => record.type), ['session_start', 'message_update', 'message_update', 'agent_start', 'ui_prompt_start', 'ui_prompt_end', 'tool_execution_start', 'tool_execution_update', 'tool_execution_end', 'agent_settled', 'session_shutdown', 'tool_execution_update', 'agent_settled', 'agent_start', 'agent_settled']);
assert.equal(records[0].session_file, '/tmp/pi-session.jsonl');
assert.equal(records[1].forkyardMessageId, records[2].forkyardMessageId, 'Streaming chunks share a stable message ID');
assert.equal(records[1].assistantMessageEvent.delta, 'Hello ');
assert.equal(records[2].assistantMessageEvent.delta, 'Pi');
assert.equal(records.at(-4).toolCallId, 'large');
assert.equal(records.at(-3).error, 'No credentials');
assert.equal(records.at(-1).error, undefined, 'A recovered error must not fail the session');
