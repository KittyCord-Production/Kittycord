import { ApplicationCommandInputType, ApplicationCommandOptionType, findOption, sendBotMessage } from "@api/Commands";
import { addMessageAccessoryButton } from "@api/MessageAccessories";
import { RestAPI } from "@api/RestAPI";
import { definePluginSettings } from "@api/Settings";
import { Devs, EquicordDevs } from "@utils/constants";
import { openExternal } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const PROVIDERS: Record<string, { name: string; native?: boolean }> = {
    amazonMusic: { name: "Amazon Music" },
    spotify: { name: "Spotify", native: true },
    itunes: { name: "iTunes", native: true },
    appleMusic: { name: "Apple Music", native: true },
    youtube: { name: "YouTube" },
    youtubeMusic: { name: "YouTube Music" },
    google: { name: "Google" },
    googleMusic: { name: "Google Music" },
    pandora: { name: "Pandora" },
    deezer: { name: "Deezer" },
    tidal: { name: "Tidal" },
    amazonStore: { name: "Amazon Store" },
    soundcloud: { name: "SoundCloud" },
    napster: { name: "Napster" },
    yandex: { name: "Yandex" },
    spinrilla: { name: "Spinrilla" },
    audius: { name: "Audius" },
    audiomack: { name: "Audiomack" },
    anghami: { name: "Anghami" },
    boomplay: { name: "Boomplay" },
    bandcamp: { name: "Bandcamp" },
};

type ServiceCfg = Record<string, { enabled: boolean; openInNative: boolean }>;

interface SongLinkResult {
    title?: string;
    artist?: string;
    pageUrl: string;
    links: Record<string, { url: string; nativeUri?: string }>;
}

const DEFAULT_SERVICES: ServiceCfg = Object.fromEntries(
    Object.entries(PROVIDERS).map(([key, info]) => [key, { enabled: true, openInNative: Boolean(info.native) }]),
);

const MATCH_REGEXES = [
    /https:\/\/(?:open|play)\.spotify\.com\/track\/[a-zA-Z0-9]+/,
    /https:\/\/(?:music|itunes)\.apple\.com\/[a-z]{2}\/album\/\S+/,
    /https:\/\/music\.youtube\.com\/watch\?v=[0-9A-Za-z_-]+/,
    /https:\/\/tidal\.com\/track\/[0-9]+\/u/,
];

const MUSIC_URL_RE = new RegExp(MATCH_REGEXES.map(r => r.source).join("|"), "g");

const linkCache = new Map<string, SongLinkResult>();
const inFlight = new Map<string, Promise<SongLinkResult | null>>();
const accessoryDisposers = new Map<string, () => void>();
const MAX_ACCESSORIES = 50;
let running = false;

function currentCountry(): string {
    return (settings.store.userCountry || "US").trim().toUpperCase().slice(0, 2) || "US";
}

function cacheKey(url: string): string {
    return `${currentCountry()}:${url}`;
}

function getServices(): ServiceCfg {
    const raw = settings.store.servicesSettings;
    if (raw && typeof raw === "object" && !Array.isArray(raw)) {
        const merged: ServiceCfg = { ...DEFAULT_SERVICES };
        for (const [k, v] of Object.entries(raw as ServiceCfg)) {
            if (v && typeof v === "object") {
                merged[k] = {
                    enabled: v.enabled ?? true,
                    openInNative: v.openInNative ?? Boolean(PROVIDERS[k]?.native),
                };
            }
        }
        return merged;
    }
    return { ...DEFAULT_SERVICES };
}

async function fetchSongLink(url: string): Promise<SongLinkResult | null> {
    const key = cacheKey(url);
    const cached = linkCache.get(key);
    if (cached) return cached;
    const pending = inFlight.get(key);
    if (pending) return pending;

    const task = (async (): Promise<SongLinkResult | null> => {
        const country = currentCountry();
        const api = new URL("https://api.song.link/v1-alpha.1/links");
        api.searchParams.set("url", url);
        api.searchParams.set("userCountry", country);
        const res = await fetch(api.toString());
        if (!res.ok) return null;
        const data = await res.json();
        if (!data?.linksByPlatform) return null;

        const entities = data.entitiesByUniqueId && typeof data.entitiesByUniqueId === "object"
            ? Object.entries<any>(data.entitiesByUniqueId)
            : [];
        const nonYt = entities.find(([k]) => !k.includes("YOUTUBE"))?.[1];
        const entity = nonYt ?? data.entitiesByUniqueId?.[data.entityUniqueId];

        const links: Record<string, { url: string; nativeUri?: string }> = {};
        for (const [k, v] of Object.entries<any>(data.linksByPlatform)) {
            if (typeof v?.url === "string") {
                links[k] = {
                    url: v.url,
                    nativeUri: typeof v.nativeAppUriDesktop === "string" ? v.nativeAppUriDesktop : undefined,
                };
            }
        }

        const entry: SongLinkResult = {
            title: typeof entity?.title === "string" ? entity.title : undefined,
            artist: typeof entity?.artistName === "string" ? entity.artistName : undefined,
            pageUrl: typeof data.pageUrl === "string" ? data.pageUrl : url,
            links,
        };
        linkCache.set(key, entry);
        return entry;
    })().finally(() => {
        inFlight.delete(key);
    });

    inFlight.set(key, task);
    return task;
}

function formatMessage(data: SongLinkResult): string | null {
    const cfg = getServices();
    const lines: string[] = [];

    for (const [serviceKey, service] of Object.entries(cfg)) {
        if (!service.enabled) continue;
        const platformData = data.links[serviceKey];
        if (!platformData?.url) continue;
        const name = PROVIDERS[serviceKey]?.name ?? serviceKey;
        lines.push(`- [${name}](<${platformData.url}>)`);
    }

    if (lines.length === 0) return null;

    const parts: string[] = [];
    if (settings.store.includeMetadata && data.title && data.artist) {
        parts.push(`### **${data.title}** - *${data.artist}*`);
    }
    parts.push(lines.join("\n"));
    return parts.join("\n");
}

function attachAccessory(messageId: string, results: SongLinkResult[]) {
    if (!running) return;
    const cfg = getServices();
    const deduped: SongLinkResult[] = [];
    const seen = new Set<string>();
    for (const res of results) {
        const key = res.title && res.artist ? `${res.title}\0${res.artist}` : res.pageUrl;
        if (seen.has(key)) continue;
        seen.add(key);
        deduped.push(res);
    }
    if (!deduped.length) return;

    const urlMap = new Map<string, string>();
    const cards: Equicord.UiNode[] = [];

    deduped.forEach((item, idx) => {
        const buttons: Equicord.UiNode[] = [];
        for (const [serviceKey, link] of Object.entries(item.links)) {
            if (cfg[serviceKey]?.enabled === false) continue;
            const provider = PROVIDERS[serviceKey];
            const target = cfg[serviceKey]?.openInNative && provider?.native && link.nativeUri
                ? link.nativeUri
                : link.url;
            const id = `open:${idx}:${serviceKey}`;
            urlMap.set(id, target);
            buttons.push({
                type: "button",
                id,
                label: provider?.name ?? serviceKey,
                icon: serviceKey === "spotify" ? "icons/SpotifyNeutral.svg" : "icons/LinkExternalSmall.svg",
                variant: "secondary",
                size: "small",
                action: id,
            });
        }
        if (!buttons.length) return;

        const title = item.title
            ? `${item.title}${item.artist ? ` - ${item.artist}` : ""}`
            : "SongLink";

        cards.push({
            type: "card",
            gap: 6,
            padding: 8,
            bordered: true,
            children: [
                {
                    type: "row",
                    gap: 6,
                    children: [
                        { type: "icon", icon: "icons/Headphones.svg", size: 16, color: "brand" },
                        { type: "text", text: title, weight: 600 },
                    ],
                },
                {
                    type: "row",
                    gap: 6,
                    wrap: true,
                    children: buttons,
                },
            ],
        });
    });

    if (!cards.length) return;

    const existing = accessoryDisposers.get(messageId);
    if (existing) {
        existing();
        accessoryDisposers.delete(messageId);
    }
    while (accessoryDisposers.size >= MAX_ACCESSORIES) {
        const oldest = accessoryDisposers.keys().next().value;
        if (!oldest) break;
        accessoryDisposers.get(oldest)?.();
        accessoryDisposers.delete(oldest);
    }

    const first = deduped[0];
    const primaryTitle = first.title
        ? `${first.title}${first.artist ? ` - ${first.artist}` : ""}`
        : "SongLink";
    const node: Equicord.UiNode = cards.length === 1
        ? cards[0]
        : { type: "stack", gap: 6, children: cards };

    const dispose = addMessageAccessoryButton(`songlink-${messageId}`, {
        icon: "icons/Headphones.svg",
        label: primaryTitle,
        tooltip: "Open on other streaming platforms",
        node,
        onClick(ev) {
            const target = ev.action ? urlMap.get(ev.action) : first.pageUrl;
            if (target) openExternal?.(target);
        },
    }, messageId);
    accessoryDisposers.set(messageId, dispose);
}

function handleResolveCommand(channelId: string, url: string) {
    if (!url) {
        sendBotMessage(channelId, { content: "Please provide a music link." });
        return;
    }

    sendBotMessage(channelId, { content: "This will take a moment..." });

    fetchSongLink(url)
        .then(info => {
            if (!running) return;
            if (!info) {
                sendBotMessage(channelId, { content: "No alternative platforms found for this link." });
                return;
            }
            const formatted = formatMessage(info);
            if (!formatted) {
                sendBotMessage(channelId, { content: "No alternative platforms found for this link." });
                return;
            }
            return RestAPI.post({ url: `/channels/${channelId}/messages`, body: { content: formatted } });
        })
        .catch(() => {
            if (running) sendBotMessage(channelId, { content: "Failed to resolve music link" });
        });
}

const settings = definePluginSettings({
    servicesSettings: {
        type: OptionType.CUSTOM,
        description: "settings for services",
        default: DEFAULT_SERVICES,
    },
    userCountry: {
        type: OptionType.STRING,
        description: "Country used for lookup (Two letter country code)",
        default: "US",
    },
    includeMetadata: {
        type: OptionType.BOOLEAN,
        description: "Include the track title and artist name as a header.",
        default: true,
    },
    servicesComponent: {
        type: OptionType.COMPONENT,
        render: (): Equicord.UiNode => {
            const cfg = getServices();
            const cards: Equicord.UiNode[] = [];
            for (const [key, info] of Object.entries(PROVIDERS)) {
                const cur = cfg[key] ?? { enabled: true, openInNative: Boolean(info.native) };
                const switches: Equicord.UiNode[] = [
                    {
                        type: "switch",
                        id: `sl-${key}-visible`,
                        label: "Show if available",
                        value: Boolean(cur.enabled),
                        action: `toggle:${key}`,
                    },
                ];
                if (info.native) {
                    switches.push({
                        type: "switch",
                        id: `sl-${key}-native`,
                        label: "Open in desktop app",
                        value: Boolean(cur.openInNative),
                        action: `native:${key}`,
                    });
                }
                cards.push({
                    type: "card",
                    gap: 4,
                    padding: 8,
                    bordered: true,
                    children: [
                        { type: "heading", title: info.name },
                        ...switches,
                    ],
                });
            }
            return { type: "stack", gap: 8, children: cards };
        },
        onAction: action => {
            if (action.startsWith("toggle:")) {
                const key = action.slice("toggle:".length);
                const cfg = getServices();
                const cur = cfg[key] ?? { enabled: true, openInNative: Boolean(PROVIDERS[key]?.native) };
                cfg[key] = { ...cur, enabled: !cur.enabled };
                settings.store.servicesSettings = cfg;
            } else if (action.startsWith("native:")) {
                const key = action.slice("native:".length);
                const cfg = getServices();
                const cur = cfg[key] ?? { enabled: true, openInNative: Boolean(PROVIDERS[key]?.native) };
                cfg[key] = { ...cur, openInNative: !cur.openInNative };
                settings.store.servicesSettings = cfg;
            }
        },
    },
});

definePlugin({
    name: "SongLink",
    description: "Adds streaming service buttons below song links",
    authors: [Devs.nin0dev, EquicordDevs.NassCT],
    tags: ["Media", "Utility"],
    settings,

    start() {
        running = true;
    },

    stop() {
        running = false;
        linkCache.clear();
        inFlight.clear();
        for (const dispose of accessoryDisposers.values()) dispose();
        accessoryDisposers.clear();
    },

    commands: [
        {
            name: "musiclink",
            description: "Convert a music link to other streaming platforms.",
            inputType: ApplicationCommandInputType.BUILT_IN,
            options: [
                {
                    name: "url",
                    description: "Music link (Spotify, Deezer, YouTube, Tidal, Apple Music, SoundCloud)",
                    type: ApplicationCommandOptionType.STRING,
                    required: true,
                },
            ],
            execute(args, ctx) {
                handleResolveCommand(ctx.channel.id, findOption<string>(args, "url", ""));
            },
        },
    ],

    gateway: {
        MESSAGE_CREATE(msg: Record<string, any>) {
            if (typeof msg?.content !== "string" || typeof msg?.id !== "string") return;
            const matches = [...new Set(msg.content.match(MUSIC_URL_RE) ?? [])];
            if (!matches.length) return;
            Promise.all(matches.map(u => fetchSongLink(u).catch(() => null)))
                .then(results => {
                    if (!running) return;
                    const resolved = results.filter((r): r is SongLinkResult => r !== null);
                    if (resolved.length) attachAccessory(msg.id, resolved);
                })
                .catch(() => {});
        },
        MESSAGE_UPDATE(msg: Record<string, any>) {
            if (typeof msg?.content !== "string" || typeof msg?.id !== "string") return;
            const matches = [...new Set(msg.content.match(MUSIC_URL_RE) ?? [])];
            if (!matches.length) return;
            Promise.all(matches.map(u => fetchSongLink(u).catch(() => null)))
                .then(results => {
                    if (!running) return;
                    const resolved = results.filter((r): r is SongLinkResult => r !== null);
                    if (resolved.length) attachAccessory(msg.id, resolved);
                })
                .catch(() => {});
        },
    },
});
