import { findGroupChildrenByChildId, NavContextMenuPatchCallback } from "@api/ContextMenu";
import { definePluginSettings } from "@api/Settings";
import { MessageStore } from "@api/Stores";
import { EquicordDevs } from "@utils/constants";
import { showToast, spawnMpv } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const settings = definePluginSettings({
    openOnClick: {
        type: OptionType.BOOLEAN,
        description: "Open videos in mpv when clicked. Hold Alt, Shift, Ctrl or Meta to play them inline.",
        default: false,
    },
});

const DISCORD_MEDIA_HOSTS = new Set([
    "cdn.discordapp.com",
    "media.discordapp.net",
    "images-ext-1.discordapp.net",
    "images-ext-2.discordapp.net",
]);

const MEDIA_EXTENSION = /\.(?:mp4|m4v|webm|mov|mkv|ogv|avi)$/i;

function discordMediaUrl(value: unknown): string | undefined {
    if (typeof value !== "string") return;
    try {
        const url = new URL(value);
        if (url.protocol === "https:" && !url.username && !url.password && !url.port && DISCORD_MEDIA_HOSTS.has(url.hostname)) {
            return url.href;
        }
    } catch {
        return;
    }
}

function isMediaUrl(value: unknown): boolean {
    const href = discordMediaUrl(value);
    if (!href) return false;
    return MEDIA_EXTENSION.test(new URL(href).pathname);
}

function extractMediaFromMessage(message: Record<string, any> | undefined): string | undefined {
    if (!message) return;
    const attachments: Record<string, any>[] = Array.isArray(message.attachments) ? message.attachments : [];
    for (const attachment of attachments) {
        const isTypedMedia = /^video\//.test(attachment.content_type ?? "");
        if (isTypedMedia || isMediaUrl(attachment.url) || isMediaUrl(attachment.proxy_url)) {
            const url = discordMediaUrl(attachment.url) ?? discordMediaUrl(attachment.proxy_url);
            if (url) return url;
        }
    }
    for (const embed of message.embeds ?? []) {
        const url = discordMediaUrl(embed.video?.proxy_url) ?? discordMediaUrl(embed.video?.url);
        if (url) return url;
    }
}

function launchInMpv(url: string): void {
    try {
        if (!spawnMpv?.(url)) showToast?.("Failed to open mpv: Could not start mpv.", "critical");
    } catch (error) {
        showToast?.(`Failed to open mpv: ${error}`, "critical");
    }
}

function contextMenuPatch(groupId: string): NavContextMenuPatchCallback {
    return (children, { channelId, messageId }) => {
        if (!channelId || !messageId) return;
        const url = extractMediaFromMessage(MessageStore.getMessage(channelId, messageId));
        if (!url) return;
        (findGroupChildrenByChildId(groupId, children) ?? children).push({
            id: "open-in-mpv",
            label: "Open in mpv",
            onClick: () => launchInMpv(url),
        });
    };
}

definePlugin({
    name: "OpenInMpv",
    description: "Opens video attachments and embeds in mpv.",
    tags: ["Media"],
    authors: [EquicordDevs.greyxp1],
    settings,

    contextMenus: {
        "message": contextMenuPatch("copy-link"),
        "image-context": contextMenuPatch("copy-native-link"),
    },
});
