import { copyFileSync, mkdirSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { crc32 } from "node:zlib";

const LIVE_MANIFEST_URL =
    "https://github.com/KittyCord-Production/Kittycord/releases/download/phoenix-beta/version.json";
const LOADER_ASSET = "phoenix-windows-x86_64.dll";
const LAUNCHER_ASSET = "kittycord-phoenix-windows-x86_64.exe";
const FORBIDDEN = ["equicord", "vencord", "sunbird.tools", "badges.equicord"];
const FORBIDDEN_BINARY = ["sunbird.tools", "sunbird-tools/", "HuJbSbZctZ", "badges.equicord"];

const root = resolve(dirname(fileURLToPath(import.meta.url)), "..");

function option(name, fallback) {
    const index = process.argv.indexOf(name);
    return index === -1 ? fallback : process.argv[index + 1];
}

const dll = resolve(option("--dll", join(root, "target", "release", "kittycord.dll")));
const out = resolve(option("--out", join(root, "dist")));
const manifestSource = option("--manifest", LIVE_MANIFEST_URL);

async function loadManifest(source) {
    if (/^https:\/\//.test(source)) {
        const response = await fetch(source);
        if (!response.ok) throw new Error(`live manifest request failed with status ${response.status}`);
        return JSON.parse(await response.text());
    }
    return JSON.parse(readFileSync(resolve(source), "utf8"));
}

function markerVersion(bytes) {
    const text = bytes.toString("latin1");
    const found = new Set();
    for (const match of text.matchAll(/phoenix-version:([A-Za-z0-9.-]+);/g)) {
        found.add(match[1]);
    }
    if (found.size !== 1) {
        throw new Error(found.size === 0 ? "the loader has no phoenix-version marker" : "the loader has conflicting phoenix-version markers");
    }
    return [...found][0];
}

function checkForbidden(dir) {
    const files = readdirSync(dir);
    const expected = [LOADER_ASSET, "version.json"].sort();
    if (JSON.stringify([...files].sort()) !== JSON.stringify(expected)) {
        throw new Error(`dist must hold exactly ${expected.join(" and ")}`);
    }
    for (const name of files) {
        const lower = name.toLowerCase();
        if (FORBIDDEN.some((token) => lower.includes(token))) {
            throw new Error(`dist/${name} has a forbidden name`);
        }
        const bytes = readFileSync(join(dir, name));
        if (name.endsWith(".json")) {
            const text = bytes.toString("utf8").toLowerCase();
            if (FORBIDDEN.some((token) => text.includes(token))) {
                throw new Error(`dist/${name} contains a forbidden string`);
            }
        } else {
            const text = bytes.toString("latin1").toLowerCase();
            if (FORBIDDEN_BINARY.some((token) => text.includes(token.toLowerCase()))) {
                throw new Error(`dist/${name} contains a forbidden string`);
            }
        }
    }
}

const bytes = readFileSync(dll);
const loader = markerVersion(bytes);
const manifest = await loadManifest(manifestSource);
const launcherCrcs = manifest?.launcher_crcs;
if (
    launcherCrcs === null ||
    typeof launcherCrcs !== "object" ||
    Array.isArray(launcherCrcs) ||
    typeof launcherCrcs[LAUNCHER_ASSET] !== "number"
) {
    throw new Error(`the live manifest has no launcher entry for ${LAUNCHER_ASSET}`);
}

const crc = crc32(bytes) >>> 0;
const version = {
    loader,
    loader_crcs: { [LOADER_ASSET]: crc },
    launcher_crcs: launcherCrcs,
    plugins: {},
    wasm_plugins: {},
    plugin_versions: {},
    discord_loaders: {},
};

rmSync(out, { recursive: true, force: true });
mkdirSync(out, { recursive: true });
copyFileSync(dll, join(out, LOADER_ASSET));
writeFileSync(join(out, "version.json"), `${JSON.stringify(version, null, 2)}\n`);

const copied = readFileSync(join(out, LOADER_ASSET));
if (!copied.includes(Buffer.from(`phoenix-version:${loader};`))) {
    throw new Error("the copied loader does not carry the manifest loader marker");
}
if (JSON.parse(readFileSync(join(out, "version.json"), "utf8")).loader !== loader) {
    throw new Error("version.json loader does not match the embedded marker");
}
checkForbidden(out);

console.log(`Assembled ${join(out, LOADER_ASSET)} (crc32 ${crc}, loader ${loader})`);
console.log(`Wrote ${join(out, "version.json")}`);
