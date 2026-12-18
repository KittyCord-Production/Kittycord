import { addMessageAccessoryButton } from "@api/MessageAccessories";
import { updateMessage } from "@api/MessageUpdater";
import { MessageStore } from "@api/Stores";
import { EquicordDevs } from "@utils/constants";
import { openExternal } from "@utils/native";
import definePlugin from "@utils/types";

const TIDAL_RE = /https?:\/\/(?:listen\.)?tidal\.com\/(?:browse\/)?(track|album|playlist|video)\/([a-zA-Z0-9-]+)/i;
const TIDAL_EMBED_PREFIXES = [
    "https://tidal.com/album",
    "https://tidal.com/track",
    "https://tidal.com/browse/album",
    "https://tidal.com/browse/track",
    "https://listen.tidal.com/album",
    "https://listen.tidal.com/track",
];
const MAX_ACCESSORIES = 200;
const MAX_CACHE = 500;

interface TidalInfo {
    title: string;
    author: string;
    thumb?: string;
    url: string;
    embedUrl: string;
    kind: string;
}

let running = false;
const cache = new Map<string, TidalInfo>();
const inFlight = new Map<string, Array<{ channelId: string; messageId: string; }>>();
const accessoryDisposers = new Map<string, () => void>();

function cacheSet(url: string, info: TidalInfo): void {
    if (cache.size >= MAX_CACHE) {
        const oldest = cache.keys().next().value;
        if (oldest !== undefined) cache.delete(oldest);
    }
    cache.set(url, info);
}

function isTidalEmbed(embed: Record<string, any> | null | undefined): boolean {
    const url = embed?.url;
    return typeof url === "string" && TIDAL_EMBED_PREFIXES.some(prefix => url.startsWith(prefix));
}

function makeEmbedUrl(kind: string, id: string, fallbackUrl: string): string {
    const lower = kind.toLowerCase();
    if (lower === "album" || lower === "track") {
        return `https://embed.tidal.com/${lower === "album" ? "albums" : "tracks"}/${id}?disableAnalytics=true`;
    }
    return fallbackUrl;
}

function buildRichEmbed(info: TidalInfo): Record<string, any> {
    return {
        type: "rich",
        title: info.title,
        url: info.url,
        description: `Listen on TIDAL · ${info.author}`,
        color: 0x00ffff,
        ...(info.thumb ? { thumbnail: { url: info.thumb } } : {}),
        footer: { text: "TIDAL" },
    };
}

function registerAccessory(messageId: string, info: TidalInfo): void {
    const existing = accessoryDisposers.get(messageId);
    if (existing) {
        existing();
        accessoryDisposers.delete(messageId);
    }
    if (accessoryDisposers.size >= MAX_ACCESSORIES) {
        const oldestKey = accessoryDisposers.keys().next().value;
        if (oldestKey !== undefined) {
            accessoryDisposers.get(oldestKey)?.();
            accessoryDisposers.delete(oldestKey);
        }
    }
    const dispose = addMessageAccessoryButton(
        `tidal-embed-${messageId}`,
        {
            label: `Play on TIDAL: ${info.title}`,
            tooltip: `Open TIDAL player for ${info.title} (${info.author})`,
            icon: info.kind === "album" ? "icons/MusicAlbum.svg" : "icons/Music.svg",
            color: "brand",
            onClick() {
                openExternal?.(info.embedUrl);
            },
        },
        messageId,
    );
    accessoryDisposers.set(messageId, dispose);
}

function applyEmbedToMessage(channelId: string, messageId: string, info: TidalInfo): void {
    const cachedMsg = MessageStore.getMessage(channelId, messageId);
    const existingEmbeds: Record<string, any>[] = Array.isArray(cachedMsg?.embeds) ? cachedMsg.embeds : [];
    const filtered = existingEmbeds.filter(e => !isTidalEmbed(e) && e?.url !== info.url);
    filtered.push(buildRichEmbed(info));
    updateMessage(channelId, messageId, { embeds: filtered });
    registerAccessory(messageId, info);
}

function prefetchTidal(url: string, kind: string, id: string, channelId?: string, messageId?: string): void {
    const target = channelId && messageId ? { channelId, messageId } : null;
    const pending = inFlight.get(url);
    if (pending) {
        if (target) pending.push(target);
        return;
    }
    const waiters = target ? [target] : [];
    inFlight.set(url, waiters);
    fetch(`https://oembed.tidal.com/oembed?url=${encodeURIComponent(url)}`)
        .then(res => (res.ok ? res.json() : null))
        .then(data => {
            if (!running) return;
            const lowerKind = kind.toLowerCase();
            if (!data || typeof data.title !== "string") {
                if (lowerKind === "album" || lowerKind === "track") {
                    const fallback: TidalInfo = {
                        title: `TIDAL ${lowerKind === "album" ? "Album" : "Track"} ${id}`,
                        author: "TIDAL",
                        url,
                        embedUrl: makeEmbedUrl(kind, id, url),
                        kind: lowerKind,
                    };
                    for (const w of waiters) {
                        registerAccessory(w.messageId, fallback);
                    }
                }
                return;
            }
            const info: TidalInfo = {
                title: data.title,
                author: typeof data.author_name === "string" ? data.author_name : "TIDAL",
                thumb: typeof data.thumbnail_url === "string" ? data.thumbnail_url : undefined,
                url,
                embedUrl: makeEmbedUrl(kind, id, url),
                kind: lowerKind,
            };
            cacheSet(url, info);
            for (const w of waiters) {
                applyEmbedToMessage(w.channelId, w.messageId, info);
            }
        })
        .catch(() => {})
        .finally(() => inFlight.delete(url));
}

function extractTidalMatch(msg: Record<string, any>): RegExpExecArray | null {
    if (typeof msg?.content === "string" && msg.content.includes("tidal.com")) {
        const m = TIDAL_RE.exec(msg.content);
        if (m) return m;
    }
    if (Array.isArray(msg?.embeds)) {
        for (const embed of msg.embeds) {
            if (isTidalEmbed(embed)) {
                const m = TIDAL_RE.exec(embed.url);
                if (m) return m;
            }
        }
    }
    return null;
}

function handleMessage(msg: Record<string, any>) {
    const m = extractTidalMatch(msg);
    if (!m) return;
    const [url, kind, id] = m;
    const channelId = typeof msg.channel_id === "string" ? msg.channel_id : undefined;
    const messageId = typeof msg.id === "string" ? msg.id : undefined;
    const info = cache.get(url);
    if (!info) {
        prefetchTidal(url, kind, id, channelId, messageId);
        return;
    }
    const embeds: Record<string, any>[] = Array.isArray(msg.embeds)
        ? msg.embeds.filter((e: Record<string, any>) => !isTidalEmbed(e) && e?.url !== info.url)
        : [];
    embeds.push(buildRichEmbed(info));
    msg.embeds = embeds;
    if (messageId) registerAccessory(messageId, info);
    return msg;
}

definePlugin({
    name: "TidalEmbeds",
    description: "Embeds TIDAL songs to make them playable in Discord.",
    authors: [EquicordDevs.vmohammad],
    tags: ["Appearance", "Chat", "Media"],

    start() {
        running = true;
    },

    stop() {
        running = false;
        cache.clear();
        inFlight.clear();
        for (const dispose of accessoryDisposers.values()) {
            dispose();
        }
        accessoryDisposers.clear();
    },

    gateway: {
        MESSAGE_DELETE(data: any) {
            const id = typeof data?.id === "string" ? data.id : null;
            if (!id) return;
            const dispose = accessoryDisposers.get(id);
            if (dispose) {
                dispose();
                accessoryDisposers.delete(id);
            }
        },
        MESSAGE_DELETE_BULK(data: any) {
            if (!Array.isArray(data?.ids)) return;
            for (const id of data.ids) {
                const dispose = accessoryDisposers.get(String(id));
                if (dispose) {
                    dispose();
                    accessoryDisposers.delete(String(id));
                }
            }
        },
    },

    gatewayBefore: {
        MESSAGE_CREATE: handleMessage,
        MESSAGE_UPDATE: handleMessage,
    },
});
