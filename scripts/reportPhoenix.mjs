/*
 * Kittycord, a Discord client mod
 * Copyright (c) 2027 Vendicated and contributors
 * SPDX-License-Identifier: GPL-3.0-or-later
 */

import { execFile } from "node:child_process";
import { createHash } from "node:crypto";
import { appendFileSync, mkdirSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { promisify } from "node:util";
import { brotliDecompressSync, constants } from "node:zlib";

const [repoArg, ...channels] = process.argv.slice(2);
if (!repoArg || !channels.length) {
    console.error("Usage: node scripts/reportPhoenix.mjs <phoenix checkout> <stable|ptb|canary>...");
    process.exit(2);
}

const repo = resolve(repoArg);
const run = promisify(execFile);

async function get(url) {
    const res = await fetch(url, { signal: AbortSignal.timeout(10 * 60_000) });
    if (!res.ok) throw new Error(`Download failed with status ${res.status}`);
    return res;
}

function findExecutable(tar) {
    for (let offset = 0; offset + 512 <= tar.length;) {
        const header = tar.subarray(offset, offset + 512);
        const name = header.toString("utf8", 0, 100).split("\0")[0];
        if (!name) break;
        const size = parseInt(header.toString("ascii", 124, 136), 8);
        if (/^files\/Discord(?:Canary|PTB)?\.exe$/.test(name)) return tar.subarray(offset + 512, offset + 512 + size);
        offset += 512 + Math.ceil(size / 512) * 512;
    }
    throw new Error("The package has no Discord executable");
}

async function download(channel, file) {
    const manifest = await (await get(`https://discord.com/api/updates/distributions/phoenix/manifests/latest?channel=${channel}&platform=win&arch=x64`)).json();
    const { url, package_sha256: sha256, host_version: version } = manifest.full;
    const body = Buffer.from(await (await get(url)).arrayBuffer());
    if (createHash("sha256").update(body).digest("hex") !== sha256) throw new Error("The package does not match its checksum");
    const tar = brotliDecompressSync(body, { params: { [constants.BROTLI_DECODER_PARAM_LARGE_WINDOW]: 1 } });
    writeFileSync(file, findExecutable(tar));
    return version.join(".");
}

function cleanError(body) {
    const error = body.match(/panicked at [^\n]*\n([\s\S]*?)(?=\nnote: |\nstack backtrace:|(?![\s\S]))/)?.[1] ?? body;
    return error.trim()
        .replace(/^called `Result::unwrap\(\)` on an `Err` value: /, "")
        .replace(/^[A-Z]+_TEST_PE: /, "")
        .replace(/^(?:Some\()?"(.*?)"\)?$/s, "$1")
        .replace(/0x[0-9a-f]{6,}/g, "0x…");
}

function area(name) {
    const parts = name.split("::").filter(p => p !== "tests");
    return parts.slice(1, -1).join(" / ") || parts[0];
}

function pinnedValues() {
    const dir = join(repo, "crates", "kittycord-loader", "tests", "pins");
    const values = new Set();
    for (const file of readdirSync(dir).filter(f => f.startsWith("windows-")))
        for (const [, name, value] of readFileSync(join(dir, file), "utf8").matchAll(/^(\S+) = (\S+)/gm))
            if (value !== "none") values.add(name);
    return values;
}

function parse(output) {
    const totals = output.match(/^test result: \w+\. (\d+) passed; (\d+) failed/m);
    if (!totals) throw new Error(output.trim().split("\n").slice(-15).join("\n"));

    const groups = new Map();
    let unpinned = 0;
    for (const [, name, body] of output.matchAll(/^---- (\S+) stdout ----\n([\s\S]*?)(?=^---- \S+ stdout ----|^failures:|(?![\s\S]))/gm)) {
        const error = cleanError(body);
        if (/ is not pinned\./.test(error)) {
            unpinned++;
            continue;
        }
        groups.set(error, (groups.get(error) ?? new Set()).add(area(name)));
    }

    const pinned = pinnedValues();
    const empty = new Set([...output.matchAll(/: survey (\S+) = none$/gm)].map(m => m[1]));
    return {
        groups,
        missing: [...empty].filter(name => pinned.has(name)),
        passed: Number(totals[1]),
        failed: Number(totals[2]) - unpinned
    };
}

async function test(exe, log) {
    const env = { ...process.env, KITTYCORD_TEST_PE: exe, EQUICORD_TEST_PE: exe, KITTYCORD_SURVEY_PINS: "1" };
    delete env.WEBHOOK_URL;
    const { stdout, stderr } = await run("cargo", ["test", "-q", "-p", "kittycord-loader", "--", "--test-threads=1"], {
        cwd: repo,
        env,
        maxBuffer: 256 * 1024 * 1024
    }).catch(e => {
        if (typeof e.code !== "number") throw e;
        return e;
    });
    const output = `${stderr}\n${stdout}`.replace(/\r\n/g, "\n");
    writeFileSync(log, output);
    return parse(output);
}

const title = channel => channel[0].toUpperCase() + channel.slice(1);
const block = text => `\`\`\`\n${text.replaceAll("```", "'''").slice(0, 900)}\n\`\`\``;

function fit(entries, limit) {
    const listed = [];
    let length = 0;
    for (const entry of entries) {
        if (length + entry.length > limit) break;
        length += entry.length + 1;
        listed.push(entry);
    }
    const rest = entries.length - listed.length;
    return listed.join("\n") + (rest ? `\nand ${rest} more in the run summary.` : "");
}

function sections({ result, error }, limit = Infinity) {
    if (error) return [{ title: "The check could not finish", description: block(error), color: 0xff0000 }];
    const { groups, missing, passed, failed } = result;
    return [
        failed > 0 && {
            title: `${failed} of ${passed + failed} checks failed`,
            description: fit([...groups].map(([e, areas]) => `**${[...areas].join(", ")}:**\n${block(e.slice(0, 250))}`), limit),
            color: 0xff0000
        },
        missing.length > 0 && {
            title: "Optional hooks not found",
            description: fit(missing.map(name => `- \`${name}\``), limit / 3),
            color: 0xf0b232
        },
        !failed && !missing.length && { title: "No issues found", description: `${passed} checks passed.`, color: 0x00ff00 }
    ].filter(Boolean);
}

async function post(name, channel, embeds) {
    const res = await fetch(process.env.WEBHOOK_URL, {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({
            username: "Kittycord Reporter (Phoenix)",
            embeds: [{ author: { name }, color: channel === "stable" ? 0x5865f2 : 0xfbb642 }, ...embeds]
        })
    });
    if (!res.ok) throw new Error(`Webhook failed with status ${res.status}`);
}

let bad = false;
for (const channel of channels) {
    const dir = join(repo, "target", "phoenix-report", channel);
    const exe = join(dir, "Discord.exe");
    mkdirSync(dir, { recursive: true });
    const entry = {};
    try {
        entry.version = await download(channel, exe);
        entry.result = await test(exe, join(dir, "run.log"));
    } catch (e) {
        entry.error = e.message;
    } finally {
        rmSync(exe, { force: true });
    }
    if (entry.error || entry.result.failed || entry.result.missing.length) bad = true;

    const name = `Discord Phoenix ${title(channel)}${entry.version ? ` (${entry.version})` : ""}`;
    const text = [`# ${name}`, ...sections(entry).map(s => `## ${s.title}\n${s.description}`)].join("\n\n") + "\n\n";
    console.log(text);
    if (process.env.GITHUB_STEP_SUMMARY) appendFileSync(process.env.GITHUB_STEP_SUMMARY, text);
    if (process.env.WEBHOOK_URL) await post(name, channel, sections(entry, 3600));
}
process.exit(bad ? 1 : 0);
