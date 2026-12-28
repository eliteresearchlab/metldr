import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { closeSync, existsSync, openSync, readFileSync, readdirSync, readSync, statSync, writeFileSync } from 'node:fs';
import { dirname, join, relative, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const receiptPath = join(root, 'crates/metldr-answer-codec/pkg/answer-codec.receipt.json');
const outputs = [
  'crates/metldr-answer-codec/pkg/answer_codec.js',
  'crates/metldr-answer-codec/pkg/answer_codec.d.ts',
  'crates/metldr-answer-codec/pkg/answer_codec_bg.wasm',
  'crates/metldr-panel/pkg/metldr_panel.js',
  'crates/metldr-panel/pkg/metldr_panel.d.ts',
  'crates/metldr-panel/pkg/metldr_panel_bg.wasm',
  'target/wasm/metldr-panel-rune/pkg/metldr_panel.js',
  'target/wasm/metldr-panel-rune/pkg/metldr_panel.d.ts',
  'target/wasm/metldr-panel-rune/pkg/metldr_panel_bg.wasm',
];

let localCrates;
function crates() {
  if (localCrates) return localCrates;
  const metadata = JSON.parse(execFileSync('cargo', [
    'metadata', '--format-version', '1', '--locked', '--all-features',
    '--filter-platform', 'wasm32-unknown-unknown', '--manifest-path', join(root, 'crates/Cargo.toml'),
  ], { encoding: 'utf8', maxBuffer: 64 * 1024 * 1024 }));
  const packages = new Map(metadata.packages.map(pkg => [pkg.id, pkg]));
  const nodes = new Map(metadata.resolve.nodes.map(node => [node.id, node]));
  const found = new Set();
  const pending = ['metldr-panel', 'metldr-answer-codec'].map(name => {
    const pkg = metadata.packages.find(candidate => candidate.name === name);
    if (!pkg) throw new Error(`Missing local crate: ${name}`);
    return pkg.id;
  });
  while (pending.length) {
    const id = pending.pop();
    if (found.has(id)) continue;
    found.add(id);
    for (const dependency of nodes.get(id)?.dependencies ?? []) pending.push(dependency);
  }
  localCrates = [...found]
    .map(id => packages.get(id))
    .filter(pkg => pkg?.source == null)
    .map(pkg => relative(root, dirname(pkg.manifest_path)))
    .sort();
  return localCrates;
}

function sourceFiles(path, directories = false) {
  const absolute = join(root, path);
  if (!existsSync(absolute)) return [];
  return readdirSync(absolute, { withFileTypes: true }).flatMap(entry => {
    const child = join(path, entry.name);
    if (entry.isDirectory()) return [...(directories ? [child] : []), ...sourceFiles(child, directories)];
    return entry.isFile() && !directories ? [child] : [];
  }).sort();
}

function inputFiles() {
  return ['rust-toolchain.toml', 'crates/Cargo.toml', 'crates/Cargo.lock', ...crates().flatMap(base => {
    const build = join(base, 'build.rs');
    return [join(base, 'Cargo.toml'),
      ...(existsSync(join(root, build)) ? [build] : []),
      ...sourceFiles(join(base, 'src')), ...sourceFiles(join(base, 'assets'))];
  })];
}

// These reads are synchronous. Reuse one buffer even for the largest fonts and Wasm modules.
const chunk = Buffer.alloc(256 * 1024);
export function hashFile(path, hash = createHash('sha256')) {
  const fd = openSync(path, 'r');
  try {
    for (;;) {
      const size = readSync(fd, chunk);
      if (size === 0) return hash;
      hash.update(chunk.subarray(0, size));
    }
  } finally {
    closeSync(fd);
  }
}

const digests = new Map();
function fileDigest(path) {
  const absolute = join(root, path);
  const stat = statSync(absolute, { bigint: true });
  const key = `${stat.dev}:${stat.ino}:${stat.size}:${stat.mtimeNs}:${stat.ctimeNs}`;
  const cached = digests.get(absolute);
  if (cached?.key === key) return cached.digest;
  const digest = hashFile(absolute).digest('hex');
  digests.set(absolute, { key, digest });
  return digest;
}

function hashFiles(files) {
  const hash = createHash('sha256');
  for (const path of [...files].sort()) {
    const absolute = join(root, path);
    if (!existsSync(absolute)) throw new Error(`Missing answer codec input/output: ${path}`);
    hash.update(relative(root, absolute));
    hash.update('\0');
    hash.update(fileDigest(path));
    hash.update('\0');
  }
  return hash.digest('hex');
}

export function sourceDigest() {
  return hashFiles(inputFiles());
}

export function watchPaths() {
  return {
    watchFiles: [...inputFiles(), ...outputs, relative(root, receiptPath)].map(path => join(root, path)),
    watchDirs: crates().flatMap(base => {
      return [base, ...['src', 'assets'].flatMap(dir => {
        const source = join(base, dir);
        return existsSync(join(root, source)) ? [source, ...sourceFiles(source, true)] : [];
      })];
    }).map(path => join(root, path)),
  };
}

function outputDigests() {
  return Object.fromEntries(outputs.map(path => [path, hashFiles([path])]));
}

export function recordReceipt(expectedSourceHash) {
  const beforeOutputs = sourceDigest();
  if (expectedSourceHash !== beforeOutputs) {
    throw new Error('Answer codec sources changed during the Rust build; refusing to record outputs.');
  }
  const outputHashes = outputDigests();
  const actualSourceHash = sourceDigest();
  if (expectedSourceHash !== actualSourceHash) {
    throw new Error('Answer codec sources changed while recording Rust outputs.');
  }
  const receipt = {
    version: 1,
    sourceHash: actualSourceHash,
    outputs: outputHashes,
  };
  writeFileSync(receiptPath, `${JSON.stringify(receipt, null, 2)}\n`);
  return receipt;
}

export function checkReceipt() {
  if (!existsSync(receiptPath)) throw new Error('Answer codec build receipt is missing; run the Rust build first.');
  const receipt = JSON.parse(readFileSync(receiptPath, 'utf8'));
  const beforeOutputs = sourceDigest();
  if (receipt.version !== 1 || receipt.sourceHash !== beforeOutputs) {
    throw new Error('Answer codec sources changed since the recorded Rust build; rebuild Rust outputs.');
  }
  const actual = outputDigests();
  if (sourceDigest() !== beforeOutputs) {
    throw new Error('Answer codec sources changed during the build freshness check.');
  }
  if (JSON.stringify(receipt.outputs) !== JSON.stringify(actual)) {
    throw new Error('Answer codec or panel bindings changed since the recorded Rust build; rebuild Rust outputs.');
  }
  return true;
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  try {
    const mode = process.argv[2];
    if (mode === 'check') checkReceipt();
    else if (mode === 'source-hash') console.log(sourceDigest());
    else if (mode === 'record' && process.argv[3]) recordReceipt(process.argv[3]);
    else throw new Error('Usage: answer-contract.mjs check | source-hash | record <source-hash>');
  } catch (error) {
    console.error(error instanceof Error ? error.message : String(error));
    process.exitCode = 1;
  }
}
