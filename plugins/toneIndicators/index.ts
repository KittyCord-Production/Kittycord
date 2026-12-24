import { addMessageAccessoryButton } from "@api/MessageAccessories";
import { definePluginSettings } from "@api/Settings";
import { EquicordDevs } from "@utils/constants";
import { showAlert } from "@utils/modal";
import definePlugin, { OptionType } from "@utils/types";

const MAX_ACCESSORIES = 200;
const accessoryDisposers = new Map<string, () => void>();

const BUILTIN_INDICATORS: Record<string, string> = {
    j: "Joking",
    hj: "Half Joking",
    s: "Sarcastic",
    _sarc: "Sarcastic",
    gen: "Genuine",
    _g: "Genuine",
    genq: "Genuine Question",
    _gq: "Genuine Question",
    srs: "Serious",
    nsrs: "Non-Serious",
    pos: "Positive Connotation",
    _pc: "Positive Connotation",
    neu: "Neutral Connotation",
    neg: "Negative Connotation",
    _nc: "Negative Connotation",
    p: "Platonic",
    r: "Romantic",
    a: "Alterous",
    c: "Copypasta",
    l: "Lyrics",
    _ly: "Lyrics",
    lh: "Light-Hearted",
    nm: "Not Mad",
    lu: "A Little Upset",
    nbh: "Not Directed At Anybody Here",
    nay: "Not Directed At You",
    ay: "Directed At You",
    nsb: "Not Subtweeting",
    x: "Sexual Intent",
    _sx: "Sexual Intent",
    nx: "Non-Sexual Intent",
    _nsx: "Non-Sexual Intent",
    rh: "Rhetorical Question",
    _rt: "Rhetorical Question",
    t: "Teasing",
    ij: "Inside Joke",
    m: "Metaphorically",
    li: "Literally",
    hyp: "Hyperbole",
    ex: "Exaggeration",
    f: "Fake",
    q: "Quote",
    th: "Threat",
    cb: "Clickbait",
    ref: "Reference",
    nf: "Not Forced",
    nbr: "Not Being Rude",
    ot: "Off-Topic",
    nj: "Not Joking",
    naj: "Not A Joke",
};

const settings = definePluginSettings({
    prefix: {
        type: OptionType.STRING,
        description: "Prefix character(s) for tone indicators.",
        default: "/",
    },
    customIndicators: {
        type: OptionType.STRING,
        description: "Custom tone indicators (format: jk=Joking; srs=Serious)",
        default: "",
    },
});

function getCustomIndicators(): Record<string, string> {
    const raw = String(settings.store.customIndicators || "");
    const result: Record<string, string> = {};
    for (const entry of raw.split(";")) {
        const [key, ...rest] = entry.split("=");
        const trimmedKey = key?.trim().toLowerCase();
        const value = rest.join("=").trim();
        if (trimmedKey && value) {
            result[trimmedKey] = value;
        }
    }
    return result;
}

function stripLeadingPrefix(rawCode: string, prefix: string): string {
    const trimmed = rawCode.trim();
    if (prefix && trimmed.startsWith(prefix)) {
        return trimmed.slice(prefix.length);
    }
    return trimmed;
}

function lookupTone(rawCode: string): string | null {
    const prefix = settings.store.prefix || "/";
    const code = stripLeadingPrefix(rawCode, prefix).replace(/^_/, "").toLowerCase();
    if (!code) return null;
    const custom = getCustomIndicators();
    return (
        custom[code] ??
        custom[`_${code}`] ??
        BUILTIN_INDICATORS[code] ??
        BUILTIN_INDICATORS[`_${code}`] ??
        null
    );
}

function buildIndicatorRegex(): RegExp {
    const custom = getCustomIndicators();
    const allIndicators = new Set<string>();
    for (const key of Object.keys(BUILTIN_INDICATORS)) {
        allIndicators.add(key.replace(/^_/, ""));
    }
    for (const key of Object.keys(custom)) {
        allIndicators.add(key.replace(/^_/, ""));
    }
    const escaped = Array.from(allIndicators)
        .filter(Boolean)
        .map(ind => ind.replace(/[.*+?^${}()|[\]\\]/g, "\\$&"))
        .sort((a, b) => b.length - a.length);

    const prefix = settings.store.prefix || "/";
    let escapedPrefix = prefix.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
    if (/[*_~`|]/.test(prefix)) {
        escapedPrefix = `(?:\\\\${escapedPrefix}|${escapedPrefix})`;
    }
    return new RegExp(`(?:^|\\s)${escapedPrefix}(${escaped.join("|")})(?=\\s|$|[^\\s\\w/])`, "giu");
}

function extractTonesFromText(text: string): Array<{ code: string; meaning: string; }> {
    const re = buildIndicatorRegex();
    const seen = new Set<string>();
    const results: Array<{ code: string; meaning: string; }> = [];
    for (const match of text.matchAll(re)) {
        const code = match[1].toLowerCase();
        if (seen.has(code)) continue;
        const meaning = lookupTone(code);
        if (meaning) {
            seen.add(code);
            results.push({ code, meaning });
        }
    }
    return results;
}

function disposeMessageAccessory(messageId: string): void {
    const dispose = accessoryDisposers.get(messageId);
    if (dispose) {
        dispose();
        accessoryDisposers.delete(messageId);
    }
}

function attachToneAccessory(msg: Record<string, any>): void {
    const messageId = typeof msg?.id === "string" ? msg.id : "";
    const content = typeof msg?.content === "string" ? msg.content : "";
    if (!messageId) return;
    const found = content ? extractTonesFromText(content) : [];
    if (!found.length) {
        disposeMessageAccessory(messageId);
        return;
    }
    disposeMessageAccessory(messageId);
    if (accessoryDisposers.size >= MAX_ACCESSORIES) {
        const oldest = accessoryDisposers.keys().next().value;
        if (oldest !== undefined) disposeMessageAccessory(oldest);
    }
    const prefix = settings.store.prefix || "/";
    const summary = found.map(t => `${prefix}${t.code}: ${t.meaning}`).join(" · ");
    const dispose = addMessageAccessoryButton(
        `tone-indicator-${messageId}`,
        {
            icon: "icons/ChatSmile.svg",
            label: "Tone",
            text: summary,
            tooltip: summary,
            onClick() {
                const lines = found.map(t => `• ${prefix}${t.code} - ${t.meaning}`);
                showAlert("Tone Indicators in Message", lines.join("\n"));
            },
        },
        messageId,
    );
    accessoryDisposers.set(messageId, dispose);
}

definePlugin({
    name: "ToneIndicators",
    description: "Show tooltips for tone indicators like /srs, /gen, etc. in sent messages.",
    tags: ["Chat", "Utility"],
    authors: [EquicordDevs.justjxke],
    settings,

    stop() {
        for (const dispose of accessoryDisposers.values()) {
            dispose();
        }
        accessoryDisposers.clear();
    },

    gateway: {
        MESSAGE_CREATE(msg: Record<string, any>) {
            attachToneAccessory(msg);
        },
        MESSAGE_UPDATE(msg: Record<string, any>) {
            if (typeof msg?.content === "string") attachToneAccessory(msg);
        },
        MESSAGE_DELETE(data: Record<string, any>) {
            if (typeof data?.id === "string") disposeMessageAccessory(data.id);
        },
        MESSAGE_DELETE_BULK(data: Record<string, any>) {
            if (!Array.isArray(data?.ids)) return;
            for (const id of data.ids) disposeMessageAccessory(String(id));
        },
    },
});
