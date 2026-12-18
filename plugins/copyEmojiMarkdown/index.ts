import { addContextMenuItem } from "@api/ContextMenu";
import { definePluginSettings } from "@api/Settings";
import { GuildStore, MessageStore } from "@api/Stores";
import { copyToClipboard } from "@utils/clipboard";
import { Devs } from "@utils/constants";
import { showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const settings = definePluginSettings({
    copyUnicode: {
        type: OptionType.BOOLEAN,
        description: "Copy the raw unicode character instead of :name: for default emojis (👽)",
        default: true,
    },
});

const CUSTOM_EMOJI_RE = /<(a?):([^:]+):(\d+)>/g;
const CDN_EMOJI_RE = /https?:\/\/cdn\.discordapp\.com\/emojis\/(\d+)\.(png|webp|gif)(?:\?([^\s]+))?/i;

const UNICODE_EMOJI_RE = /\p{Extended_Pictographic}/u;

const SHORTCODE_TO_UNICODE: Record<string, string> = {
    alien: "👽",
    skull: "💀",
    fire: "🔥",
    heart: "❤️",
    thumbsup: "👍",
    "+1": "👍",
    thumbsdown: "👎",
    "-1": "👎",
    joy: "😂",
    sob: "😭",
    sparkles: "✨",
    tada: "🎉",
    eyes: "👀",
    100: "💯",
    thinking: "🤔",
    wave: "👋",
    clap: "👏",
    check: "✅",
    white_check_mark: "✅",
    x: "❌",
    warning: "⚠️",
    rocket: "🚀",
    star: "⭐",
};

const UNICODE_TO_SHORTCODE: Record<string, string> = Object.fromEntries(
    Object.entries(SHORTCODE_TO_UNICODE)
        .filter(([k]) => !k.startsWith("+") && !k.startsWith("-"))
        .map(([k, v]) => [v, k]),
);

function formatEmojiMarkdown(name: string, id?: string, animated?: boolean): string {
    const cleanName = name.replace(/~\d+$/, "");
    if (!id) {
        const isAsciiShortcode = /^[a-z0-9_+-]+$/i.test(cleanName);
        if (settings.store.copyUnicode) {
            if (!isAsciiShortcode) return cleanName;
            return SHORTCODE_TO_UNICODE[cleanName.toLowerCase()] ?? `:${cleanName}:`;
        }
        if (!isAsciiShortcode && UNICODE_TO_SHORTCODE[cleanName]) {
            return `:${UNICODE_TO_SHORTCODE[cleanName]}:`;
        }
        return `:${cleanName}:`;
    }
    return `<${animated ? "a" : ""}:${cleanName}:${id}>`;
}

function findGuildEmoji(query: string): { name: string; id: string; animated: boolean; } | null {
    const needle = query.replace(/^:|:$/g, "").toLowerCase();
    for (const guild of GuildStore.getGuilds()) {
        const emojis: any[] = Array.isArray(guild?.emojis) ? guild.emojis : [];
        for (const e of emojis) {
            if (!e?.id || !e?.name) continue;
            if (String(e.name).toLowerCase() === needle || String(e.id) === needle) {
                return { name: String(e.name), id: String(e.id), animated: Boolean(e.animated) };
            }
        }
    }
    return null;
}

function extractEmojiMarkdown(input: string): string | undefined {
    const trimmed = input.trim();
    if (!trimmed) return undefined;

    const customMatches = [...trimmed.matchAll(CUSTOM_EMOJI_RE)];
    if (customMatches.length > 0) {
        return customMatches
            .map(m => formatEmojiMarkdown(m[2], m[3], m[1] === "a"))
            .join(" ");
    }

    const cdnMatch = CDN_EMOJI_RE.exec(trimmed);
    if (cdnMatch) {
        const id = cdnMatch[1];
        const ext = cdnMatch[2].toLowerCase();
        const query = cdnMatch[3] ?? "";
        const params = new URLSearchParams(query);
        const animated = ext === "gif" || params.get("animated") === "true";
        const guildEmoji = findGuildEmoji(id);
        return formatEmojiMarkdown(guildEmoji?.name ?? "emoji", id, animated || Boolean(guildEmoji?.animated));
    }

    const guildEmoji = findGuildEmoji(trimmed);
    if (guildEmoji) {
        return formatEmojiMarkdown(guildEmoji.name, guildEmoji.id, guildEmoji.animated);
    }

    if (UNICODE_EMOJI_RE.test(trimmed)) {
        const match = trimmed.match(/\p{Extended_Pictographic}(?:\uFE0F|\u200D\p{Extended_Pictographic})*/gu);
        if (match?.length) {
            return match.map(ch => formatEmojiMarkdown(ch)).join(" ");
        }
    }

    return undefined;
}

const cleanups: (() => void)[] = [];

function extractReactionEmoji(message: Record<string, any> | undefined): string | undefined {
    const reactions: any[] = Array.isArray(message?.reactions) ? message.reactions : [];
    for (const r of reactions) {
        const e = r?.emoji;
        if (e?.name) {
            return formatEmojiMarkdown(String(e.name), e.id ? String(e.id) : undefined, Boolean(e.animated));
        }
    }
    return undefined;
}

function copySelectedEmoji(event: Equicord.UiClickEvent) {
    const message = event.channelId && event.messageId
        ? MessageStore.getMessage(event.channelId, event.messageId)
        : undefined;
    const raw = event.value?.trim() || String(message?.content ?? "").trim();
    const formatted = extractEmojiMarkdown(raw) ?? extractReactionEmoji(message);
    if (!formatted) {
        showToast?.("Select a custom emoji or a message containing one.", "info");
        return;
    }
    if (copyToClipboard?.(formatted)) {
        showToast?.("Success! Copied emoji markdown.", "success");
    }
}

definePlugin({
    name: "CopyEmojiMarkdown",
    description: "Allows you to copy emojis as formatted string (<:blobcatcozy:1026533070955872337>)",
    tags: ["Emotes", "Utility"],
    authors: [Devs.HappyEnderman, Devs.Vishnya],
    isVencord: true,
    settings,

    start() {
        cleanups.push(addContextMenuItem("expression-picker", {
            icon: "icons/Copy.svg",
            id: "vc-copy-emoji-markdown",
            label: "Copy Emoji Markdown",
            onClick: copySelectedEmoji,
        }));
    },

    stop() {
        while (cleanups.length) cleanups.pop()?.();
    },
});
