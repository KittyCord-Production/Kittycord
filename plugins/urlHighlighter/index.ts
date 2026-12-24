import { definePluginSettings } from "@api/Settings";
import * as Storage from "@api/Storage";
import { Devs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

interface PatternEntry {
    pattern: string;
    color: string;
}

const DEFAULT_COLOR = "#eb7396";
const STORAGE_KEY = "patterns";
const URL_RE = /https?:\/\/[^\s<>()*`]+/gi;

let draftPattern = "";
let draftColor = DEFAULT_COLOR;

function loadPatterns(): PatternEntry[] {
    const raw = settings.store.patterns;
    if (!Array.isArray(raw)) return [];
    return raw.filter(
        (x): x is PatternEntry => Boolean(x && typeof x.pattern === "string" && x.pattern.trim().length > 0),
    );
}

function globToRegex(glob: string): RegExp {
    const escaped = glob.trim().replace(/[.+^${}()|[\]\\]/g, "\\$&").replace(/\*/g, ".*").replace(/\?/g, ".");
    return new RegExp(escaped, "i");
}

function highlightSegment(text: string, rules: RegExp[]): string {
    return text.replace(URL_RE, (url, offset: number, full: string) => {
        const before = full.slice(Math.max(0, offset - 2), offset);
        const after = full.slice(offset + url.length);
        for (const re of rules) {
            if (re.test(url)) {
                if ((before === "**" && after.startsWith("**")) || (before === "__" && after.startsWith("__"))) {
                    return url;
                }
                return settings.store.boldUrls ? `**${url}**` : `__${url}__`;
            }
        }
        return url;
    });
}

function highlightText(text: string, rules: RegExp[]): string {
    const parts = text.split(/(```[\s\S]*?```|`[^`\n]+`)/g);
    return parts.map((part, idx) => (idx % 2 === 1 ? part : highlightSegment(part, rules))).join("");
}

const HTTP_RE = /https?:\/\//i;

function processMessage(msg: Record<string, any>): Record<string, any> | void {
    const entries = loadPatterns();
    if (entries.length === 0) return;
    const rules = entries.map(e => globToRegex(e.pattern));
    let changed = false;
    if (typeof msg?.content === "string" && HTTP_RE.test(msg.content)) {
        const next = highlightText(msg.content, rules);
        if (next !== msg.content) {
            msg.content = next;
            changed = true;
        }
    }
    if (settings.store.highlightEmbeds && Array.isArray(msg?.embeds)) {
        for (const embed of msg.embeds) {
            if (typeof embed?.description === "string" && HTTP_RE.test(embed.description)) {
                const next = highlightText(embed.description, rules);
                if (next !== embed.description) {
                    embed.description = next;
                    changed = true;
                }
            }
            if (Array.isArray(embed?.fields)) {
                for (const field of embed.fields) {
                    if (typeof field?.value === "string" && HTTP_RE.test(field.value)) {
                        const next = highlightText(field.value, rules);
                        if (next !== field.value) {
                            field.value = next;
                            changed = true;
                        }
                    }
                }
            }
        }
    }
    if (changed) return msg;
}

const settings = definePluginSettings({
    patterns: {
        type: OptionType.COMPONENT,
        default: [] as PatternEntry[],
        description: "URL patterns to highlight using glob patterns.",
        render: (): Equicord.UiNode => {
            const list = loadPatterns();
            return {
                type: "card",
                gap: 8,
                padding: 10,
                bordered: true,
                children: [
                    { type: "heading", title: "URL Patterns" },
                    {
                        type: "row",
                        gap: 8,
                        children: [
                            { type: "input", id: "uh-pat", value: draftPattern, placeholder: "*.example.com", action: "draftPattern" },
                            { type: "color", id: "uh-col", value: draftColor, placeholder: DEFAULT_COLOR, action: "draftColor" },
                            { type: "button", id: "uh-add", label: "Add New", icon: "icons/PlusSmall.svg", variant: "primary", size: "small", action: "add" },
                        ],
                    },
                    ...list.map((entry, idx): Equicord.UiNode => ({
                        type: "row",
                        gap: 8,
                        justify: "between",
                        children: [
                            { type: "text", text: `${entry.pattern} (${entry.color})`, size: 13 },
                            { type: "button", id: `uh-del-${idx}`, label: "Remove", icon: "icons/Trash.svg", variant: "danger_secondary", size: "small", action: `delete:${idx}` },
                        ],
                    })),
                ],
            };
        },
        onAction: (action, value) => {
            if (action === "draftPattern") draftPattern = (value ?? "").trim();
            else if (action === "draftColor") draftColor = (value ?? "").trim() || DEFAULT_COLOR;
            else if (action === "add" && draftPattern) {
                const color = /^#[0-9a-fA-F]{6}$/.test(draftColor) ? draftColor : DEFAULT_COLOR;
                settings.store.patterns = [...loadPatterns(), { pattern: draftPattern, color }];
                draftPattern = "";
                draftColor = DEFAULT_COLOR;
            } else if (action.startsWith("delete:")) {
                const idx = Number(action.slice("delete:".length));
                if (Number.isInteger(idx) && idx >= 0) {
                    const list = loadPatterns();
                    list.splice(idx, 1);
                    settings.store.patterns = list;
                }
            }
        },
    },
    boldUrls: {
        type: OptionType.BOOLEAN,
        description: "Make highlighted URLs bold.",
        default: false,
    },
    highlightEmbeds: {
        type: OptionType.BOOLEAN,
        description: "Also highlight URLs in embed content.",
        default: false,
    },
});

definePlugin({
    name: "UrlHighlighter",
    description: "Highlights URLs in messages that match your patterns.",
    authors: [Devs.prism],
    tags: ["Appearance", "Customisation"],
    settings,

    start() {
        const saved = Storage.get<PatternEntry[]>(STORAGE_KEY, []);
        if (saved.length && !settings.store.patterns.length) {
            settings.store.patterns = saved;
            Storage.delete(STORAGE_KEY);
        }
    },

    stop() {
        draftPattern = "";
        draftColor = DEFAULT_COLOR;
    },

    gatewayBefore: {
        MESSAGE_CREATE: processMessage,
        MESSAGE_UPDATE: processMessage,
    },
});
