import { addKeyListener, KeyboardEvent, removeKeyListener } from "@api/Keyboard";
import { definePluginSettings } from "@api/Settings";
import { sql } from "@api/Stores";
import { Devs } from "@utils/constants";
import { log } from "@utils/Logger";
import { openModal } from "@utils/modal";
import { openChannel, openExternal, showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const SHOW_KEY = "show";
const DEFAULT_SHORTCUT = "Ctrl+Shift+K";
const SHOWN = 30;
const CHANNELS = `SELECT c.k,
    json_extract(CAST(c.v AS TEXT), '$.name'),
    json_extract(CAST(c.v AS TEXT), '$.type'),
    COALESCE(json_extract(CAST(u.v AS TEXT), '$.global_name'), json_extract(CAST(u.v AS TEXT), '$.username'))
FROM channels c
LEFT JOIN users u ON u.k = substr('00000000000000000000' || json_extract(CAST(c.v AS TEXT), '$.recipient_ids[0]'), -20)`;
const GUILDS = "SELECT k, COALESCE(json_extract(CAST(v AS TEXT), '$.properties.name'), json_extract(CAST(v AS TEXT), '$.name')) FROM guilds";

type Entry = {
    label: string;
    hint: string;
    lower: string;
    link: string;
    channel?: string;
    guild?: string;
};

type Shortcut = {
    key: string;
    ctrl: boolean;
    shift: boolean;
    alt: boolean;
};

let modal: Equicord.CustomModalHandle | null = null;
let busy = false;
let running = false;
let entries: Entry[] = [];
let query = "";
let shown: number[] = [];
let shortcut: Shortcut | null = null;

const settings = definePluginSettings({
    show: {
        type: OptionType.COMPONENT,
        displayName: "Open Kitty Search",
        render(): Equicord.UiNode {
            return {
                type: "button",
                id: "kitty-search-show",
                label: "Open Kitty Search",
                icon: "icons/MagnifyingGlass.svg",
                variant: "secondary",
                action: SHOW_KEY,
            };
        },
        onAction(action: string) {
            if (action === SHOW_KEY) void show();
        },
    },
    shortcut: {
        type: OptionType.STRING,
        displayName: "Shortcut",
        description: "Keys that open the search, like Ctrl+Shift+K or Alt+S. Needs Ctrl or Alt. Leave it empty to turn the shortcut off.",
        default: DEFAULT_SHORTCUT,
        onChange(value: string) {
            if (running) bind(value);
        },
    },
});

function cellText(cell: unknown): string | null {
    return typeof cell === "string" && cell.length > 0 ? cell : null;
}

function cellNumber(cell: unknown): number | null {
    if (typeof cell === "number") return Number.isFinite(cell) ? Math.trunc(cell) : null;
    if (typeof cell === "string" && /^[+-]?\d+$/.test(cell.trim())) return Number(cell.trim());
    return null;
}

function parseId(text: string): string | null {
    if (!/^\d+$/.test(text)) return null;
    return text.replace(/^0+/, "") || "0";
}

function makeEntry(label: string, hint: string, link: string): Entry {
    return { label, hint, lower: label.toLowerCase(), link };
}

async function collect(): Promise<Entry[]> {
    const guilds = new Map<string, string>();
    const list: Entry[] = [];
    try {
        const rows = await sql(GUILDS);
        for (const row of rows.rows) {
            const key = cellText(row[0]);
            const name = cellText(row[1]);
            if (!key || !name) continue;
            const id = parseId(key);
            if (!id) continue;
            list.push(makeEntry(name, "Server", `discord://-/channels/${id}`));
            guilds.set(id, name);
        }
    } catch {
        log.warn("Could not read servers from the cache.");
    }
    try {
        const rows = await sql(CHANNELS);
        for (const row of rows.rows) {
            const key = cellText(row[0]);
            if (!key) continue;
            const at = key.indexOf(":");
            if (at === -1) continue;
            const guild = parseId(key.slice(0, at));
            const channel = parseId(key.slice(at + 1));
            if (!guild || !channel) continue;
            const kind = cellNumber(row[2]) ?? 0;
            if (kind === 4) continue;
            if (guild === "0") {
                const name = cellText(row[1]) ?? cellText(row[3]);
                if (!name) continue;
                list.push({
                    ...makeEntry(name, "Direct message", `discord://-/channels/@me/${channel}`),
                    channel,
                });
                continue;
            }
            const name = cellText(row[1]);
            if (!name) continue;
            const place = guilds.get(guild) ?? "";
            const voice = kind === 2 || kind === 13;
            const label = voice ? name : `#${name}`;
            list.push({
                ...makeEntry(label, place, `discord://-/channels/${guild}/${channel}`),
                channel,
                guild,
            });
        }
    } catch {
        log.warn("Could not read channels from the cache.");
    }
    return list;
}

function buildBody(): Equicord.UiNode {
    const needle = query.trim().toLowerCase();
    shown = entries
        .map((_, index) => index)
        .filter(index => needle !== "" && entries[index].lower.includes(needle))
        .slice(0, SHOWN);
    const rows: Equicord.UiNode[] = [];
    if (shown.length === 0) {
        rows.push({
            type: "text",
            text: needle === "" ? "Type to search your servers and channels." : "Nothing found.",
            color: "muted",
        });
    }
    for (let slot = 0; slot < shown.length; slot++) {
        const entry = entries[shown[slot]];
        rows.push({
            type: "row",
            gap: 8,
            align: "center",
            children: [
                {
                    type: "stack",
                    gap: 2,
                    flexGrow: 1,
                    children: [
                        { type: "text", text: entry.label, size: 14, weight: 700 },
                        { type: "text", text: entry.hint, size: 12, color: "muted" },
                    ],
                },
                {
                    type: "button",
                    id: `kitty-search-open-${slot}`,
                    label: "Open",
                    variant: "secondary",
                    action: `open:${slot}`,
                },
            ],
        });
    }
    return {
        type: "stack",
        gap: 8,
        children: [
            {
                type: "input",
                id: "kitty-search-input",
                value: query,
                placeholder: "Search servers and channels",
                action: "search",
            },
            { type: "scroll", maxHeight: 420, gap: 6, paddingY: 4, children: rows },
        ],
    };
}

function openEntry(entry: Entry) {
    if (entry.channel) {
        const opened = openChannel?.(entry.channel, entry.guild ?? null);
        if (opened) return;
    }
    if (!openExternal) {
        showToast?.("Couldn't open that.", "danger");
        return;
    }
    try {
        openExternal(entry.link);
    } catch {
        showToast?.("Couldn't open that.", "danger");
    }
}

function go(slot: number, handle: Equicord.CustomModalHandle) {
    const entry = entries[shown[slot]];
    if (!Number.isInteger(slot) || !entry) return;
    modal = null;
    handle.close();
    openEntry(entry);
}

async function show() {
    if (!running || modal || busy) return;
    busy = true;
    const list = await collect();
    busy = false;
    if (!running || modal) return;
    entries = list;
    query = "";
    const handle = openModal({
        title: "Kitty Search",
        size: "md",
        body: buildBody(),
        onAction(action, value) {
            if (action === "search") {
                query = value ?? "";
                handle.update({ body: buildBody() });
                return;
            }
            if (action.startsWith("open:")) {
                go(Number(action.slice(5)), handle);
            }
        },
        onClose() {
            if (modal === handle) modal = null;
        },
    });
    modal = handle;
}

function parseShortcut(text: string): Shortcut | null {
    let key = "";
    let ctrl = false;
    let shift = false;
    let alt = false;
    for (const raw of text.split("+")) {
        const part = raw.trim();
        if (!part) continue;
        const lower = part.toLowerCase();
        if (lower === "ctrl" || lower === "control" || lower === "strg" || lower === "cmd") {
            ctrl = true;
        } else if (lower === "shift" || lower === "umschalt") {
            shift = true;
        } else if (lower === "alt") {
            alt = true;
        } else if (!key) {
            key = part;
        } else {
            return null;
        }
    }
    return key && (ctrl || alt) ? { key, ctrl, shift, alt } : null;
}

function bind(text: string) {
    shortcut = null;
    if (!text.trim()) return;
    const parsed = parseShortcut(text);
    if (!parsed) {
        showToast?.("That shortcut needs Ctrl or Alt and one key, like Ctrl+Shift+K.", "warning");
        return;
    }
    shortcut = parsed;
}

function matchesCode(code: string, key: string): boolean {
    const lower = code.toLowerCase();
    return lower === key || lower === `key${key}` || lower === `digit${key}`;
}

function onKeyDown(event: KeyboardEvent) {
    const current = shortcut;
    if (!running || !current) return;
    if (event.ctrlKey !== current.ctrl || event.shiftKey !== current.shift || event.altKey !== current.alt) return;
    const key = current.key.toLowerCase();
    if (event.key.toLowerCase() !== key && !matchesCode(event.code, key)) return;
    event.preventDefault();
    if (!event.repeat) void show();
}

definePlugin({
    name: "KittySearch",
    description: "Find any server or channel and jump straight to it with a keyboard shortcut.",
    tags: ["Shortcuts", "Servers"],
    authors: [Devs.Kittycord],
    enabledByDefault: true,
    settings,

    start() {
        running = true;
        bind(settings.store.shortcut);
        addKeyListener("keydown", onKeyDown);
    },

    stop() {
        running = false;
        removeKeyListener("keydown", onKeyDown);
        modal?.close();
        modal = null;
        entries = [];
        shown = [];
        query = "";
        shortcut = null;
        busy = false;
    },
});
