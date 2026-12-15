// Smoke-test a packaged NimblePost CLI in a headless environment without display variables.
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { createHash } from 'node:crypto';
import {
  existsSync,
  lstatSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  rmSync,
  statSync,
  writeFileSync,
} from 'node:fs';
import { createServer } from 'node:http';
import { tmpdir } from 'node:os';
import { basename, dirname, join, resolve } from 'node:path';
import { binaryName, packageFiles } from './package-cli.mjs';

const supplied = process.argv[2];
assert(supplied, 'Pass a packaged CLI directory or the nimblepost executable');
const target = resolve(supplied);
let binary;
if (statSync(target).isDirectory()) {
  const manifest = join(target, 'SHA256SUMS');
  assert(lstatSync(manifest).isFile(), 'Invalid SHA256SUMS file');
  const remaining = new Set(packageFiles);
  const lines = readFileSync(manifest, 'utf8').replace(/\r?\n$/, '').split(/\r?\n/);
  for (const line of lines) {
    const match = /^([a-f0-9]{64}) {2}(.+)$/.exec(line);
    assert(match && remaining.delete(match[2]), 'Invalid SHA256SUMS entry');
    const [, digest, name] = match;
    const path = join(target, name);
    assert(lstatSync(path).isFile(), `Expected a regular package file: ${name}`);
    const actual = createHash('sha256').update(readFileSync(path)).digest('hex');
    assert.equal(actual, digest, `Checksum mismatch for ${name}`);
  }
  assert.equal(remaining.size, 0, 'Invalid SHA256SUMS: missing package entries');
  binary = join(target, binaryName);
} else {
  binary = target;
}
assert(existsSync(binary), `CLI executable not found: ${binary}`);

const workspace = mkdtempSync(join(tmpdir(), 'nimblepost-cli-headless-'));
const collection = join(workspace, 'api');
const reportDirectory = process.argv[3] ? resolve(process.argv[3]) : join(workspace, 'reports');
mkdirSync(join(collection, 'environments'), { recursive: true });
mkdirSync(reportDirectory, { recursive: true });
writeFileSync(
  join(collection, 'opencollection.yml'),
  "opencollection: '1.0.0'\ninfo: {name: Headless CLI smoke}\n",
);
writeFileSync(
  join(collection, 'environments/ci.yml'),
  'name: ci\nvariables:\n  - name: token\n    secret: true\n    type: string\n',
);
writeFileSync(
  join(collection, 'smoke.yml'),
  JSON.stringify({
    info: { name: 'Smoke <check> & "quoted"', type: 'http' },
    http: {
      method: 'GET',
      url: '{{baseUrl}}/health',
      headers: [{ name: 'Authorization', value: 'Bearer {{token}}' }],
    },
    runtime: {
      assertions: [{ expression: 'response.status', operator: 'eq', value: '200' }],
    },
  }),
);

const token = 'np026-headless-smoke-token-7c1f';
let authorization = null;
const server = createServer((request, response) => {
  if (request.url === '/health') {
    authorization = request.headers.authorization;
    response.writeHead(200, { 'Content-Type': 'application/json' });
    response.end('{"ok":true}');
  } else {
    response.writeHead(404);
    response.end();
  }
});
await new Promise((resolveListen) => server.listen(0, '127.0.0.1', resolveListen));
const { port } = server.address();
const jsonPath = join(reportDirectory, 'result.json');
const junitPath = join(reportDirectory, 'junit.xml');
const htmlPath = join(reportDirectory, 'report.html');
function runCli(args, options) {
  return new Promise((resolveRun, rejectRun) => {
    const child = spawn(binary, args, { ...options, stdio: ['ignore', 'pipe', 'pipe'] });
    let stdout = '';
    let stderr = '';
    child.stdout.setEncoding('utf8');
    child.stderr.setEncoding('utf8');
    child.stdout.on('data', (chunk) => { stdout += chunk; });
    child.stderr.on('data', (chunk) => { stderr += chunk; });
    child.once('error', rejectRun);
    child.once('close', (status, signal) => resolveRun({ status, signal, stdout, stderr }));
  });
}
try {
  const result = await runCli(
    [
      'run-collection',
      collection,
      '--env',
      'ci',
      '--var',
      `baseUrl=http://127.0.0.1:${port}`,
      '--secret-env',
      'token=NIMBLEPOST_SMOKE_TOKEN',
      '--report',
      `json:${jsonPath}`,
      '--report',
      `junit:${junitPath}`,
      '--report',
      `html:${htmlPath}`,
    ],
    {
      cwd: workspace,
      env: {
        ...process.env,
        NIMBLEPOST_SMOKE_TOKEN: token,
        DISPLAY: '',
        WAYLAND_DISPLAY: '',
        XDG_RUNTIME_DIR: '',
      },
      windowsHide: true,
    },
  );
  assert.equal(result.status, 0, `CLI failed (${result.status}): ${result.stderr}`);
  assert.equal(authorization, `Bearer ${token}`, 'CLI did not send the runtime secret');
  const stdout = JSON.parse(result.stdout);
  assert.equal(stdout.status, 'passed');
  assert.equal(stdout.executed, 1);
  assert.equal(stdout.results[0].name, 'Smoke <check> & "quoted"');
  const jsonReport = JSON.parse(readFileSync(jsonPath, 'utf8'));
  assert.deepEqual(jsonReport, stdout);
  const junit = readFileSync(junitPath, 'utf8');
  assert.match(junit, /<testsuites name="NimblePost" tests="1" failures="0" errors="0" skipped="0"/);
  assert.match(junit, /&lt;check&gt; &amp; &quot;quoted&quot;/);
  assert.doesNotMatch(junit, /<check>/);
  const html = readFileSync(htmlPath, 'utf8');
  assert.match(html, /^<!doctype html>/);
  assert.match(html, /default-src 'none'; style-src 'unsafe-inline'/);
  assert.match(html, /Smoke &lt;check&gt; &amp; &quot;quoted&quot;/);
  assert.doesNotMatch(html, /<check>/);
  for (const content of [result.stdout, result.stderr, readFileSync(jsonPath, 'utf8'), junit, html]) {
    assert.ok(!content.includes(token), 'Runtime token leaked into a CLI artifact');
  }
  console.log(
    `Headless packaged CLI ${basename(binary)} from ${dirname(binary)} ran 1 request and wrote JSON, JUnit and HTML reports without leaking the runtime token.`,
  );
} finally {
  await new Promise((resolveClose) => server.close(resolveClose));
  rmSync(workspace, { recursive: true, force: true });
}
