import { definePluginSettings } from "@api/Settings";
import { Devs, EquicordDevs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

const settings = definePluginSettings({
    quickDisable: {
        type: OptionType.BOOLEAN,
        description: "Quick disable. Turns off message modifying without requiring a client reload.",
        default: false,
    },
    blockedWords: {
        type: OptionType.STRING,
        description: "Words that will not be capitalized (comma separated).",
        default: "",
    },
    fixApostrophes: {
        type: OptionType.BOOLEAN,
        description: "Ensure contractions contain apostrophes.",
        default: true,
    },
    expandContractions: {
        type: OptionType.BOOLEAN,
        description: "Expand contractions.",
        default: false,
    },
    fixCapitalization: {
        type: OptionType.BOOLEAN,
        description: "Capitalize sentences.",
        default: false,
    },
    fixPunctuation: {
        type: OptionType.BOOLEAN,
        description: "Punctate sentences.",
        default: false,
    },
    fixPunctuationFrequency: {
        type: OptionType.SLIDER,
        description: "Percent period frequency (this majorly annoys some people).",
        markers: [0, 10, 20, 30, 40, 50, 60, 70, 80, 90, 100],
        stickToMarkers: false,
        default: 100,
    },
});

const contractions: Record<string, string> = {
    "wasn't": "was not",
    "can't": "cannot",
    "don't": "do not",
    "won't": "will not",
    "isn't": "is not",
    "aren't": "are not",
    "haven't": "have not",
    "hasn't": "has not",
    "hadn't": "had not",
    "doesn't": "does not",
    "didn't": "did not",
    "shouldn't": "should not",
    "wouldn't": "would not",
    "couldn't": "could not",
    "that's": "that is",
    "what's": "what is",
    "there's": "there is",
    "how's": "how is",
    "where's": "where is",
    "when's": "when is",
    "who's": "who is",
    "why's": "why is",
    "you'll": "you will",
    "i'll": "I will",
    "they'll": "they will",
    "it'll": "it will",
    "i'm": "I am",
    "you're": "you are",
    "they're": "they are",
    "he's": "he is",
    "she's": "she is",
    "i've": "I have",
    "you've": "you have",
    "we've": "we have",
    "they've": "they have",
    "you'd": "you would",
    "he'd": "he would",
    "she'd": "she would",
    "it'd": "it would",
    "we'd": "we would",
    "they'd": "they would",
    "y'all": "you all",
    "here's": "here is",
};
const missing: Record<string, string> = Object.fromEntries(Object.keys(contractions).map(word => [word.replace(/'/g, ""), word]));
const missingWords = new RegExp(`\\b(${Object.keys(missing).join("|")})\\b`, "gi");
const contracted = new RegExp(`\\b(${Object.keys(contractions).join("|")})\\b`, "gi");

function matchCase(text: string, like: string) {
    const caps = Array.from(like.replace(/[^a-zA-Z]/g, ""), char => char === char.toUpperCase());
    let i = 0;
    return text.replace(/[a-zA-Z]/g, char => caps[Math.min(i++, caps.length - 1)] ? char.toUpperCase() : char.toLowerCase());
}

definePlugin({
    name: "PolishWording",
    description: "Tweaks your messages to make them look nicer and have better grammar. See settings",
    authors: [Devs.Samwich, EquicordDevs.WKoA],
    tags: ["Chat"],
    settings,
    onBeforeMessageSend(_, message) {
        if (message.content.trim().startsWith("/")) return;
        const store = settings.store;
        if (store.quickDisable) return;

        const blocks: string[] = [];
        let text = message.content.replace(/```[\s\S]*?```|`[\s\S]*?`/g, block => `__CODE_BLOCK_${blocks.push(block) - 1}__`);

        if (store.fixApostrophes || store.expandContractions) {
            text = text.replace(missingWords, word => {
                const lower = word.toLowerCase();
                return Object.prototype.hasOwnProperty.call(missing, lower) ? matchCase(missing[lower], word) : word;
            });
        }
        if (store.fixCapitalization) {
            const blocked = (store.blockedWords || "").split(/,\s?/).filter(Boolean).map(word => word.toLowerCase());
            text = text
                .split(/((?<!\w\.\w.)(?<!\b[A-Z][a-z]\.)(?<![A-Z]\.)(?<!\.)(?<=[.?!])\s+|\n+)/)
                .map((part, i) => i % 2 || part.startsWith("http") || blocked.includes(part.match(/^\s*([\w'-]+)/)?.[1].toLowerCase() ?? "")
                    ? part
                    : part.replace(/^(\s*)(\S)/, (_, space, char) => space + char.toUpperCase()))
                .join("")
                .replace(/\bi\b(?!\s+is\b)(?=['\s]|$)/g, "I");
        }
        if (store.fixPunctuation && Math.random() * 100 < store.fixPunctuationFrequency) {
            const lines = text.split("\n");
            text = lines.flatMap((line, i) => {
                const trimmed = line.trimEnd();
                if (!trimmed) return i < lines.length - 1 ? [""] : [];
                return [/[A-Za-z0-9]$/.test(trimmed) && !/https?:\/\/\S+$|www\.\S+$/.test(trimmed) ? trimmed + "." : trimmed];
            }).join("\n");
        }
        if (store.expandContractions) {
            text = text.replace(contracted, word => {
                const lower = word.toLowerCase();
                return Object.prototype.hasOwnProperty.call(contractions, lower) ? matchCase(contractions[lower], word) : word;
            });
        }

        message.content = text.replace(/__CODE_BLOCK_(\d+)__/g, (_, i) => blocks[Number(i)]);
    },
});
