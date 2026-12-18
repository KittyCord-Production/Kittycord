import * as DataStore from "@api/DataStore";
import { definePluginSettings } from "@api/Settings";
import { registerStyle } from "@api/Styles";
import { EquicordDevs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

const WORDS_KEY = "ContentWarning_words";
const LEGACY_WORDS_KEY = "ContentWarning_flaggedWords";
const CONTENT_WARNING_CSS = `
.vc-content-warning-container {
    filter: blur(5px) brightness(30%);
    transition: filter 0.2s ease-in-out;
    cursor: pointer;
}
.vc-content-warning-enter {
    filter: none;
}
.vc-content-warning-leave {
    filter: blur(5px) brightness(30%);
}
`.trim();

let flaggedWords: string[] = [];
let draftWord = "";
let removeStyle: (() => void) | null = null;
let started = false;

function persistWords(): void {
    void DataStore.set(WORDS_KEY, flaggedWords);
}

const settings = definePluginSettings({
    flagged: {
        type: OptionType.COMPONENT,
        description: "Configure trigger words to blur/spoiler automatically",
        render(): Equicord.UiNode {
            const rows: Equicord.UiNode[] = flaggedWords.map((word, idx) => ({
                type: "row",
                gap: 6,
                justify: "between",
                children: [
                    { type: "text", text: word },
                    {
                        type: "button",
                        id: `cw-del-${idx}`,
                        label: "Remove",
                        icon: "icons/Trash.svg",
                        variant: "danger_secondary",
                        size: "small",
                        action: `remove:${idx}`,
                    },
                ],
            }));

            return {
                type: "stack",
                gap: 8,
                children: [
                    { type: "heading", title: "Flagged Words", description: "Messages matching these words will be hidden until revealed." },
                    ...rows,
                    {
                        type: "row",
                        gap: 6,
                        children: [
                            {
                                type: "input",
                                id: "cw-new-word",
                                value: draftWord,
                                placeholder: "Add word (or comma-separated list)...",
                                action: "draft",
                            },
                            {
                                type: "button",
                                id: "cw-add-word",
                                label: "Add",
                                icon: "icons/PlusSmall.svg",
                                variant: "primary",
                                size: "small",
                                action: "add",
                            },
                        ],
                    },
                ],
            };
        },
        onAction(action: string, value?: string) {
            if (action === "draft" && typeof value === "string") {
                draftWord = value;
                return;
            }
            if (action === "add") {
                const items = draftWord.split(",").map(s => s.trim()).filter(Boolean);
                for (const item of items) {
                    if (!flaggedWords.some(w => w.toLowerCase() === item.toLowerCase())) {
                        flaggedWords.push(item);
                    }
                }
                draftWord = "";
                persistWords();
                return;
            }
            if (action.startsWith("remove:")) {
                const idx = Number(action.slice(7));
                if (Number.isInteger(idx) && idx >= 0 && idx < flaggedWords.length) {
                    flaggedWords = flaggedWords.filter((_, i) => i !== idx);
                    persistWords();
                }
            }
        },
    },
    onClick: {
        type: OptionType.BOOLEAN,
        description: "Only show trigger content on click instead of hover",
        default: false,
    },
});

function hasTriggerWord(text: string): boolean {
    if (!text || flaggedWords.length === 0) return false;
    const lower = text.toLowerCase();
    return flaggedWords.some(w => w.length > 0 && lower.includes(w.toLowerCase()));
}

function maskTriggeredMessage(data: Record<string, any>) {
    if (typeof data?.content !== "string" || !data.content) return;
    if (data.content.startsWith("||") && data.content.endsWith("||")) return;
    if (hasTriggerWord(data.content)) {
        const escaped = data.content.replace(/\|\|/g, "\\|\\|");
        return { ...data, content: `||${escaped}||` };
    }
}

definePlugin({
    name: "ContentWarning",
    description: "Allows you to specify certain trigger words that will be blurred by default. Hovering/Clicking on the blurred content will reveal it.",
    tags: ["Appearance", "Utility"],
    authors: [EquicordDevs.camila314],
    settings,

    async start() {
        started = true;
        removeStyle = registerStyle("content-warning", CONTENT_WARNING_CSS);
        const saved = await DataStore.get<string[]>(WORDS_KEY);
        const legacy = !saved ? await DataStore.get<string[]>(LEGACY_WORDS_KEY) : undefined;
        if (!started) return;
        const source = Array.isArray(saved) ? saved : Array.isArray(legacy) ? legacy : [];
        const loaded = source.filter((x): x is string => typeof x === "string" && x.trim().length > 0);
        for (const word of loaded) {
            if (!flaggedWords.some(w => w.toLowerCase() === word.toLowerCase())) {
                flaggedWords.push(word);
            }
        }
        if (!saved && legacy) persistWords();
    },

    stop() {
        started = false;
        removeStyle?.();
        removeStyle = null;
        flaggedWords = [];
        draftWord = "";
    },

    gatewayBefore: {
        MESSAGE_CREATE(data: Record<string, any>) {
            return maskTriggeredMessage(data);
        },
        MESSAGE_UPDATE(data: Record<string, any>) {
            return maskTriggeredMessage(data);
        },
    },
});
