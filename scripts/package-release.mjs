import { execFileSync } from 'node:child_process'
import { createHash } from 'node:crypto'
import { chmodSync, mkdirSync, readFileSync, realpathSync, renameSync, rmSync, writeFileSync } from 'node:fs'
import { join, resolve, sep } from 'node:path'

const run = (command, ...args) => execFileSync(command, args, { encoding: 'utf8' }).trim()
const current = () => {
  if (run('git', 'status', '--porcelain', '--untracked-files=no')) throw new Error('Commit tracked changes before packaging')
  return run('git', 'rev-parse', 'HEAD')
}

const record = 'dist/companion-release.json'
rmSync(record, { force: true })
if (process.env.METLDR_PROFILE || process.env.CARGO_BUILD_TARGET) throw new Error('Use the native release profile')
const head = current()
execFileSync('make', ['companion'], { stdio: 'inherit' })
execFileSync('npm', ['run', 'build'], { stdio: 'inherit' })
if (current() !== head) throw new Error('Sources changed during packaging')

const root = resolve(process.env.CARGO_TARGET_DIR || 'target')
const binary = join(root, 'release', 'metldr-companion')
const pin = JSON.parse(run(binary, 'release-record'))
const manifest = JSON.parse(readFileSync('dist/manifest.json', 'utf8'))
if (pin.version !== manifest.version || !/^(x86_64|aarch64)-unknown-linux-gnu$/.test(pin.target)) {
  throw new Error('Companion does not match this release')
}

const assets = join(root, 'release-assets')
mkdirSync(assets, { recursive: true })
const dist = realpathSync('dist')
if (realpathSync(assets) === dist || realpathSync(assets).startsWith(dist + sep)) {
  throw new Error('Companion must stay outside the extension')
}
const bytes = readFileSync(binary)
if (bytes.length !== pin.bytes || createHash('sha256').update(bytes).digest('hex') !== pin.sha256) {
  throw new Error('Companion changed during packaging')
}
function publish(path, contents, mode) {
  const temp = path + '.' + process.pid + '.tmp'
  writeFileSync(temp, contents, { flag: 'wx', mode })
  try {
    chmodSync(temp, mode)
    renameSync(temp, path)
  } finally {
    rmSync(temp, { force: true })
  }
}

const asset = join(assets, 'metldr-companion-' + pin.target)
publish(asset, bytes, 0o755)
publish(record, JSON.stringify(pin) + '\n', 0o644)
console.log('Release companion:', asset)
