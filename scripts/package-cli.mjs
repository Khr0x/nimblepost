import { spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import {
  chmodSync,
  copyFileSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  realpathSync,
  renameSync,
  rmSync,
  writeFileSync,
} from 'node:fs';
import { basename, join, resolve, sep } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = fileURLToPath(new URL('../', import.meta.url));
const usage = 'Usage: node scripts/package-cli.mjs [--binary PATH] [--output DIR] [--target LABEL]';

export const binaryName = process.platform === 'win32' ? 'nimblepost.exe' : 'nimblepost';
const documents = [
  ['LICENSE', 'LICENSE'],
  ['THIRD_PARTY_NOTICES.md', 'THIRD_PARTY_NOTICES.md'],
  ['bins/cli/README.md', 'README.md'],
];
export const packageFiles = [binaryName, ...documents.map(([, name]) => name)];

export function hostTarget() {
  const os = { darwin: 'macos', linux: 'linux', win32: 'windows' }[process.platform] ?? process.platform;
  const arch = { x64: 'x64', arm64: 'arm64' }[process.arch] ?? process.arch;
  return `${os}-${arch}`;
}

function sha256(path) {
  return createHash('sha256').update(readFileSync(path)).digest('hex');
}

export function packageCli({
  repositoryRoot = root,
  binary,
  output = join(repositoryRoot, 'dist'),
  target = hostTarget(),
} = {}) {
  if (!/^[A-Za-z0-9._-]+$/.test(target)) {
    throw new Error('Target must contain only letters, digits, dots, underscores or hyphens');
  }
  const executable = resolve(binary ?? join(repositoryRoot, 'target', 'release', binaryName));
  if (!existsSync(executable)) {
    throw new Error(`CLI binary not found: ${executable}. Build it with cargo build -p nimblepost-cli --release --locked first.`);
  }
  const outputRoot = resolve(output);
  const packageName = `nimblepost-cli-${target}`;
  const destination = join(outputRoot, packageName);
  if (destination === outputRoot || !destination.startsWith(`${outputRoot}${sep}`)) {
    throw new Error('Output directory is invalid');
  }
  for (const [source] of documents) {
    if (!existsSync(join(repositoryRoot, source))) {
      throw new Error(`Packaging source not found: ${join(repositoryRoot, source)}`);
    }
  }

  mkdirSync(outputRoot, { recursive: true });
  const archive = join(outputRoot, `${packageName}.tar.gz`);
  const archiveChecksum = `${archive}.sha256`;
  const outputs = [destination, archive, archiveChecksum];
  // Check both the supplied path and its physical location before replacing any output.
  const sources = [executable, ...documents.map(([name]) => join(repositoryRoot, name))];
  for (const path of outputs) {
    if (!existsSync(path)) continue;
    const physical = realpathSync.native(path);
    if (sources.some((file) => {
      const source = realpathSync.native(file);
      return file === path || file.startsWith(path + sep)
        || source === physical || source.startsWith(physical + sep);
    })) {
      throw new Error('Package inputs and outputs must not overlap');
    }
  }

  const stage = mkdtempSync(join(outputRoot, '.cli-'));
  try {
    const directory = join(stage, packageName);
    const binaryPath = join(directory, binaryName);
    mkdirSync(directory);
    copyFileSync(executable, binaryPath);
    if (process.platform !== 'win32') chmodSync(binaryPath, 0o755);
    for (const [source, name] of documents) {
      copyFileSync(join(repositoryRoot, source), join(directory, name));
    }
    const sums = packageFiles.map((name) => `${sha256(join(directory, name))}  ${name}\n`).join('');
    writeFileSync(join(directory, 'SHA256SUMS'), sums);

    const stagedArchive = join(stage, basename(archive));
    const tar = spawnSync('tar', ['-czf', stagedArchive, '-C', stage, packageName], { encoding: 'utf8' });
    if (tar.error) throw new Error(`Could not run tar: ${tar.error.message}`);
    if (tar.status !== 0) throw new Error(`Could not create archive: ${tar.stderr.trim()}`);
    writeFileSync(`${stagedArchive}.sha256`, `${sha256(stagedArchive)}  ${basename(archive)}\n`);

    // Keep the previous package intact until the new archive and checksums exist.
    if (existsSync(destination)) renameSync(destination, join(stage, 'previous'));
    renameSync(directory, destination);
    renameSync(stagedArchive, archive);
    renameSync(`${stagedArchive}.sha256`, archiveChecksum);
  } finally {
    rmSync(stage, { recursive: true, force: true });
  }

  return {
    directory: destination,
    binary: join(destination, binaryName),
    archive,
    checksum: archiveChecksum,
    target,
  };
}

function parseOptions(argv) {
  const options = {};
  for (let index = 0; index < argv.length; index += 1) {
    const raw = argv[index];
    if (raw === '--help' || raw === '-h') return { help: true };
    const equal = raw.indexOf('=');
    const flag = equal === -1 ? raw : raw.slice(0, equal);
    let value = equal === -1 ? undefined : raw.slice(equal + 1);
    if (!['--binary', '--output', '--target'].includes(flag)) {
      throw new Error(`Unknown option: ${raw}\n${usage}`);
    }
    if (value === undefined) {
      index += 1;
      value = argv[index];
    }
    if (!value) throw new Error(`Missing value for ${flag}\n${usage}`);
    options[flag.slice(2)] = value;
  }
  return options;
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  try {
    const options = parseOptions(process.argv.slice(2));
    if (options.help) {
      console.log(usage);
    } else {
      const result = packageCli(options);
      console.log(`Packaged ${result.target}: ${result.archive}`);
      console.log(`Directory: ${result.directory}`);
    }
  } catch (error) {
    console.error(error.message);
    process.exitCode = 1;
  }
}
