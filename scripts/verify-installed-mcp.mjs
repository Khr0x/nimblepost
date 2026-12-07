// Smoke-test the packaged executable, without using a developer CLI or desktop display.
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { mkdtemp, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { resolve, join } from 'node:path';
import { createInterface } from 'node:readline';

const binary = process.argv[2];
assert(binary, 'Pass the installed NimblePost executable');
const profile = await mkdtemp(join(tmpdir(), 'NimblePost clean profile '));
const child = spawn(resolve(binary), ['mcp', '--profile', profile], {
  cwd: profile, env: { ...process.env, PATH: '', DISPLAY: '', WAYLAND_DISPLAY: '' },
  stdio: ['pipe', 'pipe', 'inherit'], windowsHide: true,
});
const done = new Promise((resolveExit) => {
  child.once('error', error => resolveExit(error.message));
  child.once('close', (code, signal) => resolveExit(signal ?? code));
});
const timer = setTimeout(() => child.kill(), 30000);
const lines = createInterface({ input: child.stdout })[Symbol.asyncIterator]();
let id = 0;
function send(message) { child.stdin.write(JSON.stringify({ jsonrpc: '2.0', ...message }) + '\n'); }
async function call(method, params) {
  send({ id: ++id, method, params });
  for (;;) {
    const line = await lines.next();
    assert(!line.done, 'Server closed stdio before replying');
    const message = JSON.parse(line.value);
    if (message.id !== id) continue;
    assert(!message.error, JSON.stringify(message.error));
    return message.result;
  }
}
try {
  const init = await call('initialize', { protocolVersion: '2025-11-25', capabilities: {}, clientInfo: { name: 'package-check', version: '1' } });
  assert.equal(init.serverInfo.name, 'nimblepost');
  send({ method: 'notifications/initialized' });
  const { tools } = await call('tools/list', {});
  assert(tools.some(t => t.name === 'list_workspaces'));
  const workspaces = await call('tools/call', { name: 'list_workspaces', arguments: {} });
  assert.deepEqual(workspaces.structuredContent.workspaces.map(w => w.name), ['My Workspace']);
  child.stdin.end();
  assert.equal(await done, 0);
  console.log(`Installed NimblePost served ${tools.length} MCP tools and listed the clean workspace.`);
} finally {
  clearTimeout(timer);
  child.kill();
  await done;
  await rm(profile, { recursive: true, force: true });
}
