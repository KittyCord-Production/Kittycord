import { MessageStore } from "@api/Stores";
import { Devs } from "@utils/constants";
import definePlugin from "@utils/types";

const SIMPLE_EMBED_TYPES = new Set(["image", "gifv", "video"]);
const SINGLE_URL_RE = /^https?:\/\/\S+$/i;
const IMAGE_URL_RE = /^https?:\/\/\S+\.(?:png|jpe?g|gif|webp|avif)(?:\?\S*)?$/i;

function keepImageLinkVisible(msg: Record<string, any>, allowCachedContent: boolean) {
    if (!msg || typeof msg !== "object") return;
    if (!Array.isArray(msg.embeds) || msg.embeds.length === 0) return;

    let content = typeof msg.content === "string" ? msg.content : undefined;
    if (content === undefined && allowCachedContent && msg.channel_id && msg.id) {
        const cached = MessageStore.getMessage(String(msg.channel_id), String(msg.id));
        if (typeof cached?.content === "string") content = cached.content;
    }
    if (typeof content !== "string" || content.endsWith("\u200b")) return;

    const trimmed = content.trim();
    const tokens = trimmed ? trimmed.split(/\s+/) : [];
    const onlyLinks = tokens.length > 0 && tokens.every(tok => SINGLE_URL_RE.test(tok));
    const hasInlineEmbed = msg.embeds.some((e: any) => SIMPLE_EMBED_TYPES.has(String(e?.type ?? "")));
    if (!IMAGE_URL_RE.test(trimmed) && !(hasInlineEmbed && onlyLinks)) return;

    // Discord hides message text when content equals the sole inline media embed URL;
    // appending a zero-width space keeps the link visibly rendered above the embed.
    msg.content = `${content}\u200b`;
    return msg;
}

definePlugin({
    name: "ImageLink",
    description: "Never hide image links in messages, even if it's the only content",
    authors: [Devs.Kyuuhachi, Devs.Sqaaakoi],
    isVencord: true,
    tags: ["Media", "Appearance"],

    gatewayBefore: {
        MESSAGE_CREATE(msg: Record<string, any>) {
            return keepImageLinkVisible(msg, false);
        },
        MESSAGE_UPDATE(msg: Record<string, any>) {
            return keepImageLinkVisible(msg, true);
        },
    },
});
