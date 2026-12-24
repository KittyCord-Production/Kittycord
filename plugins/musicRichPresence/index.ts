import { sendGatewayPayload } from "@api/Gateway";
import { RestAPI } from "@api/RestAPI";
import { definePluginSettings, migratePluginSetting, migratePluginSettings } from "@api/Settings";
import { PresenceStore } from "@api/Stores";
import { SITE_URL } from "@utils/branding";
import { Devs } from "@utils/constants";
import { openExternal } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const DISCORD_APP_ID = "1108588077900898414";
const LASTFM_PLACEHOLDER_IMAGE_HASH = "2a96cbd8b46e442fc41c2b86b821562f";
const LASTFM_USERNAME_RE = /^[\w-]{2,15}$/;
const CACHE_TTL_MS = 15 * 60 * 1000;
const YOUTUBE_RE = /^((?:https?:)?\/\/)?((?:www|m)\.)?((?:youtube(?:-nocookie)?\.com|youtu\.be))(\/(?:[\w-]+\?v=|embed\/|live\/|v\/)?)([\w-]+)(\S+)?$/;
const MUSICBRAINZ_UA = `KittycordPhoenix/1.0 (${SITE_URL})`;

const NameFormat = {
    StatusName: "status-name",
    ServiceName: "service-name",
    ArtistFirst: "artist-first",
    SongFirst: "song-first",
    ArtistOnly: "artist",
    SongOnly: "song",
    AlbumName: "album",
} as const;

interface TrackData {
    name: string;
    album: string;
    artist: string;
    trackURL?: string;
    artistURL?: string;
    albumURL?: string;
    imageURL?: string;
    serviceName?: string;
}

class TtlCache<T> {
    private map = new Map<string, { value: T; expiresAt: number }>();

    constructor(private ttlMs: number) {}

    get(key: string): T | undefined {
        const entry = this.map.get(key);
        if (!entry) return undefined;
        if (Date.now() > entry.expiresAt) {
            this.map.delete(key);
            return undefined;
        }
        return entry.value;
    }

    has(key: string): boolean {
        return this.get(key) !== undefined;
    }

    set(key: string, value: T): void {
        this.map.set(key, { value, expiresAt: Date.now() + this.ttlMs });
    }

    clear(): void {
        this.map.clear();
    }
}

const coverArtCache = new TtlCache<string>(CACHE_TTL_MS);
const metadataCache = new TtlCache<Partial<TrackData> | null>(CACHE_TTL_MS);
const assetCache = new TtlCache<string>(60 * 60 * 1000);
let appAssetMap: Map<string, string> | null = null;
let appAssetLoadPromise: Promise<Map<string, string>> | null = null;

function invalidateListenBrainzCache(): void {
    coverArtCache.clear();
    metadataCache.clear();
    if (running) void updatePresence();
}

function triggerRefresh(): void {
    if (running) void updatePresence();
}

const settings = definePluginSettings({
    scrobblerBackend: {
        description: "The scrobbler backend to use.",
        type: OptionType.SELECT,
        options: [
            { label: "Last.FM", value: "lastfm", default: true },
            { label: "ListenBrainz", value: "listenbrainz" },
            { label: "ListenBrainz Compatible (self-hosted)", value: "listenbrainz-compatible" },
        ],
        onChange: triggerRefresh,
    },
    instanceBaseURL: {
        description: "The base url of your ListenBrainz instance.",
        type: OptionType.STRING,
        default: "",
        onChange: invalidateListenBrainzCache,
        placeholder: "https://example.org",
    },
    instanceAPIBaseUrl: {
        description: "The base url of your ListenBrainz API.",
        type: OptionType.STRING,
        default: "",
        onChange: invalidateListenBrainzCache,
        placeholder: "https://api.example.org",
    },
    apiKey: {
        displayName: "API Key",
        description: "Last.fm API key. A Last.fm Pro account is required",
        type: OptionType.STRING,
        default: "",
        onChange() {
            unusableUserApiKey = null;
            triggerRefresh();
        },
    },
    username: { description: "Username", type: OptionType.STRING, default: "", onChange: triggerRefresh },
    shareUsername: { description: "Show link to scrobbler profile", type: OptionType.BOOLEAN, default: false, onChange: triggerRefresh },
    clickableLinks: { description: "Make track, artist and album names clickable links", type: OptionType.BOOLEAN, default: true, onChange: triggerRefresh },
    hideWithSpotify: { description: "Hide presence if Spotify is running", type: OptionType.BOOLEAN, default: true, onChange: triggerRefresh },
    hideWithActivity: { description: "Hide presence if you have any other presence", type: OptionType.BOOLEAN, default: false, onChange: triggerRefresh },
    statusName: { description: "Custom status text. You can use the following variables: {artist} | {album} | {title}", type: OptionType.STRING, default: "some music", onChange: triggerRefresh },
    statusDisplayType: {
        description: "Show the track / artist name in the member list",
        type: OptionType.SELECT,
        options: [
            { label: "Don't show (shows generic listening message)", value: "off" },
            { label: "Show artist name", value: "artist", default: true },
            { label: "Show track name", value: "track" },
        ],
        onChange: triggerRefresh,
    },
    nameFormat: {
        description: "Show name of song and artist in status name",
        type: OptionType.SELECT,
        options: [
            { label: "Use custom status name", value: NameFormat.StatusName, default: true },
            { label: "Use music service name (falls back to custom status text)", value: NameFormat.ServiceName },
            { label: "Use format 'artist - song'", value: NameFormat.ArtistFirst },
            { label: "Use format 'song - artist'", value: NameFormat.SongFirst },
            { label: "Use artist name only", value: NameFormat.ArtistOnly },
            { label: "Use song name only", value: NameFormat.SongOnly },
            { label: "Use album name (falls back to custom status text if song has no album)", value: NameFormat.AlbumName },
        ],
        onChange: triggerRefresh,
    },
    useListeningStatus: { description: 'Show "Listening to" status instead of "Playing"', type: OptionType.BOOLEAN, default: false, onChange: triggerRefresh },
    missingArt: {
        description: "When album or album art is missing",
        type: OptionType.SELECT,
        options: [
            { label: "Use large scrobbler logo", value: "logo", default: true },
            { label: "Use generic placeholder", value: "placeholder" },
        ],
        onChange: triggerRefresh,
    },
    showLogo: { displayName: "Show Scrobbler Logo", description: "Show the scrobbler service logo by the album cover", type: OptionType.BOOLEAN, default: true, onChange: triggerRefresh },
    showAlbumCover: { description: "Show album cover. Disabling this will display a placeholder. Useful if your music has inappropriate art", type: OptionType.BOOLEAN, default: true, onChange: triggerRefresh },
}, {
    apiKey: { hidden() { return this.store.scrobblerBackend !== "lastfm"; } },
    instanceBaseURL: { hidden() { return this.store.scrobblerBackend !== "listenbrainz-compatible"; } },
    instanceAPIBaseUrl: { hidden() { return this.store.scrobblerBackend !== "listenbrainz-compatible"; } },
});

let unusableUserApiKey: string | null = null;
let updateInterval: number | undefined;
let lastSentSignature = "";
let running = false;

function hasInvalidCustomInstance(): boolean {
    return settings.store.scrobblerBackend === "listenbrainz-compatible"
        && (!settings.store.instanceAPIBaseUrl.trim() || !settings.store.instanceBaseURL.trim());
}

function decodeHtml(text: string): string {
    return text.replace(/&(?:quot|amp|lt|gt|apos|#39|#34);/g, token => ({
        "&quot;": '"',
        "&amp;": "&",
        "&lt;": "<",
        "&gt;": ">",
        "&apos;": "'",
        "&#39;": "'",
        "&#34;": '"',
    })[token] ?? token);
}

async function fetchLastFmScrape(username: string): Promise<TrackData | null> {
    if (!LASTFM_USERNAME_RE.test(username)) return null;
    const res = await fetch(`https://www.last.fm/user/${encodeURIComponent(username)}/partial/recenttracks`, {
        headers: {
            "accept": "text/html,application/xhtml+xml,application/xml;q=0.9,image/jxl,image/avif,image/webp,image/apng,*/*;q=0.8",
            "accept-language": "en-US,en;q=0.9",
            "cache-control": "no-cache",
            "pragma": "no-cache",
            "user-agent": "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36",
            "cookie": "lfmjs=1; X-UA-Device-Type=desktop; X-UA-Country-Code=US; lpfrmo=0; lfmanon=0; not_first_visit=1",
        },
    });
    if (!res.ok) return null;
    const html = await res.text();
    const rowIdx = html.indexOf("chartlist-row--now-scrobbling");
    if (rowIdx === -1) return null;
    const chunk = html.slice(rowIdx, rowIdx + 4000);

    const nameMatch = /class="[^"]*chartlist-name[^"]*"[\s\S]*?<a[^>]*href="([^"]+)"[^>]*title="([^"]+)"/i.exec(chunk);
    const artistMatch = /class="[^"]*chartlist-artist[^"]*"[\s\S]*?<a[^>]*href="([^"]+)"[^>]*title="([^"]+)"/i.exec(chunk);
    if (!nameMatch || !artistMatch) return null;

    const coverMatch = /class="[^"]*cover-art[^"]*"[^>]*href="([^"]+)"[\s\S]*?<img[^>]*src="([^"]+)"[^>]*alt="([^"]*)"/i.exec(chunk);
    let imageURL = coverMatch?.[2];
    if (imageURL) {
        try {
            const parsed = new URL(imageURL);
            const filename = parsed.pathname.split("/").at(-1);
            if (filename) {
                parsed.pathname = `/i/u/174s/${filename}`;
                imageURL = parsed.toString();
            }
        } catch {
            // Keep original image URL.
        }
    }

    return {
        name: decodeHtml(nameMatch[2]),
        artist: decodeHtml(artistMatch[2]),
        album: decodeHtml(coverMatch?.[3] ?? ""),
        trackURL: new URL(nameMatch[1], "https://www.last.fm").toString(),
        artistURL: new URL(artistMatch[1], "https://www.last.fm").toString(),
        albumURL: coverMatch?.[1] ? new URL(coverMatch[1], "https://www.last.fm").toString() : undefined,
        imageURL,
    };
}

async function fetchLastFmTrack(): Promise<TrackData | null> {
    const username = settings.store.username.trim();
    const apiKey = settings.store.apiKey.trim();
    try {
        if (apiKey && apiKey !== unusableUserApiKey) {
            const params = new URLSearchParams({
                method: "user.getrecenttracks",
                api_key: apiKey,
                user: username,
                limit: "1",
                format: "json",
            });
            const res = await fetch(`https://ws.audioscrobbler.com/2.0/?${params}`);
            if (res.status === 429) {
                unusableUserApiKey = apiKey;
            } else if (res.status === 403) {
                const errJson = await res.json<{ error?: number }>().catch(() => null);
                if (errJson?.error !== 17) unusableUserApiKey = apiKey;
                else return null;
            } else if (res.ok) {
                const json = await res.json<any>();
                if (json?.error) return null;
                const track = json?.recenttracks?.track?.[0];
                if (!track?.["@attr"]?.nowplaying) return null;
                const artist = String(track.artist?.["#text"] || "Unknown");
                const album = String(track.album?.["#text"] || "");
                return {
                    name: String(track.name || "Unknown"),
                    album,
                    artist,
                    trackURL: track.url,
                    artistURL: artist ? `https://www.last.fm/music/${encodeURIComponent(artist)}` : undefined,
                    albumURL: album ? `https://www.last.fm/music/${encodeURIComponent(artist)}/${encodeURIComponent(album)}` : undefined,
                    imageURL: track.image?.find((x: any) => x?.size === "large")?.["#text"] || undefined,
                };
            }
        }
        return await fetchLastFmScrape(username);
    } catch {
        return null;
    }
}

function lbBaseUrl(path: string): string {
    const base = settings.store.scrobblerBackend === "listenbrainz-compatible"
        ? settings.store.instanceBaseURL.trim().replace(/\/+$/, "")
        : "https://listenbrainz.org";
    return `${base}${path}`;
}

function lbApiUrl(path: string): string {
    const base = settings.store.scrobblerBackend === "listenbrainz-compatible"
        ? settings.store.instanceAPIBaseUrl.trim().replace(/\/+$/, "")
        : "https://api.listenbrainz.org";
    return `${base}${path}`;
}

function fallbackYoutubeThumb(originUrl?: string): string | undefined {
    if (!originUrl) return undefined;
    const m = originUrl.match(YOUTUBE_RE);
    return m ? `https://i.ytimg.com/vi/${m[5]}/maxresdefault.jpg` : undefined;
}

async function fetchCoverArtArchive(id: string, path: string): Promise<string | undefined> {
    const cached = coverArtCache.get(id);
    if (cached) return cached;
    const res = await fetch(`https://coverartarchive.org${path}`);
    if (!res.ok) return undefined;
    const json = await res.json<{ images?: Array<{ thumbnails?: { large?: string } }> }>();
    const url = json?.images?.[0]?.thumbnails?.large;
    if (url) coverArtCache.set(id, url);
    return url;
}

async function fetchCoverArt(releaseMbid?: string, releaseGroupMbid?: string, originUrl?: string): Promise<string | undefined> {
    return (
        (releaseMbid ? await fetchCoverArtArchive(releaseMbid, `/release/${releaseMbid}`).catch(() => undefined) : undefined)
        || (releaseGroupMbid ? await fetchCoverArtArchive(releaseGroupMbid, `/release-group/${releaseGroupMbid}`).catch(() => undefined) : undefined)
        || fallbackYoutubeThumb(originUrl)
    );
}

async function tryMusicBrainzLookup(query: string): Promise<Record<string, any> | undefined> {
    const res = await fetch(`https://musicbrainz.org/ws/2/recording/?fmt=json&limit=1&query=${query}`, {
        headers: { "User-Agent": MUSICBRAINZ_UA },
    });
    if (!res.ok) return undefined;
    const json = await res.json<{ recordings?: Record<string, any>[] }>();
    return json?.recordings?.[0];
}

async function fetchListenBrainzTrack(): Promise<TrackData | null> {
    const username = settings.store.username.trim();
    try {
        const res = await fetch(lbApiUrl(`/1/user/${encodeURIComponent(username)}/playing-now`));
        if (!res.ok) return null;
        const json = await res.json<any>();
        const data = json?.payload?.listens?.[0];
        if (!data?.playing_now || !data?.track_metadata) return null;

        const { track_name, artist_name, release_name, additional_info } = data.track_metadata;
        let extra: Partial<TrackData> = {};

        if (additional_info?.recording_mbid) {
            const { release_group_mbid, release_mbid, recording_mbid, artist_mbids, origin_url } = additional_info;
            extra = {
                imageURL: await fetchCoverArt(release_mbid, release_group_mbid, origin_url),
                trackURL: lbBaseUrl(`/track/${recording_mbid}`),
                albumURL: release_mbid
                    ? lbBaseUrl(`/release/${release_mbid}`)
                    : release_group_mbid
                        ? lbBaseUrl(`/release-group/${release_group_mbid}`)
                        : undefined,
                artistURL: Array.isArray(artist_mbids) && artist_mbids.length ? lbBaseUrl(`/artist/${artist_mbids[0]}`) : undefined,
            };
        } else {
            const nameQuery = encodeURIComponent(
                `artist:"${artist_name || ""}" AND recording:"${track_name || ""}"${release_name ? ` AND release:"${release_name}"` : ""}`,
            ).replace(/[!()*\-~]/g, "\\$&");
            const queries = additional_info?.isrc
                ? [encodeURIComponent(`isrc:${additional_info.isrc}`), nameQuery]
                : [nameQuery];

            let resolved: Partial<TrackData> | null = null;
            for (const query of queries) {
                if (metadataCache.has(query)) {
                    resolved = metadataCache.get(query) ?? {};
                    break;
                }
                const metadata = await tryMusicBrainzLookup(query).catch(() => undefined);
                if (!metadata) continue;
                const mbArtist = metadata["artist-credit"]?.[0]?.artist;
                const mbRelease = metadata.releases?.find((r: any) => r?.title === release_name) || metadata.releases?.[0];
                resolved = {
                    imageURL: await fetchCoverArt(mbRelease?.id, mbRelease?.["release-group"]?.id, additional_info?.origin_url),
                    trackURL: lbBaseUrl(`/track/${metadata.id}/`),
                    albumURL: mbRelease?.id
                        ? lbBaseUrl(`/release/${mbRelease.id}/`)
                        : mbRelease?.["release-group"]?.id
                            ? lbBaseUrl(`/release-group/${mbRelease["release-group"].id}/`)
                            : undefined,
                    artistURL: mbArtist?.id ? lbBaseUrl(`/artist/${mbArtist.id}/`) : undefined,
                    album: additional_info?.release_name ?? mbRelease?.title ?? undefined,
                };
                metadataCache.set(query, resolved);
                break;
            }
            if (!resolved) {
                resolved = additional_info?.origin_url
                    ? { imageURL: fallbackYoutubeThumb(additional_info.origin_url) }
                    : {};
                metadataCache.set(queries[queries.length - 1], resolved);
            }
            extra = resolved;
        }

        return {
            name: String(track_name || "Unknown"),
            artist: String(artist_name || "Unknown"),
            album: String(release_name || extra.album || "Unknown"),
            serviceName: additional_info?.music_service_name || additional_info?.submission_client,
            ...extra,
        };
    } catch {
        return null;
    }
}

async function getAppAssetId(name: string): Promise<string | undefined> {
    if (!appAssetMap) {
        appAssetLoadPromise ??= RestAPI.get<Array<{ id?: string; name?: string }>>(`/oauth2/applications/${DISCORD_APP_ID}/assets`)
            .then(res => {
                const map = new Map<string, string>();
                if (Array.isArray(res?.body)) {
                    for (const item of res.body) {
                        if (item?.name && item?.id) map.set(String(item.name), String(item.id));
                    }
                }
                appAssetMap = map;
                return map;
            })
            .catch(() => {
                appAssetLoadPromise = null;
                return new Map<string, string>();
            });
        const loaded = await appAssetLoadPromise;
        return loaded.get(name) ?? name;
    }
    return appAssetMap.get(name) ?? name;
}

async function resolveExternalAsset(url: string): Promise<string | undefined> {
    if (!url.startsWith("https://")) return await getAppAssetId(url);
    const cached = assetCache.get(url);
    if (cached) return cached;
    try {
        const res = await RestAPI.post<Array<{ external_asset_path?: string }>>({
            url: `/applications/${DISCORD_APP_ID}/external-assets`,
            body: { urls: [url] },
        });
        const path = Array.isArray(res?.body) ? res.body[0]?.external_asset_path : undefined;
        if (path) {
            const key = `mp:${path}`;
            assetCache.set(url, key);
            return key;
        }
    } catch {
        // Fallback when external-assets cannot proxy the URL.
    }
    return undefined;
}

function formatStatusName(track: TrackData): string {
    const customTemplate = () => (settings.store.statusName || "some music")
        .replaceAll("{artist}", track.artist || "")
        .replaceAll("{album}", track.album || "")
        .replaceAll("{title}", track.name || "");

    switch (settings.store.nameFormat) {
        case NameFormat.ArtistFirst:
            return `${track.artist} - ${track.name}`;
        case NameFormat.SongFirst:
            return `${track.name} - ${track.artist}`;
        case NameFormat.ArtistOnly:
            return track.artist;
        case NameFormat.SongOnly:
            return track.name;
        case NameFormat.AlbumName:
            return track.album || customTemplate();
        case NameFormat.ServiceName:
            return track.serviceName || customTemplate();
        default:
            return customTemplate();
    }
}

function getLargeImage(track: TrackData): string | undefined {
    if (settings.store.showAlbumCover && track.imageURL && !track.imageURL.includes(LASTFM_PLACEHOLDER_IMAGE_HASH)) {
        return track.imageURL;
    }
    if (settings.store.missingArt === "placeholder") {
        return "placeholder";
    }
    return undefined;
}

async function buildActivity(track: TrackData): Promise<Record<string, any>> {
    const isLastFm = settings.store.scrobblerBackend === "lastfm";
    const scrobblerId = isLastFm ? "lastfm" : "listenbrainz";
    const scrobblerName = isLastFm ? "Last.FM" : "ListenBrainz";
    const username = settings.store.username.trim();
    const userUrl = isLastFm
        ? `https://www.last.fm/user/${encodeURIComponent(username)}`
        : lbBaseUrl(`/user/${encodeURIComponent(username)}`);

    const rawLarge = getLargeImage(track);
    const largeImageKey = rawLarge ? await resolveExternalAsset(rawLarge) : undefined;
    const assets: Record<string, any> = largeImageKey
        ? {
            large_image: largeImageKey,
            large_text: track.album || undefined,
            ...(settings.store.showLogo ? {
                small_image: await getAppAssetId(`${scrobblerId}-small`),
                small_text: scrobblerId,
            } : {}),
        }
        : {
            large_image: await getAppAssetId(`${scrobblerId}-large`),
            large_text: track.album || undefined,
        };

    const buttons: Array<{ label: string; url: string }> = [];
    if (settings.store.shareUsername && username) {
        buttons.push({ label: `${scrobblerName} Profile`, url: userUrl });
    }

    const displayTypeMap: Record<string, number> = { off: 0, artist: 1, track: 2 };
    const activity: Record<string, any> = {
        application_id: DISCORD_APP_ID,
        name: formatStatusName(track),
        details: track.name,
        state: track.artist,
        status_display_type: displayTypeMap[settings.store.statusDisplayType] ?? 1,
        assets,
        type: settings.store.useListeningStatus ? 2 : 0,
        flags: 1,
    };

    if (buttons.length) {
        activity.buttons = buttons.map(b => b.label);
        activity.metadata = { button_urls: buttons.map(b => b.url) };
    }

    if (settings.store.clickableLinks) {
        if (track.trackURL) activity.details_url = track.trackURL;
        if (track.artistURL) activity.state_url = track.artistURL;
        if (track.album && track.albumURL) activity.assets.large_url = track.albumURL;
    }

    return activity;
}

function pushPresence(activity: Record<string, any> | null, force = false): void {
    const sig = JSON.stringify(activity);
    if (!force && sig === lastSentSignature) return;

    const st = PresenceStore.getStatus();
    const existing = Array.isArray(st?.activities)
        ? st.activities.filter(a => a?.application_id !== DISCORD_APP_ID)
        : [];
    try {
        sendGatewayPayload(3, {
            status: st?.status || "online",
            since: null,
            activities: activity ? [...existing, activity] : existing,
            afk: false,
        });
        lastSentSignature = sig;
    } catch {
        // Gateway may not be connected yet; retry on next poll.
    }
}

async function updatePresence(): Promise<void> {
    if (!running) return;
    if (!settings.store.username.trim() || hasInvalidCustomInstance()) return;

    const existing = Array.isArray(PresenceStore.getStatus()?.activities) ? PresenceStore.getStatus()!.activities : [];
    if (settings.store.hideWithActivity && existing.some(a => a?.application_id !== DISCORD_APP_ID && a?.type !== 4)) {
        pushPresence(null);
        return;
    }
    if (settings.store.hideWithSpotify && existing.some(a => a?.type === 2 && a?.application_id !== DISCORD_APP_ID)) {
        pushPresence(null);
        return;
    }

    const track = settings.store.scrobblerBackend === "lastfm"
        ? await fetchLastFmTrack()
        : await fetchListenBrainzTrack();
    if (!running) return;
    const activity = track ? await buildActivity(track) : null;
    if (!running) return;
    pushPresence(activity);
}

migratePluginSettings("MusicRichPresence", "LastFMRichPresence");
migratePluginSetting("MusicRichPresence", "showLogo", "showLastFmLogo");
definePlugin({
    name: "MusicRichPresence",
    description: "Rich Presence for Last.FM/Listenbrainz",
    tags: ["Activity", "Media"],
    authors: [Devs.Rini, Devs.Ven, Devs.angelcube, Devs.RuiNtD, Devs.blahajZip, Devs.archeruwu],
    isVencord: true,
    settings,

    settingsAboutComponent(): Equicord.UiNode | null {
        if (settings.store.scrobblerBackend === "lastfm")
            return {
                type: "card",
                gap: 20,
                children: [
                    {
                        type: "stack",
                        children: [
                            { type: "heading", title: "About Last.fm API keys" },
                            { type: "text", text: "To get an API key, you need a Last.fm Pro subscription ($5/month). If you have Pro, make an API key and enter it into the settings." },
                            { type: "text", text: "For people without Pro, Kittycord tries to scrape the data from Last.fm. This may be less reliable than using your own API key." },
                        ],
                    },
                    {
                        type: "stack",
                        children: [
                            { type: "heading", title: "How to get an API key for free" },
                            { type: "text", text: "You can use the API key of other Last.fm apps, like Web Scrobbler, OpenScrobbler, fmbot, etc." },
                            { type: "text", text: "Start logging into them, then look at the URL they open. And copy the value after api_key=" },
                            { type: "text", text: "The API key looks something like this: 03552f830bf9482684402edae8553301 (this one isn't real)" },
                            { type: "text", text: "These apps get special treatment by Last.fm, so you don't have to worry." },
                        ],
                    },
                    {
                        type: "stack",
                        children: [
                            { type: "heading", title: "How to create an API key" },
                            { type: "text", text: "Set Application name and Application description to anything and leave the rest blank." },
                            { type: "row", children: [{ type: "button", id: "mrp-create-key", label: "Create API Key", action: "create-key" }] },
                        ],
                    },
                ],
            };

        if (hasInvalidCustomInstance())
            return {
                type: "card",
                children: [
                    { type: "heading", title: "Invalid ListenBrainz compatible instance" },
                    { type: "text", text: "Provide both the API Base URL and the Instance Base URL for your custom ListenBrainz instance or switch back to ListenBrainz/Last.FM" },
                ],
            };

        return null;
    },

    onAboutAction(action: string) {
        if (action === "create-key") openExternal?.("https://www.last.fm/api/account/create");
    },

    start() {
        running = true;
        lastSentSignature = "";
        void updatePresence();
        updateInterval = setInterval(() => {
            void updatePresence();
        }, 16000);
    },

    stop() {
        running = false;
        if (updateInterval !== undefined) {
            clearInterval(updateInterval);
            updateInterval = undefined;
        }
        if (lastSentSignature && lastSentSignature !== "null") {
            pushPresence(null, true);
        }
        lastSentSignature = "";
        unusableUserApiKey = null;
        invalidateListenBrainzCache();
        assetCache.clear();
        appAssetMap = null;
        appAssetLoadPromise = null;
    },
});
