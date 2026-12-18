import { Devs } from "@utils/constants";
import definePlugin from "@utils/types";

// Matches fenced code blocks, single/double-backtick inline code spans, or markdown masked links
// `[label](url)` / `[label](<url>)` (supporting one level of balanced parentheses in URLs such as Wikipedia articles).
const TOKEN_RE = /```[\s\S]*?```|``[^`\n]+``|`[^`\n]+`|\[([^\]]+)\]\((<?)(https?:\/\/(?:[^)\s>(]|\([^)\s>]*\))+)(>?)\)/g;

function unmaskRedundantLinks(content: string): string {
    return content.replace(
        TOKEN_RE,
        (full, label: string | undefined, openAngle: string | undefined, url: string | undefined, closeAngle: string | undefined) => {
            if (label === undefined || url === undefined) return full;
            const trimmed = label.trim().replace(/^<|>$/g, "");
            if (trimmed === url || /^(?:https?:\/\/|www\.)/i.test(trimmed)) {
                return openAngle === "<" && closeAngle === ">" ? `<${url}>` : url;
            }
            return full;
        },
    );
}

definePlugin({
    name: "NoMaskedUrlPaste",
    description: "Pasting a link while having text selected will not paste as masked URL",
    authors: [Devs.CatNoir],
    isVencord: true,
    tags: ["Chat", "Utility"],

    onBeforeMessageSend(_channelId, message) {
        if (typeof message.content === "string" && message.content.includes("](")) {
            message.content = unmaskRedundantLinks(message.content);
        }
    },

    onBeforeMessageEdit(_channelId, _messageId, message) {
        if (typeof message.content === "string" && message.content.includes("](")) {
            message.content = unmaskRedundantLinks(message.content);
        }
    },
});
