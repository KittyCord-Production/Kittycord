import { addContextMenuItem, updateContextMenuItem } from "@api/ContextMenu";
import { RestAPI } from "@api/RestAPI";
import { definePluginSettings } from "@api/Settings";
import { Devs } from "@utils/constants";
import { showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const MENU_ID = "emoji-spam";
const MAX_REACTIONS = 20;
const GAP_MS = 400;
const ZWJ = 0x200d;
const encoder = new TextEncoder();

type Series = {
    name: string;
    text: string;
    burst: boolean;
};

type RestFailure = {
    status?: number;
    body?: {
        retry_after?: unknown;
        message?: unknown;
    };
};

const LOOKALIKES: Record<string, readonly string[]> = {
    A: ["\u{1F170}️"],
    B: ["\u{1F171}️"],
    C: ["©️"],
    E: ["\u{1F4E7}"],
    H: ["♓"],
    I: ["ℹ️"],
    M: ["Ⓜ️", "♏"],
    N: ["♑"],
    O: ["\u{1F17E}️", "⭕"],
    P: ["\u{1F17F}️"],
    R: ["®️"],
    S: ["\u{1F4B2}"],
    T: ["✝️"],
    U: ["⛎"],
    V: ["♈"],
    X: ["❌", "✖️"],
    Z: ["\u{1F4A4}"],
    "!": ["❗", "❕", "‼️"],
    "?": ["❓", "❔", "⁉️"],
    "#": ["#️⃣"],
    "*": ["*️⃣"],
    "+": ["➕"],
    "-": ["➖"],
};

let entries: Series[] = [];
let removeMenu: (() => void) | null = null;
let active = false;
let menuActive = false;
const busy = new Set<string>();

const settings = definePluginSettings({
    series: {
        type: OptionType.STRING,
        displayName: "Series",
        description: "One per line as Name: emojis. A line starting with ! sends super reactions.",
        multiline: true,
        default: "Fire: 🔥💀😭\nHype: 🔥💯🚀🙌\nSad: 😭💔🥀\nClown: 🤡🎪🎈",
        onChange() {
            refresh();
        },
    },
    words: {
        type: OptionType.STRING,
        displayName: "Words to spell",
        description: "Comma-separated.",
        default: "W, L, OK, YES, NO",
        onChange() {
            refresh();
        },
    },
});

function joins(code: number): boolean {
    return code === 0xfe0e || code === 0xfe0f || code === 0x20e3
        || (code >= 0x1f3fb && code <= 0x1f3ff)
        || (code >= 0xe0020 && code <= 0xe007f);
}

function isFlag(code: number): boolean {
    return code >= 0x1f1e6 && code <= 0x1f1ff;
}

function cluster(text: string): string {
    const first = text.codePointAt(0);
    if (first === undefined) return text;
    const firstLength = first > 0xffff ? 2 : 1;
    let end = firstLength;
    let last = first;
    let flags = isFlag(first) ? 1 : 0;
    let at = firstLength;
    while (at < text.length) {
        const code = text.codePointAt(at);
        if (code === undefined) break;
        const pair = flags === 1 && isFlag(code);
        if (!(last === ZWJ || code === ZWJ || joins(code) || pair)) break;
        const length = code > 0xffff ? 2 : 1;
        if (isFlag(code)) flags += 1;
        end = at + length;
        last = code;
        at += length;
    }
    return text.slice(0, end);
}

function custom(text: string): { key: string; length: number; } | null {
    let inner: string;
    let prefixLength: number;
    if (text.startsWith("<a:")) {
        inner = text.slice(3);
        prefixLength = 3;
    } else if (text.startsWith("<:")) {
        inner = text.slice(2);
        prefixLength = 2;
    } else {
        return null;
    }
    const name = /^[A-Za-z0-9_~]*/.exec(inner)?.[0] ?? "";
    const afterName = inner.slice(name.length);
    if (!afterName.startsWith(":")) return null;
    const digits = afterName.slice(1);
    const id = /^\d*/.exec(digits)?.[0] ?? "";
    if (name.length === 0 || id.length === 0 || digits[id.length] !== ">") return null;
    return { key: `${name}:${id}`, length: prefixLength + name.length + 1 + id.length + 1 };
}

function emojis(text: string): string[] {
    const keys: string[] = [];
    let rest = text.trim();
    while (rest.length > 0) {
        const parsed = custom(rest);
        let key: string;
        let length: number;
        if (parsed !== null) {
            key = parsed.key;
            length = parsed.length;
        } else {
            const emoji = cluster(rest);
            key = emoji;
            length = emoji.length;
        }
        if (!keys.includes(key)) keys.push(key);
        rest = rest.slice(length).trimStart();
    }
    return keys;
}

function superOf(text: string): [boolean, string] {
    return text.startsWith("!") ? [true, text.slice(1).trimStart()] : [false, text];
}

function seriesList(raw: string): Series[] {
    const list: Series[] = [];
    for (const line of raw.split(/\r?\n/)) {
        const [burst, text] = superOf(line.trim());
        const at = text.indexOf(": ");
        let name: string;
        let emojiList: string;
        if (at !== -1) {
            const head = text.slice(0, at);
            if (head.includes(":") || head.includes("<")) {
                name = text;
                emojiList = text;
            } else {
                name = head.trim();
                emojiList = text.slice(at + 2).trim();
            }
        } else {
            name = text;
            emojiList = text;
        }
        if (emojiList.length > 0) list.push({ name, text: emojiList, burst });
    }
    return list;
}

function letters(char: string): string[] {
    const options: string[] = [];
    const code = char.charCodeAt(0);
    if (char.length === 1 && code >= 65 && code <= 90) {
        options.push(String.fromCodePoint(0x1f1e6 + code - 65));
    } else if (char.length === 1 && code >= 48 && code <= 57) {
        options.push(`${char}️⃣`);
    }
    const extra = LOOKALIKES[char];
    if (extra) options.push(...extra);
    return options;
}

function spell(word: string, burst: boolean): Series | null {
    const upper = word.toUpperCase();
    const used: string[] = [];
    for (const char of upper) {
        if (/\s/.test(char)) continue;
        const emoji = letters(char).find(option => !used.includes(option));
        if (emoji === undefined) return null;
        used.push(emoji);
    }
    if (used.length === 0) return null;
    return { name: `Spell ${upper}`, text: used.join(" "), burst };
}

function encode(text: string): string {
    let out = "";
    for (const byte of encoder.encode(text)) {
        if (
            (byte >= 48 && byte <= 57)
            || (byte >= 65 && byte <= 90)
            || (byte >= 97 && byte <= 122)
            || byte === 45 || byte === 95 || byte === 46 || byte === 126 || byte === 58
        ) {
            out += String.fromCharCode(byte);
        } else {
            out += `%${byte.toString(16).toUpperCase().padStart(2, "0")}`;
        }
    }
    return out;
}

function asFailure(error: unknown): RestFailure {
    return error !== null && typeof error === "object" ? error as RestFailure : {};
}

function errorMessage(error: unknown): string {
    const failure = asFailure(error);
    if (typeof failure.body?.message === "string") return failure.body.message;
    if (typeof failure.status === "number") return `HTTP ${failure.status}`;
    return error instanceof Error ? error.message : String(error);
}

function sleep(ms: number): Promise<void> {
    return new Promise<void>(resolve => {
        setTimeout(resolve, ms);
    });
}

async function put(path: string): Promise<void> {
    try {
        await RestAPI.put({ url: path });
        return;
    } catch (error) {
        const failure = asFailure(error);
        if (failure.status !== 429) throw new Error(errorMessage(error));
        const retry = failure.body?.retry_after;
        const wait = typeof retry === "number" && Number.isFinite(retry) ? retry : 1;
        await sleep(Math.min(60_000, Math.max(0, wait * 1000)));
        try {
            await RestAPI.put({ url: path });
        } catch (retryError) {
            throw new Error(errorMessage(retryError));
        }
    }
}

async function react(channel: string, id: string, series: Series): Promise<void> {
    const keys = emojis(series.text);
    if (keys.length > MAX_REACTIONS) showToast?.(`Only the first ${MAX_REACTIONS} fit on a message.`, "warning");
    if (busy.has(id)) throw new Error("Still reacting to this message.");
    busy.add(id);
    const query = series.burst ? "?type=1" : "";
    const total = Math.min(keys.length, MAX_REACTIONS);
    try {
        for (let index = 0; index < total; index++) {
            if (!active) return;
            if (index > 0) {
                await sleep(GAP_MS);
                if (!active) return;
            }
            const path = `/channels/${channel}/messages/${id}/reactions/${encode(keys[index])}/@me${query}`;
            try {
                await put(path);
            } catch (error) {
                const detail = error instanceof Error ? error.message : String(error);
                throw new Error(`Stopped at ${index + 1} of ${total}: ${detail.endsWith(".") ? detail : `${detail}.`}`);
            }
        }
    } finally {
        busy.delete(id);
    }
}

async function run(event: Equicord.UiClickEvent, series: Series) {
    const channel = event.channelId;
    const id = event.messageId;
    if (!channel || !id || !active) return;
    try {
        await react(channel, id, series);
    } catch (error) {
        showToast?.(error instanceof Error ? error.message : String(error), "danger");
    }
}

function choiceLabel(series: Series): string {
    const label = series.name === series.text || series.name.startsWith("Spell ")
        ? series.name
        : `${series.name}  ${series.text}`;
    return series.burst ? `Super ${label}` : label;
}

function buildEntries(): Series[] {
    const list = seriesList(settings.store.series);
    for (const raw of settings.store.words.split(",")) {
        const [burst, text] = superOf(raw.trim());
        const spelled = spell(text, burst);
        if (spelled !== null) list.push(spelled);
    }
    return list;
}

function buildChildren(): Equicord.ContextMenuChildItem[] {
    return entries.map((series, index) => ({
        id: `${MENU_ID}-${index}`,
        label: choiceLabel(series),
        onClick(event) {
            void run(event, series);
        },
    }));
}

function refresh() {
    entries = buildEntries();
    if (menuActive) updateContextMenuItem("message", MENU_ID, { children: buildChildren() });
}

definePlugin({
    name: "EmojiSpam",
    description: "Reacts to a message with a series of emojis, or spells a word in letter emojis.",
    tags: ["Reactions", "Emotes", "Fun"],
    authors: [Devs.Kittycord],
    settings,

    start() {
        active = true;
        busy.clear();
        entries = buildEntries();
        menuActive = true;
        removeMenu = addContextMenuItem("message", {
            id: MENU_ID,
            label: "Add Reaction Series",
            icon: "icons/ChatSmile.svg",
            render: () => entries.length > 0 ? {} : null,
            children: buildChildren(),
        });
    },

    stop() {
        active = false;
        menuActive = false;
        removeMenu?.();
        removeMenu = null;
        entries = [];
        busy.clear();
    },
});
