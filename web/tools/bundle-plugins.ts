// Bundles plugins/*/src/index.ts into web/plugins/<name>.js (esbuild IIFE, es2023, opened by the `// @` lines
// written from plugins/<name>/manifest.ts), builds the Rust plugins into web/plugins/<name>.wasm, and lists
// both in web/plugins/index.json for the site. It also fetches the plugins of the releases web/external.json
// pins (built in other repos) into web/plugins and lists them the same way.
// usage: node web/tools/bundle-plugins.ts   (esbuild on PATH, or ESBUILD=path/to/esbuild)
//        node web/tools/bundle-plugins.ts --out <dir> [name...]   bundles only, unlisted ones too, for dev builds
//                                                                  (external plugins only when named)
// The bundles are not committed: CI runs this for the `site` release that sunbird-tools/site deploys.
// It also writes web/version.json, what the site ships, for the runtime's update check (crates/runtime/src/update.rs):
// the loader's baked version and the CRC-32 of each loader, desktop launcher and plugin bundle.
// The native artifacts next to them come from `nu scripts/site.nu web`, which CI also runs:
//   libphoenix-{arm64,armv7}.so and libshadowhook_nothing-{arm64,armv7}.so. The site job adds
//   libphoenix-ios.dylib from the macOS ios workflow.
import { spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { existsSync, readdirSync, readFileSync, statSync, writeFileSync } from 'node:fs';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { crc32 } from 'node:zlib';

const root = fileURLToPath(new URL('../../', import.meta.url));
const esbuild = process.env.ESBUILD ?? 'esbuild';
const args = process.argv.slice(2);
const dev = args[0] === '--out';
const out = dev ? `${args[1]}/` : fileURLToPath(new URL('../plugins/', import.meta.url));
const only = dev ? args.slice(2) : [];
interface Listed {
  name: string;
  description: string;
  warning?: string;
  platform?: Phoenix.Manifest['platform'];
  format?: 'wasm';
}
// One line per plugin from crates/plugin-pack.
interface Packed {
  name: string;
  manifest: { description: string; warning?: string; unlisted?: boolean; platform?: Phoenix.Manifest['platform'] };
}

// web/discord.json's `loaders`, a Discord build that this Sunbird no longer runs on mapped to the last release
// that did (and the sha256 of its site.tar.gz, for nix/release.nix to fetch), as version.json's `discord_loaders`: the build's release, that release's loader version, and the CRC-32
// of each desktop loader in it by platform (`linux-x86_64`, `macos-arm64`, `windows-x86_64`). The loaders come from
// the release's site.tar.gz, which scripts/old-loaders.sh unpacks into web/loaders/<release>/ for the site to serve
// at loaders/<release>/<file>, and each must match the CRC-32 that release's own version.json listed.
interface DiscordLoader {
  release: string;
  version: string;
  crcs: Record<string, number>;
}
const discordLoaders = (): Record<string, DiscordLoader> => {
  const web = fileURLToPath(new URL('../', import.meta.url));
  const builds: {
    desktop?: Record<string, string>;
    distros?: Record<string, { version: string; previous?: { version: string } }>;
    loaders?: Record<string, { release: string; sha256: string }>;
  } = JSON.parse(readFileSync(`${web}discord.json`, 'utf8'));
  const tested = new Set([
    ...Object.values(builds.desktop ?? {}),
    ...Object.values(builds.distros ?? {}).flatMap((pin) => [pin.version, pin.previous?.version ?? []].flat()),
  ]);
  const map: Record<string, DiscordLoader> = {};
  for (const [build, { release }] of Object.entries(builds.loaders ?? {})) {
    if (!/^\d+(\.\d+)+$/.test(build)) throw new Error(`discord.json loaders: ${build} is not a dotted build`);
    if (!/^v\d+\.\d+\.\d+$/.test(release)) throw new Error(`discord.json loaders: ${release} is not a release tag`);
    if (tested.has(build)) throw new Error(`discord.json loaders: ${build} is pinned, so this release runs on it`);
    const dir = `${web}loaders/${release}/`;
    if (!existsSync(`${dir}version.json`)) throw new Error(`no ${dir}version.json, run scripts/old-loaders.sh first`);
    const site: { loader: string; loader_crcs?: Record<string, number> } = JSON.parse(
      readFileSync(`${dir}version.json`, 'utf8'),
    );
    const crcs: Record<string, number> = {};
    for (const name of readdirSync(dir).sort()) {
      const platform = name.match(/^(?:lib)?phoenix-((?:linux|macos|windows)-[\w]+)\.(?:so|dylib|dll)$/)?.[1];
      if (platform === undefined) continue;
      const crc = crc32(readFileSync(`${dir}${name}`));
      if (site.loader_crcs?.[name] !== crc) throw new Error(`${dir}${name} is not the loader ${release} shipped`);
      crcs[platform] = crc;
    }
    if (Object.keys(crcs).length === 0) throw new Error(`${dir} has no desktop loaders`);
    map[build] = { release, version: site.loader, crcs };
  }
  return map;
};

// The `// @` lines crates/runtime reads in Header and permissions.rs.
const banner = (manifest: Phoenix.Manifest): string => {
  const { permissions = [] } = manifest;
  return [
    `// @description ${manifest.description}`,
    `// @version ${manifest.version}`,
    `// @author ${manifest.author}`,
    manifest.platform !== undefined && `// @platform ${[manifest.platform].flat().join(',')}`,
    manifest.enabled === false && '// @enabled false',
    manifest.warning && `// @warning ${manifest.warning}`,
    manifest.unlisted && '// @unlisted',
    manifest.minSunbird && `// @min-sunbird ${manifest.minSunbird}`,
    manifest.restart && '// @restart',
    permissions.length > 0 && `// @permissions ${permissions.join(' ')}`,
  ].filter((line): line is string => typeof line === 'string').join('\n');
};

// The `// @` lines of a bundle, read like the runtime's `banner` in crates/runtime/src/lib.rs.
const bannerManifest = (source: string): Packed['manifest'] => {
  const fields = new Map<string, string>();
  for (const line of source.replace(/^\uFEFF/, '').split('\n').map((line) => line.trim()).filter(Boolean)) {
    if (!line.startsWith('//')) break;
    const field = line.slice(2).trim().match(/^@([\w-]+)\s*(.*)$/);
    if (field) fields.set(field[1], field[2]);
  }
  return {
    description: fields.get('description') ?? '',
    warning: fields.get('warning'),
    unlisted: fields.has('unlisted'),
    platform: fields.get('platform')?.split(',').map((target) => target.trim()) as Phoenix.Manifest['platform'],
  };
};

// The sunbird:manifest custom section crates/plugin-pack writes, in the component or a core module it nests.
const wasmManifest = (bytes: Buffer): Packed['manifest'] | undefined => {
  const leb = (at: number): [number, number] => {
    let value = 0;
    for (let shift = 0; ; shift += 7) {
      const byte = bytes[at++] ?? 0;
      value += (byte & 0x7f) * 2 ** shift;
      if (!(byte & 0x80)) return [value, at];
    }
  };
  const scan = (start: number, end: number): Packed['manifest'] | undefined => {
    // The header's layer field: 1 for a component, 0 for a core module.
    const component = bytes.readUInt16LE(start + 6) === 1;
    for (let at = start + 8; at < end;) {
      const id = bytes[at];
      const [size, body] = leb(at + 1);
      at = body + size;
      if (id === 0) {
        const [length, name] = leb(body);
        if (bytes.toString('utf8', name, name + length) === 'sunbird:manifest') {
          return JSON.parse(bytes.toString('utf8', name + length, at));
        }
      } else if (component && (id === 1 || id === 4)) {
        const found = scan(body, at);
        if (found) return found;
      }
    }
  };
  return scan(0, bytes.length);
};

const index: Listed[] = [];
const wasm: string[] = [];
for (const name of readdirSync(`${root}plugins`).sort()) {
  const entry = `${root}plugins/${name}/src/index.ts`;
  if (!existsSync(entry) || (only.length > 0 && !only.includes(name))) continue;
  const manifest: Phoenix.Manifest = (await import(pathToFileURL(`${root}plugins/${name}/manifest.ts`).href)).default;
  // Unlisted plugins, like the API demo, ship only in dev builds.
  if (manifest.unlisted && !dev) continue;
  const r = spawnSync(esbuild, [entry, '--bundle', '--format=iife', '--target=es2023', '--log-level=warning', `--banner:js=${banner(manifest)}`, `--outfile=${out}${name}.js`],
    { stdio: 'inherit' });
  if (r.status !== 0) process.exit(r.status ?? 1);
  index.push({
    name,
    description: manifest.description,
    platform: manifest.platform,
    ...(manifest.warning ? { warning: manifest.warning } : {}),
  });
}
// web/external.json pins each other repo's release by tag and the sha256 of its external.json, so a plugin
// bump goes through review here. That list pins every plugin file by sha256 under the same release.
interface ExternalPin {
  name: string;
  url: string;
  sha256: string;
}
const sha256Hex = (bytes: Buffer) => createHash('sha256').update(bytes).digest('hex');
// Nix builds have no network, so nix/release.nix fetches each file into DOWNLOADS/<host>/<path> first.
const download = async (url: string, what: string): Promise<Buffer> => {
  const mirror = process.env.DOWNLOADS;
  if (mirror) {
    const { host, pathname } = new URL(url);
    return readFileSync(`${mirror}/${host}${decodeURIComponent(pathname)}`);
  }
  const response = await fetch(url);
  if (!response.ok) throw new Error(`${what}: ${url} answered ${response.status}`);
  return Buffer.from(await response.arrayBuffer());
};
const releases: { repo: string; tag: string; sha256: string }[] = JSON.parse(
  readFileSync(fileURLToPath(new URL('../external.json', import.meta.url)), 'utf8'),
);
const needExternals = !dev || only.some((name) => !existsSync(`${root}plugins/${name}`));
const externals: ExternalPin[] = [];
for (const { repo, tag, sha256 } of needExternals ? releases : []) {
  if (!/^[\w.-]+\/[\w.-]+$/.test(repo) || !/^[\w.-]+$/.test(tag)) throw new Error(`invalid external release: ${repo} ${tag}`);
  const assets = `https://github.com/${repo}/releases/download/${tag}/`;
  const bytes = await download(`${assets}external.json`, repo);
  const hash = sha256Hex(bytes);
  if (hash !== sha256) throw new Error(`${repo}: ${assets}external.json has sha256 ${hash}, web/external.json pins ${sha256}`);
  const items: unknown = JSON.parse(bytes.toString('utf8'));
  if (!Array.isArray(items)) throw new Error(`${repo}: ${assets}external.json is not a JSON array`);
  for (const item of items) {
    if (
      typeof item !== 'object' || item === null
      || typeof item.name !== 'string' || typeof item.sha256 !== 'string'
      || typeof item.url !== 'string' || !item.url.startsWith(assets)
    ) {
      throw new Error(`${repo}: ${assets}external.json has an invalid plugin entry`);
    }
    externals.push({ name: item.name, url: item.url, sha256: item.sha256 });
  }
}
const seenExternals = new Set<string>();
for (const { name, url, sha256 } of externals) {
  if (dev && !only.includes(name)) continue;
  if (seenExternals.has(name)) throw new Error(`${name} appears more than once in web/external.json`);
  seenExternals.add(name);
  if (existsSync(`${root}plugins/${name}`)) throw new Error(`${name} is in both web/external.json and plugins/`);
  const bytes = await download(url, name);
  const hash = sha256Hex(bytes);
  if (hash !== sha256.toLowerCase()) throw new Error(`${name}: ${url} has sha256 ${hash}, external.json lists ${sha256}`);
  const isWasm = bytes.subarray(0, 4).equals(Buffer.from([0x00, 0x61, 0x73, 0x6d]));
  const manifest = isWasm ? wasmManifest(bytes) : bannerManifest(bytes.toString('utf8'));
  if (!manifest?.description) throw new Error(`${name}: ${url} has no plugin manifest with a description`);
  if (manifest.unlisted && !dev) continue;
  writeFileSync(`${out}${name}.${isWasm ? 'wasm' : 'js'}`, bytes);
  if (isWasm) wasm.push(name);
  index.push({
    name,
    description: manifest.description,
    platform: manifest.platform,
    ...(manifest.warning ? { warning: manifest.warning } : {}),
    ...(isWasm ? { format: 'wasm' as const } : {}),
  });
}
// Rust plugins (plugins/<name>/Cargo.toml) build to web/plugins/<name>.wasm through plugin-pack.
const crates = readdirSync(`${root}plugins`)
  .filter((name) => existsSync(`${root}plugins/${name}/Cargo.toml`) && (only.length === 0 || only.includes(name)))
  .sort();
if (crates.length > 0) {
  const pack = process.env.PLUGIN_PACK
    ? [process.env.PLUGIN_PACK]
    : ['cargo', 'run', '--quiet', '--release', '--manifest-path', `${root}Cargo.toml`, '-p', 'plugin-pack', '--'];
  // Dev bundles keep panic messages and function names.
  const r = spawnSync(pack[0], [...pack.slice(1), ...(dev ? ['--dev'] : []), ...crates.map((name) => `${root}plugins/${name}`), '--out', out],
    { stdio: ['ignore', 'pipe', 'inherit'], encoding: 'utf8' });
  if (r.status !== 0) process.exit(r.status ?? 1);
  for (const line of r.stdout.split('\n').filter(Boolean)) {
    const { name, manifest }: Packed = JSON.parse(line);
    if (manifest.unlisted && !dev) continue;
    wasm.push(name);
    index.push({
      name,
      description: manifest.description,
      platform: manifest.platform,
      ...(manifest.warning ? { warning: manifest.warning } : {}),
      format: 'wasm',
    });
  }
}
index.sort((a, b) => a.name.localeCompare(b.name));
if (dev) process.exit(0);
writeFileSync(`${out}index.json`, JSON.stringify(index, null, 2) + '\n');
// crates/runtime/src/update.rs marks the version as `phoenix-version:<version>;`. An older loader has none: `0`
// is older than every build, so nobody is told to update to it.
// Without the Android loader (a desktop-only build, `scripts/dev.ps1 -Desktop`) there is no version to ship.
const so = `${out}phoenix-windows-x86_64.dll`;
if (existsSync(so)) {
  const loader = readFileSync(so, 'latin1').match(/phoenix-version:([\w.-]+);/)?.[1] ?? '0';
  // Loaders up to 0.6.0 cap downloads at 8 MiB and fetch these names, so they get the 0.5.1 release's
  // stepping stone, which fetches the full loader under its new name. They also want this version's marker.
  for (const name of ['libphoenix-arm64.so', 'libphoenix-armv7.so']) {
    const path = `${out}${name}`;
    if (!existsSync(path)) continue;
    const bytes = readFileSync(path);
    const slot = bytes.indexOf(`phoenix-version:${'#'.repeat(47)};`);
    if (slot < 0) throw new Error(`${name} has no marker slot`);
    bytes.fill(0, slot, slot + 64);
    bytes.write(`phoenix-version:${loader};`, slot, 'latin1');
    writeFileSync(path, bytes);
  }
  // Installed loaders refuse a download over `fetch::LIMIT`, so a larger loader never reaches them.
  const limit = Number(
    readFileSync(fileURLToPath(new URL('../../crates/runtime/src/fetch.rs', import.meta.url)), 'utf8').match(
      /pub const LIMIT: usize = (\d+) << 20;/,
    )?.[1] ?? NaN,
  ) * 2 ** 20;
  if (!(limit > 0)) throw new Error('no LIMIT in crates/runtime/src/fetch.rs');
  const loaders = readdirSync(out)
    .filter((name) => /^(libphoenix-.*\.(so|dylib)|phoenix-.*\.dll)$/.test(name))
    .sort();
  for (const name of loaders) {
    const size = statSync(`${out}${name}`).size;
    if (size > limit) throw new Error(`${name} is ${size} bytes, over the ${limit} byte download limit`);
  }
  const loader_crcs = Object.fromEntries(loaders.map((name) => [name, crc32(readFileSync(`${out}${name}`))]));
  // The desktop launchers compare these with their own copy and replace themselves before starting Discord.
  const launcher_crcs = Object.fromEntries(
    ['sunbird-linux.sh', 'sunbird-macos.sh', 'kittycord-phoenix-windows-x86_64.exe', 'kittycord-phoenix-windows-aarch64.exe']
      .filter((name) => existsSync(`${out}${name}`))
      .map((name) => [name, crc32(readFileSync(`${out}${name}`))]),
  );
  const plugins = Object.fromEntries(
    index.filter(({ format }) => format !== 'wasm').map(({ name }) => [name, crc32(readFileSync(`${out}${name}.js`))]),
  );
  // Older runtimes read only `plugins`, so they never ask for a .wasm.
  const wasm_plugins = Object.fromEntries(wasm.map((name) => [name, crc32(readFileSync(`${out}${name}.wasm`))]));
  // Last, and keyed by platform rather than file name: older launchers take the first `"loader"` and every
  // `"<loader file>": <crc>` line of this file, so the map must never repeat either.
  const discord_loaders = discordLoaders();
  writeFileSync(
    fileURLToPath(new URL('../version.json', import.meta.url)),
    JSON.stringify({ loader, loader_crcs, launcher_crcs, plugins, wasm_plugins, discord_loaders }, null, 2) + '\n',
  );
} else {
  console.log('no phoenix-windows-x86_64.dll, leaving web/version.json as it is');
}
console.log(`bundled ${index.map((p) => p.name).join(', ')}`);
