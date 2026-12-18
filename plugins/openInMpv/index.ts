import { addContextMenuItem } from "@api/ContextMenu";
import { definePluginSettings } from "@api/Settings";
import { EquicordDevs } from "@utils/constants";
import { openExternal, showToast, spawnMpv } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";
import { getContextMessage } from "../viewRaw/messageContext";

const settings = definePluginSettings({
    openOnClick: {
        type: OptionType.BOOLEAN,
        description: "Open videos in mpv when clicked. Hold Alt, Shift, Ctrl or Meta to play them inline.",
        default: false,
    },
});

const cleanups: (() => void)[] = [];

const DISCORD_MEDIA_HOSTS = new Set([
    "cdn.discordapp.com",
    "media.discordapp.net",
    "images-ext-1.discordapp.net",
    "images-ext-2.discordapp.net",
]);

const MEDIA_EXTENSION = /\.(?:mp4|m4v|webm|mov|mkv|ogv|avi|gifv|ogg|mp3|wav)$/i;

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

function base64Url(value: string): string {
    let binary = "";
    for (const byte of new TextEncoder().encode(value)) binary += String.fromCharCode(byte);
    return btoa(binary).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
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
        const isTypedMedia = /^(video|audio)\//.test(attachment.content_type ?? "");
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

function launchInMpv(url: string): boolean {
    try {
        if (spawnMpv?.(url)) return true;
    } catch {
        // Fall through to mpv-handler:// URL scheme.
    }
    if (!openExternal) {
        showToast?.("Failed to open mpv: neither mpv nor external URL launching is available.", "critical");
        return false;
    }
    openExternal(`mpv-handler://play/${base64Url(url)}`);
    return true;
}

async function openMediaInMpv(event: Equicord.UiClickEvent) {
    const message = await getContextMessage(event);
    const direct = isMediaUrl(event.value) ? discordMediaUrl(event.value) : undefined;
    const url = direct ?? extractMediaFromMessage(message);
    if (!url) {
        showToast?.("Select a Discord video or audio attachment.", "warning");
        return;
    }
    launchInMpv(url);
}

definePlugin({
    name: "OpenInMpv",
    description: "Opens video attachments and embeds in mpv.",
    tags: ["Media"],
    authors: [EquicordDevs.greyxp1],
    settings,

    start() {
        cleanups.push(
            addContextMenuItem("message", {
                icon: "icons/Play.svg",
                id: "vc-open-in-mpv",
                label: "Open in mpv",
                onClick: event => void openMediaInMpv(event),
            }),
            addContextMenuItem("image-context", {
                icon: "icons/Play.svg",
                id: "vc-open-media-mpv",
                label: "Open in mpv",
                onClick: event => void openMediaInMpv(event),
            }),
        );
    },

    stop() {
        while (cleanups.length) cleanups.pop()?.();
    },
});
