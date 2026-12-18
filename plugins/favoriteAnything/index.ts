import { addContextMenuItem } from "@api/ContextMenu";
import * as DataStore from "@api/DataStore";
import { addExpressionPickerButton, updateExpressionPickerButton } from "@api/ExpressionPicker";
import { RestAPI } from "@api/RestAPI";
import { definePluginSettings } from "@api/Settings";
import { ChannelStore, PermissionStore } from "@api/Stores";
import { Devs, PermissionsBits } from "@utils/constants";
import { showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";
import { getContextMessage } from "../viewRaw/messageContext";

const STORE_KEY = "FavoriteAnything_items";
const PICKER_ID = "favourite-anything";
const EXPIRY_THRESHOLD_MS = 60 * 60 * 1000;
const DISCORD_CDN_HOSTS = new Set([
    "cdn.discordapp.com",
    "media.discordapp.net",
    "images-ext-1.discordapp.net",
    "images-ext-2.discordapp.net",
]);

function isExpiringDiscordUrl(rawUrl: string): boolean {
    const parsed = URL.parse(rawUrl);
    if (!parsed || !DISCORD_CDN_HOSTS.has(parsed.hostname) || !/^\/(?:ephemeral-)?attachments\//.test(parsed.pathname)) return false;
    const ex = parsed.searchParams.get("ex");
    if (!ex) return true;
    const expiryMs = parseInt(ex, 16) * 1000;
    return Number.isNaN(expiryMs) || expiryMs - EXPIRY_THRESHOLD_MS < Date.now();
}

async function refreshDiscordUrls(urls: string[]): Promise<Map<string, string>> {
    const map = new Map<string, string>();
    const toRefresh = urls.filter(isExpiringDiscordUrl);
    if (!toRefresh.length) return map;
    try {
        const res = await RestAPI.post<{ refreshed_urls?: { original: string; refreshed?: string | null; }[]; }>({
            url: "/attachments/refresh-urls",
            body: { attachment_urls: toRefresh.slice(0, 50) },
        });
        const list = res.body?.refreshed_urls;
        if (Array.isArray(list)) {
            let updated = false;
            for (const entry of list) {
                if (entry?.original && entry?.refreshed) {
                    map.set(entry.original, entry.refreshed);
                    for (const fav of favorites) {
                        if (fav.url === entry.original) {
                            fav.url = entry.refreshed;
                            updated = true;
                        }
                        if (fav.preview === entry.original) {
                            fav.preview = entry.refreshed;
                            updated = true;
                        }
                    }
                }
            }
            if (updated) persistFavorites();
        }
    } catch {
        // Keep original URLs if refresh fails
    }
    return map;
}

interface FavoriteEntry {
    url: string;
    filename: string;
    size?: number;
    contentType?: string;
    kind?: "emoji" | "sticker";
    preview?: string;
    stickerId?: string;
}

let favorites: FavoriteEntry[] = [];
let active = false;
let currentRunId = 0;
const cleanups: (() => void)[] = [];

const settings = definePluginSettings({
    localThumbnails: {
        type: OptionType.BOOLEAN,
        default: false,
        description: "Generate file thumbnails locally instead of using an external service (placeholder.nin0.dev). Not compatible with mobile. Toggling this option will not affect existing favorites.",
    },
});

function filenameFromUrl(url: string): string {
    const parsed = URL.parse(url);
    const segment = parsed?.pathname.split("/").filter(Boolean).pop();
    if (!segment) return url;
    try {
        return decodeURIComponent(segment);
    } catch {
        return segment;
    }
}

function persistFavorites(): void {
    void DataStore.set(STORE_KEY, favorites);
    publishFavorites();
}

function extractEntries(rawMsg: Record<string, any> | undefined): FavoriteEntry[] {
    const msg = rawMsg?.message_snapshots?.[0]?.message ?? rawMsg;
    if (!msg) return [];
    const found: FavoriteEntry[] = [];
    const seen = new Set<string>();
    const add = (url: unknown, filename?: unknown, fields: Partial<FavoriteEntry> = {}) => {
        if (typeof url !== "string" || !url) return;
        const entry: FavoriteEntry = {
            ...fields,
            url,
            filename: typeof filename === "string" && filename ? filename : filenameFromUrl(url),
        };
        const id = entryKey(entry);
        if (seen.has(id)) return;
        seen.add(id);
        found.push(entry);
    };

    for (const a of msg.attachments ?? []) {
        add(a?.url || a?.proxy_url, a?.title || a?.filename, {
            size: typeof a?.size === "number" ? a.size : undefined,
            contentType: typeof a?.content_type === "string" ? a.content_type : undefined,
            preview: typeof a?.placeholder_url === "string" ? a.placeholder_url : undefined,
        });
    }
    for (const e of msg.embeds ?? []) {
        const thumbnail = e?.thumbnail?.proxy_url ?? e?.thumbnail?.url;
        add(e?.image?.url || e?.video?.url || thumbnail, e?.title, { preview: thumbnail });
    }
    for (const sticker of msg.sticker_items ?? msg.stickers ?? []) {
        if (typeof sticker?.id !== "string" || !/^\d+$/.test(sticker.id)) continue;
        const extension = sticker.format_type === 4 ? "gif" : sticker.format_type === 3 ? "json" : "png";
        add(`https://cdn.discordapp.com/stickers/${sticker.id}.${extension}`, sticker.name, {
            kind: "sticker",
            stickerId: sticker.id,
        });
    }
    if (typeof msg.content === "string") {
        for (const match of msg.content.matchAll(/<(a?):([\w]+):(\d+)>/g)) {
            add(match[0], match[2], {
                kind: "emoji",
                preview: `https://cdn.discordapp.com/emojis/${match[3]}.${match[1] ? "gif" : "png"}`,
            });
        }
        const text = msg.content.replace(/<a?:\w+:\d+>/g, "");
        const emoji = /(?:[\p{Regional_Indicator}]{2}|[0-9#*]\uFE0F?\u20E3|\p{Extended_Pictographic}\uFE0F?\p{Emoji_Modifier}?(?:\u200D\p{Extended_Pictographic}\uFE0F?\p{Emoji_Modifier}?)*)/gu;
        for (const match of text.matchAll(emoji)) add(match[0], match[0], { kind: "emoji" });
    }
    const visitComponents = (nodes: any[]) => {
        for (const c of nodes) {
            if (!c || typeof c !== "object") continue;
            // Components V2 File (type 13) / Media Gallery (type 12)
            if (c.file?.url) add(c.file.url, c.name || c.file.filename, { size: c.size, contentType: c.file.content_type });
            if (c.media?.url) add(c.media.url, c.description);
            if (Array.isArray(c.items)) visitComponents(c.items);
            if (Array.isArray(c.components)) visitComponents(c.components);
        }
    };
    if (Array.isArray(msg.components)) visitComponents(msg.components);

    return found;
}

async function toggleMessageFavorites(event: Equicord.UiClickEvent): Promise<void> {
    const msg = await getContextMessage(event);
    const items = extractEntries(msg);
    if (items.length > 0) {
        const ids = new Set(items.map(entryKey));
        const allSaved = [...ids].every(id => favorites.some(f => entryKey(f) === id));
        if (allSaved) {
            favorites = favorites.filter(f => !ids.has(entryKey(f)));
            persistFavorites();
            showToast?.(`Removed ${ids.size} favourite(s).`, "info");
        } else {
            let added = 0;
            for (const item of items) {
                if (!favorites.some(f => entryKey(f) === entryKey(item))) {
                    favorites.push(item);
                    added++;
                }
            }
            persistFavorites();
            showToast?.(`Saved ${added} favourite(s).`, "success");
        }
        return;
    }

    showToast?.("No saveable expressions or media in this message.", "info");
}

function entryKey(entry: FavoriteEntry): string {
    const url = URL.parse(entry.url);
    if (!url || !DISCORD_CDN_HOSTS.has(url.hostname)) return entry.url;
    for (const key of ["ex", "is", "hm"]) url.searchParams.delete(key);
    return url.href;
}

function entryKind(entry: FavoriteEntry): "emoji" | "sticker" | "gif" {
    if (entry.kind) return entry.kind;
    const url = URL.parse(entry.url);
    if (url && DISCORD_CDN_HOSTS.has(url.hostname)) {
        if (url.pathname.startsWith("/emojis/")) return "emoji";
        if (url.pathname.startsWith("/stickers/")) return "sticker";
    }
    return "gif";
}

function previewSource(entry: FavoriteEntry): string | undefined {
    const url = URL.parse(entry.preview ?? entry.url);
    if (!url || url.protocol !== "https:") return;
    if (/\.(?:avif|gif|jpe?g|png|webp)$/i.test(url.pathname)
        || (entry.preview === undefined && entry.contentType?.startsWith("image/"))) return url.href;
}

function publishFavorites(): void {
    updateExpressionPickerButton(PICKER_ID, {
        items: favorites.map(entry => ({
            id: entryKey(entry),
            kind: entryKind(entry),
            label: entry.filename,
            src: previewSource(entry),
            unicode: entryKind(entry) === "emoji" && !entry.preview && !URL.parse(entry.url) ? entry.url : undefined,
            lottieId: entryKind(entry) === "sticker"
                ? URL.parse(entry.url)?.pathname.match(/^\/stickers\/(\d+)\.json$/)?.[1]
                : undefined,
            video: /\.(?:mp4|webm)(?:[?#]|$)/i.test(entry.url) ? entry.url : undefined,
        })),
    });
}

async function onPickerAction(event: Equicord.UiClickEvent): Promise<void> {
    const action = event.action ?? "";
    if (action === "open") {
        const pending = favorites.flatMap(entry => [entry.url, entry.preview].filter((url): url is string => Boolean(url)));
        await refreshDiscordUrls([...new Set(pending)]);
        return;
    }
    const split = action.indexOf(":");
    if (split < 0) return;
    const id = action.slice(split + 1);
    const target = favorites.find(entry => entryKey(entry) === id);
    if (!target) return;
    if (action.startsWith("remove:")) {
        favorites = favorites.filter(entry => entryKey(entry) !== id);
        persistFavorites();
    } else if (action.startsWith("pick:") && event.channelId && event.channelId !== "0") {
        const channel = ChannelStore.getChannel(event.channelId);
        if (!channel || !(channel.type === 1 || channel.type === 3 || PermissionStore.can(PermissionsBits.ATTACH_FILES, channel) || PermissionStore.can(PermissionsBits.SEND_MESSAGES, channel))) return;
        try {
            await sendFavorite(event.channelId, target);
        } catch {
            showToast?.(`Could not send ${target.filename}.`, "critical");
        }
    }
}

async function sendFavorite(channelId: string, target: FavoriteEntry): Promise<void> {
    const kind = entryKind(target);
    const url = URL.parse(target.url);
    const stickerId = target.stickerId ?? (kind === "sticker" ? url?.pathname.match(/^\/stickers\/(\d+)/)?.[1] : undefined);
    const refreshed = stickerId ? undefined : (await refreshDiscordUrls([target.url])).get(target.url);
    const res = await RestAPI.post({
        url: `/channels/${channelId}/messages`,
        body: stickerId ? { sticker_ids: [stickerId] } : { content: refreshed ?? target.url },
    });
    if (!res.ok) throw new Error("Send failed");
}

definePlugin({
    name: "FavoriteAnything",
    description: "Save expressions and media in the expression picker.",
    tags: ["Chat", "Media", "Utility"],
    authors: [Devs.Davri, Devs.nin0dev],
    settings,

    async start() {
        active = true;
        const runId = ++currentRunId;
        const saved = await DataStore.get<unknown[]>(STORE_KEY);
        if (!active || runId !== currentRunId) return;
        if (Array.isArray(saved)) {
            favorites = saved
                .map((item): FavoriteEntry | null => {
                    if (typeof item === "string" && item) {
                        return { url: item, filename: filenameFromUrl(item) };
                    }
                    if (item && typeof item === "object" && typeof (item as any).url === "string") {
                        const obj = item as any;
                        return {
                            url: obj.url,
                            filename: typeof obj.filename === "string" && obj.filename ? obj.filename : filenameFromUrl(obj.url),
                            size: typeof obj.size === "number" ? obj.size : undefined,
                            contentType: typeof obj.contentType === "string" ? obj.contentType : undefined,
                            kind: obj.kind === "emoji" || obj.kind === "sticker" ? obj.kind : undefined,
                            preview: typeof obj.preview === "string" ? obj.preview : undefined,
                            stickerId: typeof obj.stickerId === "string" ? obj.stickerId : undefined,
                        };
                    }
                    return null;
                })
                .filter((x): x is FavoriteEntry => x !== null);
        }

        cleanups.push(
            addContextMenuItem("message", {
                icon: "icons/Star.svg",
                id: "vc-favorite-anything",
                label: "Favorite Attachment",
                onClick: toggleMessageFavorites,
            }),
            addExpressionPickerButton(PICKER_ID, {
                label: "Favourite Anything",
                onAction: onPickerAction,
            }),
        );
        publishFavorites();
    },

    stop() {
        active = false;
        currentRunId++;
        while (cleanups.length) cleanups.pop()?.();
        favorites = [];
    },
});
