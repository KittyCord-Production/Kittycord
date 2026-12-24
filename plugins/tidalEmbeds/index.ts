import { addMessageAccessory, removeMessageAccessory } from "@api/MessageAccessories";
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

function applyEmbedToMessage(channelId: string, messageId: string, info: TidalInfo): void {
    const cachedMsg = MessageStore.getMessage(channelId, messageId);
    const existingEmbeds: Record<string, any>[] = Array.isArray(cachedMsg?.embeds) ? cachedMsg.embeds : [];
    const filtered = existingEmbeds.filter(e => !isTidalEmbed(e) && e?.url !== info.url);
    filtered.push(buildRichEmbed(info));
    updateMessage(channelId, messageId, { embeds: filtered });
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
            if (!data || typeof data.title !== "string") return;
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
    return msg;
}

definePlugin({
    name: "TidalEmbeds",
    description: "Embeds TIDAL songs to make them playable in Discord.",
    authors: [EquicordDevs.vmohammad],
    tags: ["Appearance", "Chat", "Media"],

    start() {
        running = true;
        addMessageAccessory("TidalEmbeds", ({ message }) => {
            const embed = Array.isArray(message.embeds) ? message.embeds.find(isTidalEmbed) : undefined;
            const match = embed?.url.match(/\/(album|track)\/([0-9]+)/);
            if (!match) return null;
            const title = cache.get(embed.url)?.title ?? embed.title;
            return {
                type: "button",
                id: "play",
                label: title ? `Play on TIDAL: ${title}` : "Play on TIDAL",
                icon: match[1] === "album" ? "icons/MusicAlbum.svg" : "icons/Music.svg",
                color: "brand",
                action: makeEmbedUrl(match[1], match[2], embed.url),
            };
        }, undefined, event => {
            if (event.action) openExternal?.(event.action);
        });
    },

    stop() {
        running = false;
        cache.clear();
        inFlight.clear();
        removeMessageAccessory("TidalEmbeds");
    },

    gatewayBefore: {
        MESSAGE_CREATE: handleMessage,
        MESSAGE_UPDATE: handleMessage,
    },
});
