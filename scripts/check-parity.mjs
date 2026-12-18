#!/usr/bin/env node
// Compares ported plugins in Kittycord-2/plugins/ against original pre-Rust Kittycord
// (/Volumes/Development/Projects/Kittycord or ../Kittycord) for metadata & settings parity.

import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const repoRoot = path.resolve(__dirname, "..");
const pluginsDir = path.join(repoRoot, "plugins");

const origArg = process.argv.find((a) => a.startsWith("--kittycord-dir="));
const origRoot = origArg
    ? path.resolve(origArg.slice("--kittycord-dir=".length))
    : path.resolve(repoRoot, "..", "Kittycord");

// Original 16 starter plugins that shipped in Kittycord before the parity port.
// We report parity gaps on these as warnings, while newly ported plugins are strict errors.
const STARTER_PLUGINS = new Set([
    "clearURLs",
    "ignoreCalls",
    "ingtoninator",
    "messageNotifier",
    "noAccountGate",
    "noUnblockToJump",
    "polishWording",
    "relationshipNotifier",
    "sendTimestamps",
    "signature",
    "silenceUsers",
    "silentMessageToggle",
    "silentTyping",
    "talkInReverse",
    "unindent",
    "writeUpperCase",
]);

if (!fs.existsSync(origRoot)) {
    console.error(`Original Kittycord repo not found at ${origRoot}. Pass --kittycord-dir=<path>.`);
    process.exit(1);
}

// Map lowercase folder name & plugin name -> original plugin directory
const origDirs = new Map();
for (const bucket of ["plugins", "kittycordplugins"]) {
    const base = path.join(origRoot, "src", bucket);
    if (!fs.existsSync(base)) continue;
    for (const entry of fs.readdirSync(base, { withFileTypes: true })) {
        if (!entry.isDirectory()) continue;
        const full = path.join(base, entry.name);
        const info = { bucket, dir: entry.name, path: full };
        origDirs.set(entry.name.toLowerCase(), info);
        const stripped = entry.name.replace(/\.(desktop|discordDesktop|web|browser|dev)$/, "").toLowerCase();
        if (!origDirs.has(stripped)) origDirs.set(stripped, info);
    }
}

function readAllTs(dir) {
    let out = "";
    for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
        const full = path.join(dir, entry.name);
        if (entry.isDirectory()) {
            out += "\n" + readAllTs(full);
        } else if (/\.(ts|tsx)$/.test(entry.name)) {
            out += "\n" + fs.readFileSync(full, "utf8");
        }
    }
    return out;
}

function extractBalanced(src, startIdx) {
    let depth = 0;
    let inStr = null;
    let escaped = false;
    let inLineComment = false;
    let inBlockComment = false;
    for (let i = startIdx; i < src.length; i++) {
        const ch = src[i];
        const next = src[i + 1];
        if (inLineComment) {
            if (ch === "\n") inLineComment = false;
            continue;
        }
        if (inBlockComment) {
            if (ch === "*" && next === "/") {
                inBlockComment = false;
                i++;
            }
            continue;
        }
        if (inStr) {
            if (escaped) {
                escaped = false;
            } else if (ch === "\\") {
                escaped = true;
            } else if (ch === inStr) {
                inStr = null;
            }
            continue;
        }
        if (ch === "/" && next === "/") {
            inLineComment = true;
            i++;
            continue;
        }
        if (ch === "/" && next === "*") {
            inBlockComment = true;
            i++;
            continue;
        }
        if (ch === "'" || ch === '"' || ch === "`") {
            inStr = ch;
            continue;
        }
        if (ch === "{") depth++;
        else if (ch === "}") {
            depth--;
            if (depth === 0) return src.slice(startIdx + 1, i);
        }
    }
    return null;
}

function extractTopLevelKeys(objBody) {
    const keys = new Map();
    let depth = 0;
    let inStr = null;
    let escaped = false;
    let inLineComment = false;
    let inBlockComment = false;
    let i = 0;
    while (i < objBody.length) {
        const ch = objBody[i];
        const next = objBody[i + 1];
        if (inLineComment) {
            if (ch === "\n") inLineComment = false;
            i++;
            continue;
        }
        if (inBlockComment) {
            if (ch === "*" && next === "/") {
                inBlockComment = false;
                i += 2;
                continue;
            }
            i++;
            continue;
        }
        if (inStr) {
            if (escaped) escaped = false;
            else if (ch === "\\") escaped = true;
            else if (ch === inStr) inStr = null;
            i++;
            continue;
        }
        if (ch === "/" && next === "/") {
            inLineComment = true;
            i += 2;
            continue;
        }
        if (ch === "/" && next === "*") {
            inBlockComment = true;
            i += 2;
            continue;
        }
        if (ch === "'" || ch === '"' || ch === "`") {
            inStr = ch;
            i++;
            continue;
        }
        if (ch === "{" || ch === "[" || ch === "(") {
            depth++;
            i++;
            continue;
        }
        if (ch === "}" || ch === "]" || ch === ")") {
            depth--;
            i++;
            continue;
        }
        if (depth === 0) {
            const m = objBody.slice(i).match(/^([A-Za-z_$][A-Za-z0-9_$]*)\s*:\s*\{/);
            if (m) {
                const braceAt = i + m[0].length - 1;
                const inner = extractBalanced(objBody, braceAt);
                if (inner !== null) {
                    const typeMatch = inner.match(/\btype\s*:\s*(?:OptionType\.([A-Z]+)|["']([a-z]+)["'])/);
                    const optType = typeMatch ? (typeMatch[1] || typeMatch[2]).toLowerCase() : "unknown";
                    keys.set(m[1], optType);
                    i = braceAt + inner.length + 2;
                    continue;
                }
            }
        }
        i++;
    }
    return keys;
}

function parsePortedPlugin(filePath) {
    const src = fs.readFileSync(filePath, "utf8");
    const dpMatch = src.match(/definePlugin\s*\(\s*\{/);
    const dpBody = dpMatch ? extractBalanced(src, dpMatch.index + dpMatch[0].length - 1) ?? "" : src;

    const name = dpBody.match(/\bname\s*:\s*["'`]([^"'`]+)["'`]/)?.[1]?.trim() ?? "";
    const desc = dpBody.match(/\bdescription\s*:\s*["'`]([^"'`]+)["'`]/)?.[1]?.trim() ?? "";
    const hasAuthors = /\bauthors\s*:\s*\[/.test(dpBody);

    const settings = new Map();
    for (const m of src.matchAll(/definePluginSettings\s*\(\s*\{/g)) {
        const braceAt = m.index + m[0].length - 1;
        const body = extractBalanced(src, braceAt);
        if (body) {
            for (const [k, t] of extractTopLevelKeys(body)) settings.set(k, t);
        }
    }
    return { name, desc, hasAuthors, settings };
}

function parseOriginalPlugin(dirPath) {
    const all = readAllTs(dirPath);
    const indexPath = ["index.tsx", "index.ts"].map((f) => path.join(dirPath, f)).find((f) => fs.existsSync(f));
    const idxSrc = indexPath ? fs.readFileSync(indexPath, "utf8") : all;
    const dpMatch = idxSrc.match(/export\s+default\s+definePlugin\s*\(\s*\{/) ?? idxSrc.match(/definePlugin\s*\(\s*\{/);
    const dpBody = dpMatch ? extractBalanced(idxSrc, dpMatch.index + dpMatch[0].length - 1) ?? idxSrc : idxSrc;
    const name = (dpBody.match(/^\s*name\s*:\s*["']([^"']+)["']/m) ?? dpBody.match(/\bname\s*:\s*["']([^"']+)["']/))?.[1]?.trim() ?? "";

    const settings = new Map();
    for (const m of all.matchAll(/definePluginSettings\s*\(\s*\{/g)) {
        const braceAt = m.index + m[0].length - 1;
        const body = extractBalanced(all, braceAt);
        if (body) {
            for (const [k, t] of extractTopLevelKeys(body)) settings.set(k, t);
        }
    }
    return { name, settings };
}

let errors = 0;
let warnings = 0;
let checked = 0;

const dirs = fs
    .readdirSync(pluginsDir, { withFileTypes: true })
    .filter((d) => d.isDirectory() && fs.existsSync(path.join(pluginsDir, d.name, "index.ts")))
    .map((d) => d.name)
    .sort();

for (const dir of dirs) {
    const file = path.join(pluginsDir, dir, "index.ts");
    const ported = parsePortedPlugin(file);
    const isStarter = STARTER_PLUGINS.has(dir);
    checked++;

    const issues = [];
    if (!ported.name) issues.push("missing name in definePlugin");
    if (!ported.desc) issues.push("missing description in definePlugin");
    if (!ported.hasAuthors) issues.push("missing authors in definePlugin");

    const orig = origDirs.get(dir.toLowerCase());
    if (!orig) {
        if (!isStarter) issues.push(`no matching original directory in ${origRoot}`);
    } else {
        const original = parseOriginalPlugin(orig.path);
        const expectedName = original.name?.replaceAll("+", "Plus");
        if (expectedName && ported.name && expectedName !== ported.name) {
            issues.push(`name mismatch: ported="${ported.name}" vs orig="${original.name}"`);
        }
        for (const [key, origType] of original.settings) {
            const lookupKey = key === "enabled" && !ported.settings.has("enabled") && ported.settings.has("servicesEnabled")
                ? "servicesEnabled"
                : key;
            if (!ported.settings.has(lookupKey)) {
                issues.push(`missing setting "${key}" (orig type: ${origType})`);
                continue;
            }
            const portType = ported.settings.get(lookupKey);
            const compatible =
                portType === origType ||
                (origType === "bigint" && portType === "string") ||
                (origType === "slider" && (portType === "slider" || portType === "number"));
            if (!compatible) {
                issues.push(`setting "${key}" type mismatch: ported="${portType}" vs orig="${origType}"`);
            }
        }
    }

    if (issues.length > 0) {
        const level = isStarter ? "WARN" : "FAIL";
        if (isStarter) warnings += issues.length;
        else errors += issues.length;
        console.log(`[${level}] ${dir} (${ported.name || "?"}):`);
        for (const issue of issues) console.log(`  - ${issue}`);
    } else {
        console.log(`[ OK ] ${dir} (${ported.name}) — ${ported.settings.size} settings verified`);
    }
}

console.log(`\nParity audit: ${checked} plugins checked, ${errors} error(s), ${warnings} starter warning(s).`);
if (errors > 0) process.exit(1);
