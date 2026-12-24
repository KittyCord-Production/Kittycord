import * as DataStore from "@api/DataStore";
import { definePluginSettings } from "@api/Settings";
import { EquicordDevs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

const WORDS_KEY = "ContentWarning_words";
const LEGACY_WORDS_KEY = "ContentWarning_flaggedWords";

let flaggedWords: string[] = [];
let started = false;

function persistWords(): void {
    void DataStore.set(WORDS_KEY, flaggedWords);
}

const settings = definePluginSettings({
    flagged: {
        type: OptionType.COMPONENT,
        render(): Equicord.UiNode {
            const rows: Equicord.UiNode[] = [...flaggedWords, ""].map((word, idx) => {
                const children: Equicord.UiNode[] = [
                    { type: "input", id: `cw-word-${idx}`, value: word, placeholder: "Word", action: `word:${idx}` },
                ];
                if (idx < flaggedWords.length) {
                    children.push({
                        type: "button",
                        id: `cw-del-${idx}`,
                        label: "Remove",
                        icon: "icons/Trash.svg",
                        variant: "danger_secondary",
                        size: "small",
                        action: `remove:${idx}`,
                    });
                }
                return { type: "row", gap: 6, children };
            });
            return {
                type: "stack",
                gap: 8,
                children: [{ type: "heading", title: "Flagged Words" }, ...rows],
            };
        },
        onAction(action: string, value?: string) {
            const [kind, index] = action.split(":");
            const idx = Number(index);
            if (!Number.isInteger(idx) || idx < 0 || idx > flaggedWords.length) return;
            if (kind === "word" && typeof value === "string") flaggedWords[idx] = value;
            else if (kind === "remove") flaggedWords.splice(idx, 1);
            else return;
            persistWords();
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
    return flaggedWords.some(w => w.length > 0 && text.includes(w));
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
        const saved = await DataStore.get<string[]>(WORDS_KEY);
        const legacy = !saved ? await DataStore.get<string[]>(LEGACY_WORDS_KEY) : undefined;
        if (!started) return;
        const source = Array.isArray(saved) ? saved : Array.isArray(legacy) ? legacy : [];
        const loaded = source.filter((x): x is string => typeof x === "string" && x.trim().length > 0);
        for (const word of loaded) {
            if (!flaggedWords.some(w => w === word)) {
                flaggedWords.push(word);
            }
        }
        if (!saved && legacy) persistWords();
    },

    stop() {
        started = false;
        flaggedWords = [];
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
