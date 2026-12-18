import { addContextMenuItem } from "@api/ContextMenu";
import { addMessageAccessoryButton } from "@api/MessageAccessories";
import { addMessagePopoverButton } from "@api/MessagePopover";
import { definePluginSettings, migratePluginSettings } from "@api/Settings";
import { MessageStore } from "@api/Stores";
import { Devs, EquicordDevs } from "@utils/constants";
import { showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";
import { GoogleLanguages } from "../translate/languages";
import { getContextMessage } from "../viewRaw/messageContext";

const EXTRA_LANGUAGES: Record<string, string> = {
    tp: "Toki Pona",
    sh: "Shavian",
};

const TOKI_OFFLINE_GLOSS: Record<string, string> = {
    mi: "I/me",
    sina: "you",
    ona: "they/it",
    li: "(verb)",
    e: "(obj)",
    la: "(context)",
    pi: "of",
    en: "and",
    anu: "or",
    ala: "no/not",
    pona: "good/simple",
    ike: "bad",
    suli: "big/important",
    lili: "small",
    toki: "speak/language/hello",
    olin: "love",
    sona: "know",
    wile: "want/need",
    ken: "can/possible",
    lon: "at/in/exist",
    tawa: "to/go/for",
    tan: "from/because",
    kama: "come/become",
    pali: "do/make/work",
    lukin: "see/look",
    kute: "hear/listen",
    moku: "eat/food",
    telo: "water/liquid",
    jan: "person",
    soweli: "animal",
    tomo: "house/room",
    ma: "land/world",
    tenpo: "time",
    suno: "sun/light",
    mun: "moon/star",
    mute: "many/very",
    ale: "all/everything",
    ali: "all/everything",
    ni: "this/that",
    seme: "what/which",
    ilo: "tool/device",
    lipu: "document/page",
    nimi: "word/name",
    pilin: "feel/heart",
    musi: "fun/play",
    lape: "sleep",
    awen: "stay/keep",
    pana: "give/send",
    jo: "have",
    kepeken: "using",
    sama: "same/like",
    ante: "different/change",
    sin: "new",
    pini: "end/finish",
    open: "open/start",
    taso: "but/only",
    kin: "also/too",
    a: "!",
    o: "(hey/please)",
    mu: "(animal sound)",
};

function formatLangName(code: string): string {
    return EXTRA_LANGUAGES[code] ?? (GoogleLanguages as Record<string, string>)[code] ?? code;
}

function glossTokiPona(text: string): string {
    return text
        .trim()
        .split(/\s+/)
        .map(raw => {
            const clean = raw.toLowerCase().replace(/^[^a-z]+|[^a-z]+$/g, "");
            return TOKI_OFFLINE_GLOSS[clean] ?? raw;
        })
        .join(" ");
}

const settings = definePluginSettings({
    target: {
        type: OptionType.STRING,
        description: "Target language",
        default: "en",
        restartNeeded: true,
    },
    toki: {
        type: OptionType.BOOLEAN,
        description: "Enable Toki Pona",
        default: true,
        restartNeeded: true,
    },
    sitelen: {
        type: OptionType.BOOLEAN,
        description: "Enable Sitelen Pona",
        default: true,
        restartNeeded: true,
    },
    shavian: {
        type: OptionType.BOOLEAN,
        description: "Enable Shavian",
        default: true,
        restartNeeded: true,
    },
});

const TOKI_DICTIONARY_RE = /\b(?:leko|weka|pan|lete|linja|lipu|suli|nimi|akesi|misikeke|selo|ike|sijelo|sona|lili|pimeja|ante|jo|loje|telo|walo|kijetesantakalu|kasi|waso|wile|utala|lukin|sina|lape|ma|pilin|jasima|la|olin|pipi|meso|lawa|pi|pakala|oko|tan|ken|jaki|unpa|esun|seme|sitelen|len|kule|soko|open|ala|tenpo|lon|sinpin|pini|kokosila|mama|musi|monsi|mewika|taso|ona|mun|kiwen|tomo|mute|mi|nena|palisa|meli|laso|wawa|ale|kipisi|kulupu|ilo|lupa|nanpa|en|mu|jelo|kili|tonsi|moku|ni|kama|pu|poki|monsuta|sin|lasina|poka|soweli|sewi|elena|epiku|moli|pona|lanpan|alasa|anu|kute|uta|luka|suno|sama|awen|namako|suwi|noka|seli|mije|sike|jan|pali|tawa|inli|nasa|mani|wan|insa|nijon|nasin|kalama|ijo|toki|anpa|kala|kepeken|ko|kon|pana|tu|supa|kin|usawi|yupekosi)\b/gm;

function isTokiPona(text: string): boolean {
    const trimmed = text.trim();
    if (!trimmed) return false;
    const words = trimmed.split(/\s+/);
    return (trimmed.match(TOKI_DICTIONARY_RE) || []).length >= words.length * 0.5;
}

const SITELEN_RE = /[\u{F1900}-\u{F19AF}]/u;
const SHAVIAN_RE = /[\u{10450}-\u{1047F}]/u;
const DICTIONARY_ROOT = "https://raw.githubusercontent.com/ForkPrince/TranslatePlus/";
const PUNCTUATION_MAP: Record<string, string> = {
    '"': "\"",
    "«": "\"",
    "»": "\"",
    ",": ",",
    "!": "!",
    "?": "?",
    ".": ".",
    "(": "(",
    ")": ")",
    "/": "/",
    ";": ";",
    ":": ":",
};

const dictionaryCache = new Map<string, Record<string, string>>();
const MAX_ACCESSORIES = 100;
const accessoryDisposers = new Map<string, () => void>();
let running = false;

async function loadDictionary(path: string): Promise<Record<string, string>> {
    const cached = dictionaryCache.get(path);
    if (cached) return cached;
    const response = await fetch(DICTIONARY_ROOT + path);
    if (!response.ok) throw new Error(`Dictionary HTTP ${response.status}`);
    const data = await response.json<Record<string, string>>();
    dictionaryCache.set(path, data);
    return data;
}

async function translateSitelen(text: string): Promise<string> {
    const spaced = Array.from(text).join(" ");
    const dictionary = await loadDictionary("5ca152b134ea11433971f21b2ef8d556d4306717/sitelen-pona.json");
    const sorted = Object.keys(dictionary)
        .filter(Boolean)
        .sort((a, b) => b.length - a.length)
        .map(k => k.replace(/[.*+?^${}()|[\]\\]/g, "\\$&"));
    if (!sorted.length) return spaced;
    const pattern = new RegExp(`(${sorted.join("|")})`, "gu");
    return spaced.replace(pattern, match => (Object.hasOwn(dictionary, match) ? dictionary[match] : match));
}

async function translateShavian(text: string): Promise<string> {
    const dictionary = await loadDictionary("322199d5fdb1a9506591c9f4a2826338b5d67e38/shavian.json");
    const words = text.split(/\s+/);
    const out: string[] = [];
    for (let word of words) {
        let before = "";
        let after = "";
        if (word.length > 0 && Object.hasOwn(PUNCTUATION_MAP, word[0])) {
            before = PUNCTUATION_MAP[word[0]];
            word = word.slice(1);
        }
        if (word.length > 0 && Object.hasOwn(PUNCTUATION_MAP, word[word.length - 1])) {
            after = PUNCTUATION_MAP[word[word.length - 1]];
            word = word.slice(0, -1);
        }
        const mapped = Object.hasOwn(dictionary, word) ? dictionary[word] : word;
        out.push(`${before}${mapped}${after}`);
    }
    return out.join(" ").trim();
}

async function googleTranslate(target: string, text: string): Promise<{ src: string; text: string; }> {
    if (!text) return { src: "", text: "" };
    const query = new URLSearchParams({ client: "gtx", sl: "auto", tl: target, dt: "t", dj: "1", source: "input", q: text });
    const response = await fetch(`https://translate.googleapis.com/translate_a/single?${query}`);
    if (!response.ok) throw new Error(`Translation HTTP ${response.status}`);
    const data = await response.json<{ src?: string; sentences?: { trans?: string; }[]; }>();
    return {
        src: data.src || "auto",
        text: data.sentences?.map(sentence => sentence.trans ?? "").join("") ?? "",
    };
}

async function translateText(text: string): Promise<{ label: string; output: string; }> {
    const target = settings.store.target.trim() || "en";
    const isSitelen = settings.store.sitelen && SITELEN_RE.test(text);
    if (isSitelen || (settings.store.toki && isTokiPona(text.toLowerCase()))) {
        const source = isSitelen ? await translateSitelen(text) : text;
        let english = "";
        try {
            const response = await fetch("https://aiapi.serversmp.xyz/toki", {
                method: "POST",
                headers: { Accept: "application/json", "Content-Type": "application/json" },
                body: JSON.stringify({ text: source, src: "tl", target: "en" }),
            });
            if (response.ok) {
                const { translation } = await response.json<{ translation?: string[]; }>();
                english = translation?.[0] ?? "";
            }
        } catch {
            // Fall back to offline Toki Pona word gloss when API is unreachable
        }
        if (!english) {
            english = glossTokiPona(source);
        }
        return {
            label: isSitelen ? "Sitelen Pona" : formatLangName("tp"),
            output: english && target !== "en"
                ? (await googleTranslate(target, english).catch(() => ({ src: "en", text: english }))).text
                : english,
        };
    }
    if (settings.store.shavian && SHAVIAN_RE.test(text)) {
        const english = await translateShavian(text);
        return {
            label: formatLangName("sh"),
            output: target === "en" ? english : (await googleTranslate(target, english)).text,
        };
    }
    const result = await googleTranslate(target, text);
    return { label: formatLangName(result.src || target), output: result.text };
}

function attachTranslationAccessory(messageId: string, label: string, output: string): void {
    const existing = accessoryDisposers.get(messageId);
    if (existing) {
        existing();
        accessoryDisposers.delete(messageId);
    }
    if (accessoryDisposers.size >= MAX_ACCESSORIES) {
        const oldest = accessoryDisposers.keys().next().value;
        if (oldest !== undefined) {
            accessoryDisposers.get(oldest)?.();
            accessoryDisposers.delete(oldest);
        }
    }
    const dispose = addMessageAccessoryButton(
        `translate-plus-${messageId}`,
        {
            icon: "icons/Language.svg",
            label: `Translated from ${label}`,
            text: output,
            tooltip: "Click to dismiss translation",
            onClick() {
                dispose();
                accessoryDisposers.delete(messageId);
            },
        },
        messageId,
    );
    accessoryDisposers.set(messageId, dispose);
}

async function handleTranslateClick(event: Equicord.UiClickEvent): Promise<void> {
    const msg = await getContextMessage(event);
    const text = String(msg?.content || "").trim();
    if (!text) {
        showToast?.("Translate+: no message text to translate.", "warning");
        return;
    }
    void translateText(text)
        .then(({ label, output }) => {
            if (!running) return;
            if (!output) {
                showToast?.("Translate+: empty translation response.", "warning");
                return;
            }
            if (event.messageId) {
                attachTranslationAccessory(event.messageId, label, output);
            }
        })
        .catch(() => {
            if (!running) return;
            showToast?.("Translate+: translation request failed.", "danger");
        });
}

const cleanups: (() => void)[] = [];

migratePluginSettings("TranslatePlus", "Translate+");
definePlugin({
    name: "TranslatePlus",
    description: "Kittycord's translate plugin but with support for artistic languages!",
    tags: ["Chat", "Utility"],
    authors: [Devs.Ven, EquicordDevs.Prince527],
    settings,

    start() {
        running = true;
        cleanups.push(
            addContextMenuItem("message", {
                icon: "icons/Language.svg",
                id: "ec-trans",
                label: "Translate",
                after: "Copy Text",
                render({ channelId, messageId }) {
                    const msg = channelId && messageId ? MessageStore.getMessage(channelId, messageId) : undefined;
                    return !msg || msg.content ? {} : null;
                },
                onClick: handleTranslateClick,
            }),
            addMessagePopoverButton("translate-plus", { icon: "icons/Language.svg", tooltip: "Translate+", label: "Translate+", onClick: handleTranslateClick }),
        );
    },

    stop() {
        running = false;
        while (cleanups.length) cleanups.pop()?.();
        for (const dispose of accessoryDisposers.values()) {
            dispose();
        }
        accessoryDisposers.clear();
        dictionaryCache.clear();
    },

    gateway: {
        MESSAGE_DELETE(data: Record<string, any>) {
            const id = typeof data?.id === "string" ? data.id : "";
            if (!id) return;
            const dispose = accessoryDisposers.get(id);
            if (dispose) {
                dispose();
                accessoryDisposers.delete(id);
            }
        },
        MESSAGE_DELETE_BULK(data: Record<string, any>) {
            if (!Array.isArray(data?.ids)) return;
            for (const id of data.ids) {
                const key = String(id);
                const dispose = accessoryDisposers.get(key);
                if (dispose) {
                    dispose();
                    accessoryDisposers.delete(key);
                }
            }
        },
    },
});
