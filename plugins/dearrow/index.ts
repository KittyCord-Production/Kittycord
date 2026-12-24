import { updateMessage } from "@api/MessageUpdater";
import { definePluginSettings } from "@api/Settings";
import { MessageStore } from "@api/Stores";
import { Devs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

const embedUrlRe = /(?:youtube\.com\/(?:embed\/|shorts\/|watch\?(?:[^#]*&)?v=)|youtu\.be\/)([a-zA-Z0-9_-]{11})/;

interface Branding {
    title?: string;
    thumb?: string;
}

interface SavedEmbedState {
    enabled: boolean;
    originals: Record<number, { title?: string; thumbUrl?: string; thumbProxy?: string }>;
}

const cache = new Map<string, Branding>();
const inFlight = new Map<string, Promise<Branding | null>>();
const pendingMessages = new Map<string, Array<{ channelId: string; messageId: string }>>();
const toggledState = new Map<string, SavedEmbedState>();
let active = false;

function rememberToggleState(msgKey: string, state: SavedEmbedState): void {
    if (!toggledState.has(msgKey) && toggledState.size >= 500) {
        const oldest = toggledState.keys().next().value;
        if (oldest !== undefined) toggledState.delete(oldest);
    }
    toggledState.set(msgKey, state);
}

const settings = definePluginSettings({
    hideButton: {
        description: "Hides the Dearrow button from YouTube embeds",
        type: OptionType.BOOLEAN,
        default: false,
        restartNeeded: true,
    },
    replaceElements: {
        description: "Choose which elements of the embed will be replaced",
        type: OptionType.SELECT,
        restartNeeded: true,
        options: [
            { label: "Everything (Titles & Thumbnails)", value: 0, default: true },
            { label: "Titles", value: 1 },
            { label: "Thumbnails", value: 2 },
        ],
    },
    dearrowByDefault: {
        description: "Dearrow videos automatically",
        type: OptionType.BOOLEAN,
        default: true,
        restartNeeded: false,
    },
});

function extractVideoId(embed: Record<string, any>): string | null {
    if (!embed || embed.provider?.name !== "YouTube") return null;
    const src = embed.video?.url ?? embed.url;
    if (typeof src !== "string") return null;
    return embedUrlRe.exec(src)?.[1] ?? null;
}

function applyBrandingToEmbeds(embeds: Record<string, any>[], msgKey?: string): boolean {
    let changed = false;
    const state = msgKey ? toggledState.get(msgKey) : undefined;
    for (let i = 0; i < embeds.length; i++) {
        const embed = embeds[i];
        const videoId = extractVideoId(embed);
        if (!videoId) continue;
        const branding = cache.get(videoId);
        if (!branding) continue;

        if (msgKey) {
            const st = state ?? { enabled: true, originals: {} };
            if (!st.originals[i]) {
                st.originals[i] = {
                    title: embed.title,
                    thumbUrl: embed.thumbnail?.url,
                    thumbProxy: embed.thumbnail?.proxy_url,
                };
            }
            st.enabled = true;
            rememberToggleState(msgKey, st);
        }

        if (branding.title && settings.store.replaceElements !== 2 && embed.title !== branding.title) {
            embed.title = branding.title;
            changed = true;
        }
        if (branding.thumb && settings.store.replaceElements !== 1 && embed.thumbnail) {
            if (embed.thumbnail.proxy_url !== branding.thumb || embed.thumbnail.url !== branding.thumb) {
                embed.thumbnail.proxy_url = branding.thumb;
                embed.thumbnail.url = branding.thumb;
                changed = true;
            }
        }
    }
    return changed;
}

function applyPendingForVideo(videoId: string): void {
    const waiters = pendingMessages.get(videoId);
    pendingMessages.delete(videoId);
    if (!waiters || !active || !settings.store.dearrowByDefault) return;
    for (const { channelId, messageId } of waiters) {
        const msg = MessageStore.getMessage(channelId, messageId);
        if (!msg || !Array.isArray(msg.embeds)) continue;
        const cloned = msg.embeds.map((e: any) => ({
            ...e,
            thumbnail: e?.thumbnail ? { ...e.thumbnail } : e?.thumbnail,
        }));
        if (applyBrandingToEmbeds(cloned, `${channelId}:${messageId}`)) {
            updateMessage(channelId, messageId, { embeds: cloned });
        }
    }
}

async function fetchBranding(videoId: string): Promise<Branding | null> {
    if (cache.has(videoId)) return cache.get(videoId)!;
    const existing = inFlight.get(videoId);
    if (existing) return existing;

    const promise = (async (): Promise<Branding | null> => {
        try {
            const res = await fetch(`https://sponsor.ajay.app/api/branding?videoID=${videoId}`);
            if (!res.ok || !active) return null;
            const data = await res.json<any>();
            if (!data || !active) return null;
            const entry: Branding = {};
            const titleObj = data.titles?.[0];
            if (titleObj?.votes >= 0 && typeof titleObj.title === "string") {
                entry.title = titleObj.title.replace(/(^|\s)>(\S)/g, "$1$2");
            }
            const thumbObj = data.thumbnails?.[0];
            if (thumbObj?.votes >= 0 && typeof thumbObj.timestamp === "number") {
                entry.thumb = `https://dearrow-thumb.ajay.app/api/v1/getThumbnail?videoID=${videoId}&time=${thumbObj.timestamp}`;
            }
            if (cache.size >= 500) {
                const oldest = cache.keys().next().value;
                if (oldest !== undefined) cache.delete(oldest);
            }
            cache.set(videoId, entry);
            applyPendingForVideo(videoId);
            return entry;
        } catch {
            return null;
        } finally {
            inFlight.delete(videoId);
        }
    })();

    inFlight.set(videoId, promise);
    return promise;
}

function prefetchBranding(videoId: string, channelId?: string, messageId?: string): void {
    if (channelId && messageId) {
        const list = pendingMessages.get(videoId) ?? [];
        if (!list.some(item => item.channelId === channelId && item.messageId === messageId)) {
            list.push({ channelId, messageId });
            pendingMessages.set(videoId, list);
        }
    }
    if (cache.has(videoId) || inFlight.has(videoId)) return;
    void fetchBranding(videoId);
}

async function toggleMessageDearrow(channelId: string, messageId: string): Promise<void> {
    const msg = MessageStore.getMessage(channelId, messageId);
    if (!msg || !Array.isArray(msg.embeds)) return;
    const ytIndices: Array<{ idx: number; videoId: string }> = [];
    for (let i = 0; i < msg.embeds.length; i++) {
        const vid = extractVideoId(msg.embeds[i]);
        if (vid) ytIndices.push({ idx: i, videoId: vid });
    }
    if (!ytIndices.length) return;

    const msgKey = `${channelId}:${messageId}`;
    const existing = toggledState.get(msgKey);
    const cloned = msg.embeds.map((e: any) => ({
        ...e,
        thumbnail: e?.thumbnail ? { ...e.thumbnail } : e?.thumbnail,
    }));

    if (existing?.enabled) {
        for (const { idx } of ytIndices) {
            const orig = existing.originals[idx];
            if (!orig) continue;
            if (orig.title !== undefined) cloned[idx].title = orig.title;
            if (cloned[idx].thumbnail) {
                if (orig.thumbUrl !== undefined) cloned[idx].thumbnail.url = orig.thumbUrl;
                if (orig.thumbProxy !== undefined) cloned[idx].thumbnail.proxy_url = orig.thumbProxy;
            }
        }
        existing.enabled = false;
        updateMessage(channelId, messageId, { embeds: cloned });
        return;
    }

    for (const { videoId } of ytIndices) {
        if (!cache.has(videoId)) await fetchBranding(videoId);
    }
    if (!active) return;

    if (applyBrandingToEmbeds(cloned, msgKey)) {
        updateMessage(channelId, messageId, { embeds: cloned });
    }
}

function applyDearrow(msg: Record<string, any>): boolean {
    if (!settings.store.dearrowByDefault || !Array.isArray(msg?.embeds)) return false;
    let changed = false;
    const channelId = typeof msg.channel_id === "string" ? msg.channel_id : undefined;
    const messageId = typeof msg.id === "string" ? msg.id : undefined;
    const msgKey = channelId && messageId ? `${channelId}:${messageId}` : undefined;
    if (msgKey && toggledState.get(msgKey)?.enabled === false) return false;

    for (let i = 0; i < msg.embeds.length; i++) {
        const embed = msg.embeds[i];
        const videoId = extractVideoId(embed);
        if (!videoId) continue;

        const branding = cache.get(videoId);
        if (!branding) {
            prefetchBranding(videoId, channelId, messageId);
            continue;
        }
        if (msgKey) {
            const st = toggledState.get(msgKey) ?? { enabled: true, originals: {} };
            if (!st.originals[i]) {
                st.originals[i] = {
                    title: embed.title,
                    thumbUrl: embed.thumbnail?.url,
                    thumbProxy: embed.thumbnail?.proxy_url,
                };
            }
            st.enabled = true;
            rememberToggleState(msgKey, st);
        }
        if (branding.title && settings.store.replaceElements !== 2 && embed.title !== branding.title) {
            embed.title = branding.title;
            changed = true;
        }
        if (branding.thumb && settings.store.replaceElements !== 1 && embed.thumbnail) {
            if (embed.thumbnail.proxy_url !== branding.thumb || embed.thumbnail.url !== branding.thumb) {
                embed.thumbnail.proxy_url = branding.thumb;
                embed.thumbnail.url = branding.thumb;
                changed = true;
            }
        }
    }
    return changed;
}

definePlugin({
    name: "Dearrow",
    description: "Makes YouTube embed titles and thumbnails less sensationalist, powered by Dearrow",
    tags: ["Media", "Utility"],
    authors: [Devs.Ven],
    isVencord: true,
    settings,

    messagePopoverButton: {
        icon: "icons/YoutubeNeutral.svg",
        render(message) {
            if (settings.store.hideButton) return null;
            const videoIds = (message.embeds ?? []).map((e: any) => extractVideoId(e)).filter(Boolean) as string[];
            for (const id of videoIds) prefetchBranding(id);
            if (!videoIds.some(id => cache.get(id)?.title || cache.get(id)?.thumb)) return null;
            return {
                label: "Toggle Dearrow",
                icon: "icons/YoutubeNeutral.svg",
                tooltipText: toggledState.get(`${message.channel_id}:${message.id}`)?.enabled ? "This embed has been dearrowed, click to restore" : "Click to dearrow",
                onClick(event) {
                    if (!event.channelId || !event.messageId) return;
                    void toggleMessageDearrow(event.channelId, event.messageId);
                },
            };
        },
    },

    start() {
        active = true;
    },

    stop() {
        active = false;
        cache.clear();
        inFlight.clear();
        pendingMessages.clear();
        toggledState.clear();
    },

    gateway: {
        "equicord:messages-loaded"({ channelId }: { channelId: string; }) {
            if (!settings.store.dearrowByDefault) return;
            for (const msg of MessageStore.getMessages(channelId)) {
                if (!Array.isArray(msg?.embeds) || toggledState.has(`${channelId}:${msg.id}`)) continue;
                const cloned = msg.embeds.map((e: any) => ({
                    ...e,
                    thumbnail: e?.thumbnail ? { ...e.thumbnail } : e?.thumbnail,
                }));
                if (applyDearrow({ ...msg, channel_id: channelId, embeds: cloned })) {
                    updateMessage(channelId, msg.id, { embeds: cloned });
                }
            }
        },
    },

    gatewayBefore: {
        MESSAGE_CREATE(data: Record<string, any>) {
            if (applyDearrow(data)) return data;
        },
        MESSAGE_UPDATE(data: Record<string, any>) {
            if (applyDearrow(data)) return data;
        },
    },
});
