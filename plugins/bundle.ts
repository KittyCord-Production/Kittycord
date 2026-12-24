import { build } from "esbuild";
import { existsSync } from "fs";
import { mkdir, readFile, readdir, rm, writeFile } from "fs/promises";
import { join } from "path";
import { runInNewContext } from "vm";
import { bundleQuickCss } from "./bundleQuickCss.ts";

const root = import.meta.dirname;
const out = join(root, "../dist/plugins");
const entries = await readdir(root, { withFileTypes: true });
const names = entries.filter(entry => entry.isDirectory() && existsSync(join(root, entry.name, "index.ts"))).map(entry => entry.name);

// Runs the bundle once against a stub equicord to read what it passes to definePlugin.
function metadata(dir: string, code: string): Equicord.Manifest {
    let found: Equicord.Manifest | undefined;
    const noop = () => noop;
    const deep: any = new Proxy(noop, { get: (_, key) => typeof key === "symbol" || key === "then" ? undefined : deep, apply: () => deep });
    const stub = new Proxy({
        OptionType: { STRING: "string", NUMBER: "number", BIGINT: "bigint", BOOLEAN: "boolean", SELECT: "select", SLIDER: "slider", CUSTOM: "custom", COMPONENT: "component" },
        definePlugin: (plugin: Equicord.Manifest) => found = plugin,
        definePluginSettings: (def: object) => {
            const settings: any = {
                def,
                store: {},
                plain: {},
                pluginName: "",
                withPrivateSettings: () => settings,
            };
            return settings;
        },
    }, { get: (target, key) => key in target ? target[key as keyof typeof target] : deep });
    runInNewContext(code, {
        equicord: stub, console: stub.log, setTimeout: noop, setInterval: noop, clearTimeout: noop, clearInterval: noop, fetch: noop,
        URL, URLSearchParams, TextEncoder, TextDecoder, atob, btoa,
    });
    if (!found) throw new Error(`${dir} never calls definePlugin`);
    if (!/^[A-Za-z0-9]+$/.test(found.name ?? "")) throw new Error(`${dir}: name must be letters and digits`);
    if (typeof found.description !== "string" || !Array.isArray(found.authors)) throw new Error(`${dir}: description and authors are required`);
    return found;
}

// Nothing in dist/plugins is touched until every plugin has bundled.
const bundles = await Promise.all(names.map(async dir => {
    const result = await build({
        entryPoints: [join(root, dir, "index.ts")],
        bundle: true,
        write: false,
        format: "iife",
        target: "es2023",
        charset: "utf8",
        logLevel: "warning",
    });
    const code = result.outputFiles[0].text;
    const plugin = metadata(dir, code);
    const sanitizeHeader = (value: string) => value.replace(/[\r\n]+/g, " ");
    const header = [
        ["name", plugin.name],
        ["description", sanitizeHeader(plugin.description)],
        ...plugin.authors.map(author => ["author", sanitizeHeader([author.name, author.id].filter(Boolean).join(" "))]),
        ...plugin.tags?.length ? [["tags", sanitizeHeader(plugin.tags.join(", "))]] : [],
        ["enabled", plugin.enabledByDefault ?? false],
        ...plugin.required ? [["required", true]] : [],
        ...plugin.isVencord ? [["vencord", true]] : [],
        ...plugin.isModified ? [["modified", true]] : [],
        ...(plugin.patches ?? []).map(patch => ["patch", JSON.stringify(patch)]),
    ];
    return [`${dir}.js`, header.map(([field, value]) => `// @${field} ${value}\n`).join("") + code];
}));

await mkdir(out, { recursive: true });
const wanted = new Set(bundles.map(([file]) => file));
await Promise.all((await readdir(out)).filter(file => file.endsWith(".js") && !wanted.has(file)).map(file => rm(join(out, file))));
await Promise.all(bundles.map(async ([file, text]) => {
    const path = join(out, file);
    if (await readFile(path, "utf8").catch(() => undefined) !== text) await writeFile(path, text);
}));

await bundleQuickCss(root);

console.log(`Bundled ${names.length} plugins`);
