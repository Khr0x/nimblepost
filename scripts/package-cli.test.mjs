import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import {
  chmodSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  rmSync,
  statSync,
  symlinkSync,
  writeFileSync,
} from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { parse } from 'yaml';
import { packageCli } from './package-cli.mjs';

const executableName = process.platform === 'win32' ? 'nimblepost.exe' : 'nimblepost';
const hash = (path) => createHash('sha256').update(readFileSync(path)).digest('hex');

test('CLI packaging includes the binary, license, checksums and archive', () => {
  const root = mkdtempSync(join(tmpdir(), 'nimblepost-cli-package-'));
  try {
    mkdirSync(join(root, 'bins/cli'), { recursive: true });
    const binary = join(root, 'nimblepost');
    writeFileSync(binary, '#!/bin/sh\necho fixture\n');
    chmodSync(binary, 0o755);
    writeFileSync(join(root, 'LICENSE'), 'license fixture\n');
    writeFileSync(join(root, 'THIRD_PARTY_NOTICES.md'), 'notices fixture\n');
    writeFileSync(join(root, 'bins/cli/README.md'), '# CLI fixture\n');
    const result = packageCli({
      repositoryRoot: root,
      binary,
      output: join(root, 'dist'),
      target: 'fixture-target',
    });
    assert.equal(result.directory, join(root, 'dist', 'nimblepost-cli-fixture-target'));
    assert.equal(result.archive, join(root, 'dist', 'nimblepost-cli-fixture-target.tar.gz'));
    assert.equal(result.checksum, `${result.archive}.sha256`);
    for (const file of [executableName, 'LICENSE', 'THIRD_PARTY_NOTICES.md', 'README.md', 'SHA256SUMS']) {
      assert.ok(existsSync(join(result.directory, file)), file);
    }
    if (process.platform !== 'win32') {
      assert.ok((statSync(result.binary).mode & 0o111) !== 0, 'binary must stay executable');
    }
    const sums = readFileSync(join(result.directory, 'SHA256SUMS'), 'utf8').trim().split('\n');
    assert.deepEqual(
      sums,
      [executableName, 'LICENSE', 'THIRD_PARTY_NOTICES.md', 'README.md']
        .map((name) => `${hash(join(result.directory, name))}  ${name}`),
    );
    assert.equal(
      readFileSync(result.checksum, 'utf8'),
      `${hash(result.archive)}  nimblepost-cli-fixture-target.tar.gz\n`,
    );
    const listing = spawnSync('tar', ['-tzf', result.archive], { encoding: 'utf8' });
    assert.equal(listing.status, 0, listing.stderr);
    for (const file of [executableName, 'LICENSE', 'SHA256SUMS']) {
      assert.match(listing.stdout, new RegExp(`nimblepost-cli-fixture-target/${file.replace('.', '\\.')}`));
    }
    assert.throws(
      () => packageCli({ repositoryRoot: root, binary: join(root, 'missing'), output: join(root, 'dist') }),
      /CLI binary not found/,
    );
    assert.throws(
      () => packageCli({ repositoryRoot: root, binary, output: join(root, 'dist'), target: '../escape' }),
      /Target must contain/,
    );
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test('headless CI job and example workflow build, verify and publish reports without WebView dependencies', () => {
  const ci = parse(readFileSync(new URL('../.github/workflows/ci.yml', import.meta.url), 'utf8'));
  const job = ci.jobs['cli-headless'];
  assert.ok(job, 'cli-headless job missing');
  const serialized = JSON.stringify(job);
  assert.doesNotMatch(serialized, /webkit|gtk|xvfb|libxdo/i);
  assert.match(serialized, /package-cli\.mjs/);
  assert.match(serialized, /sha256sum --check/);
  assert.match(serialized, /tar -xzf/);
  assert.match(serialized, /verify-cli-package\.mjs/);
  assert.match(serialized, /actions\/upload-artifact/);
  const example = parse(readFileSync(new URL('../examples/ci/github-actions.yml', import.meta.url), 'utf8'));
  const run = example.jobs['api-collection'].steps.find((step) => step.run?.includes('run-collection')).run;
  assert.match(run, /--secret-env token=API_TOKEN/);
  assert.match(run, /--report json:reports\/result\.json/);
  assert.match(run, /--report junit:reports\/junit\.xml/);
  assert.match(run, /--report html:reports\/report\.html/);
  assert.equal(example.jobs['api-collection'].steps.at(-1).if, 'always()');
});

function packageFixture(t) {
  const output = mkdtempSync(join(tmpdir(), 'nimblepost-package-test-'));
  t.after(() => rmSync(output, { recursive: true, force: true }));
  const binary = join(output, 'custom-build');
  writeFileSync(binary, 'synthetic binary');
  return { output, binary, target: 'test' };
}

test('a custom binary is distributed under its canonical name', (t) => {
  const result = packageCli(packageFixture(t));
  assert.equal(result.binary, join(result.directory, executableName));
  assert.equal(readFileSync(result.binary, 'utf8'), 'synthetic binary');
});

test('repackaging from inside the output preserves the input and the previous archive', (t) => {
  const options = packageFixture(t);
  const result = packageCli(options);
  const archive = hash(result.archive);
  assert.throws(() => packageCli({ ...options, binary: result.binary }), /overlap/);
  assert.equal(readFileSync(result.binary, 'utf8'), 'synthetic binary');
  assert.equal(hash(result.archive), archive);
  assert.throws(() => packageCli({ ...options, binary: result.archive }), /overlap/);
  assert.equal(hash(result.archive), archive);
  if (process.platform !== 'win32') {
    const alias = join(options.output, 'alias');
    symlinkSync(result.directory, alias);
    assert.throws(() => packageCli({ ...options, binary: join(alias, executableName) }), /overlap/);
    assert.equal(readFileSync(result.binary, 'utf8'), 'synthetic binary');
  }
  const updated = packageCli(options);
  assert.equal(readFileSync(updated.binary, 'utf8'), 'synthetic binary');
});

test('package verification requires exactly one checksum per expected file before running', (t) => {
  const { directory } = packageCli(packageFixture(t));
  const manifest = join(directory, 'SHA256SUMS');
  const lines = readFileSync(manifest, 'utf8').trimEnd().split('\n');
  for (const invalid of [
    lines.slice(1), lines.slice(0, -1), [...lines, lines[0]],
    [...lines, lines[0].replace(/  .+$/, '  ../custom-build')],
    [lines[0].replace(/^[a-f0-9]+/, '0'.repeat(64)), ...lines.slice(1)],
  ]) {
    writeFileSync(manifest, invalid.join('\n') + '\n');
    const check = spawnSync(process.execPath, ['scripts/verify-cli-package.mjs', directory], {
      cwd: new URL('../', import.meta.url), encoding: 'utf8', timeout: 5000,
    });
    assert.equal(check.status, 1);
    assert.match(check.stderr, /Invalid SHA256SUMS|Checksum mismatch/);
  }
});
