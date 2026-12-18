import { addMessageAccessoryButton, updateMessageAccessoryButton } from "@api/MessageAccessories";
import { definePluginSettings } from "@api/Settings";
import { Devs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

const MAX_ACCESSORIES = 100;
const YOUTUBE_EMBED_RE = /^https:\/\/www\.youtube\.com\/embed\/([\w-]{11})(?:[?#]|$)/i;

const descriptionAccessories = new Map<string, { description: string; expanded: boolean; remove: () => void; }>();

function clearDescriptionAccessories(): void {
    for (const entry of descriptionAccessories.values()) {
        entry.remove();
    }
    descriptionAccessories.clear();
}

const settings = definePluginSettings({
    fixBlockedEmbeds: {
        type: OptionType.BOOLEAN,
        description: "Restore videos blocked from displaying in Discord, for example by UMG",
        default: true,
        restartNeeded: true,
    },
    blockAds: {
        type: OptionType.BOOLEAN,
        description: "Blocks ads in YouTube embeds and WatchTogether. Video may take some seconds to load, due to YouTube's anti-ad measures",
        default: true,
    },
    youtubeDescription: {
        type: OptionType.BOOLEAN,
        description: "Adds descriptions to youtube video embeds",
        default: false,
        restartNeeded: true,
        onChange(enabled) {
            if (!enabled) clearDescriptionAccessories();
        },
    },
});

function extractVideoInfo(input: unknown): { id: string; watchUrl: string; nocookieUrl: string; } | undefined {
    if (typeof input !== "string") return;
    const cleaned = input.trim().replace(/^<+/, "").replace(/[>.,!?;:)'"]+$/, "");
    const url = URL.parse(cleaned);
    if (!url || (url.protocol !== "https:" && url.protocol !== "http:")) return;

    let id: string | undefined;
    if (url.hostname === "youtu.be") {
        id = /^\/([\w-]{11})(?:\/|$)/.exec(url.pathname)?.[1];
    } else if (["youtube.com", "www.youtube.com", "m.youtube.com", "music.youtube.com", "www.youtube-nocookie.com"].includes(url.hostname)) {
        id = url.searchParams.get("v") ?? /^\/(?:embed|shorts|live)\/([\w-]{11})(?:\/|$)/.exec(url.pathname)?.[1];
    }
    if (!id || !/^[\w-]{11}$/.test(id)) return;

    const t = url.searchParams.get("t");
    const suffix = t ? `&t=${encodeURIComponent(t)}` : "";
    return {
        id,
        watchUrl: `https://www.youtube.com/watch?v=${id}${suffix}`,
        nocookieUrl: `https://www.youtube-nocookie.com/embed/${id}`,
    };
}

function toNocookieEmbedUrl(rawUrl: unknown): string | undefined {
    if (typeof rawUrl !== "string" || !YOUTUBE_EMBED_RE.test(rawUrl)) return;
    const parsed = URL.parse(rawUrl);
    if (!parsed || parsed.hostname.toLowerCase() !== "www.youtube.com") return;
    parsed.hostname = "www.youtube-nocookie.com";
    return parsed.toString();
}

function rewriteBlockedEmbeds(msg: Record<string, any>) {
    if (!settings.store.fixBlockedEmbeds || !msg || !Array.isArray(msg.embeds) || msg.embeds.length === 0) return;
    let changed = false;
    const nextEmbeds = msg.embeds.map((embed: Record<string, any>) => {
        if (!embed || typeof embed !== "object") return embed;
        let nextEmbed = embed;
        const videoUrl = toNocookieEmbedUrl(embed.video?.url);
        if (videoUrl && videoUrl !== embed.video.url) {
            nextEmbed = { ...nextEmbed, video: { ...nextEmbed.video, url: videoUrl } };
            changed = true;
        }
        const embedUrl = toNocookieEmbedUrl(embed.url);
        if (embedUrl && embedUrl !== embed.url) {
            nextEmbed = { ...nextEmbed, url: embedUrl };
            changed = true;
        }
        return nextEmbed;
    });
    if (changed) {
        return { ...msg, embeds: nextEmbeds };
    }
}

function formatDescriptionLabel(description: string, expanded: boolean): string {
    if (description.length <= 20 || expanded) return description;
    return `${description.substring(0, 20)}...`;
}

function syncYoutubeDescription(msg: Record<string, any>): void {
    if (!settings.store.youtubeDescription || !msg || typeof msg.id !== "string" || !Array.isArray(msg.embeds)) return;
    const videoEmbed = msg.embeds.find((embed: Record<string, any>) =>
        embed &&
        (embed.type === "video" || extractVideoInfo(embed.url) || extractVideoInfo(embed.video?.url)) &&
        typeof (embed.rawDescription ?? embed.description) === "string" &&
        String(embed.rawDescription ?? embed.description).trim().length > 0,
    );
    if (!videoEmbed) return;

    const description = String(videoEmbed.rawDescription ?? videoEmbed.description);
    const messageId = msg.id;
    const accessoryId = `better-youtube-description-${messageId}`;
    const existing = descriptionAccessories.get(messageId);
    if (existing) {
        existing.description = description;
        updateMessageAccessoryButton(accessoryId, {
            label: formatDescriptionLabel(description, existing.expanded),
            tooltip: description.length > 20 ? "Click to toggle YouTube description" : "YouTube video description",
        }, messageId);
        return;
    }

    if (descriptionAccessories.size >= MAX_ACCESSORIES) {
        const oldestKey = descriptionAccessories.keys().next().value;
        if (oldestKey !== undefined) {
            descriptionAccessories.get(oldestKey)?.remove();
            descriptionAccessories.delete(oldestKey);
        }
    }

    const entry = {
        description,
        expanded: false,
        remove: () => {},
    };
    entry.remove = addMessageAccessoryButton(accessoryId, {
        icon: "icons/YoutubeNeutral.svg",
        label: formatDescriptionLabel(description, false),
        tooltip: description.length > 20 ? "Click to toggle YouTube description" : "YouTube video description",
        color: "muted",
        onClick() {
            if (entry.description.length <= 20) return;
            entry.expanded = !entry.expanded;
            updateMessageAccessoryButton(accessoryId, {
                label: formatDescriptionLabel(entry.description, entry.expanded),
                color: entry.expanded ? "default" : "muted",
            }, messageId);
        },
    }, messageId);
    descriptionAccessories.set(messageId, entry);
}

definePlugin({
    name: "BetterYouTubeEmbeds",
    description: "Block ads & bypass UMG blocks",
    tags: ["Media", "Utility"],
    authors: [Devs.coolelectronics, Devs.ImLvna, Devs.Ven, Devs.arHSM],
    isVencord: true,
    isModified: true,
    settings,

    stop() {
        clearDescriptionAccessories();
    },

    gatewayBefore: {
        MESSAGE_CREATE(data: Record<string, any>) {
            return rewriteBlockedEmbeds(data);
        },
        MESSAGE_UPDATE(data: Record<string, any>) {
            return rewriteBlockedEmbeds(data);
        },
    },

    gateway: {
        MESSAGE_CREATE(data: Record<string, any>) {
            syncYoutubeDescription(data);
        },
        MESSAGE_UPDATE(data: Record<string, any>) {
            syncYoutubeDescription(data);
        },
        MESSAGE_DELETE(data: { id?: string; }) {
            if (typeof data?.id === "string") {
                const entry = descriptionAccessories.get(data.id);
                if (entry) {
                    entry.remove();
                    descriptionAccessories.delete(data.id);
                }
            }
        },
    },
});
