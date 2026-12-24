import { connectWs } from "@api/LocalSocket";
import { RestAPI } from "@api/RestAPI";
import { definePluginSettings, Settings } from "@api/Settings";
import { PresenceStore } from "@api/Stores";
import { Devs, EquicordDevs } from "@utils/constants";
import { log } from "@utils/Logger";
import { setLocalActivity, showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";
import { md5Hex } from "./md5";

const NameFormat = {
    StatusName: "status-name",
    ArtistFirst: "artist-first",
    SongFirst: "song-first",
    ArtistOnly: "artist",
    SongOnly: "song",
    AlbumName: "album",
} as const;

type ServiceKey = "abs" | "tosu" | "sfm" | "jf" | "gr" | "nd" | "px";

const SERVICE_TABS: ReadonlyArray<{ key: ServiceKey; label: string; enableKey: keyof typeof settings.store; }> = [
    { key: "abs", label: "AudioBookShelf", enableKey: "abs_enabled" },
    { key: "tosu", label: "osu!", enableKey: "tosu_enabled" },
    { key: "sfm", label: "stats.fm", enableKey: "sfm_enabled" },
    { key: "jf", label: "Jellyfin", enableKey: "jf_enabled" },
    { key: "gr", label: "Gensokyo Radio", enableKey: "gr_enabled" },
    { key: "nd", label: "Navidrome", enableKey: "nd_enabled" },
    { key: "px", label: "Plex", enableKey: "px_enabled" },
];

const SOCKET_IDS: Record<ServiceKey, string> = {
    abs: "RichPresence_ABS",
    tosu: "RichPresence_Tosu",
    sfm: "RichPresence_SFM",
    jf: "RichPresence_JF",
    gr: "RichPresence_GR",
    nd: "RichPresence_Navidrome",
    px: "RichPresence_Plex",
};

let selectedTab: ServiceKey = "abs";
let running = false;
let pollTimer: number | null = null;
let lastActivitySummary = "";
const activitySummaries = new Map<ServiceKey, string>();
let absToken: string | null = null;
type CoverCache = { key: string; expires: number; asset: Promise<string | undefined>; };
let absCover: CoverCache | undefined;
let jfCover: CoverCache | undefined;
const ndLastFmCache = new Map<string, string | null>();
let ndCurrentTrackId: string | undefined;
let ndStartTs: number | undefined;
let ndPauseTs: number | undefined;

let tosuSocket: ReturnType<typeof connectWs> | null = null;
let tosuReconnectTimer: number | null = null;
let tosuThrottleTimer: number | null = null;
let tosuIdleTimer: number | null = null;
let tosuInThrottle = false;

function formatDurationMs(ms: number): string {
    const totalSec = Math.max(0, Math.floor(ms / 1000));
    const h = Math.floor(totalSec / 3600);
    const m = Math.floor((totalSec % 3600) / 60);
    const s = totalSec % 60;
    const mm = h > 0 ? String(m).padStart(2, "0") : String(m);
    const ss = String(s).padStart(2, "0");
    return h > 0 ? `${h}:${mm}:${ss}` : `${mm}:${ss}`;
}

function normalizeUrl(raw: string): string | null {
    const trimmed = raw.trim();
    if (!trimmed) return null;
    const withScheme = /^https?:\/\//i.test(trimmed) ? trimmed : `https://${trimmed}`;
    try {
        const url = new URL(withScheme);
        if (url.username || url.password) return null;
        url.search = "";
        url.hash = "";
        return url.href.replace(/\/+$/, "");
    } catch {
        return null;
    }
}

function sendPresenceActivity(service: ServiceKey, activity: Record<string, any> | null): void {
    setLocalActivity?.(SOCKET_IDS[service], activity);
    if (activity) {
        const detail = [activity.details, activity.state].filter(Boolean).join(" - ");
        activitySummaries.set(service, detail ? `${activity.name}: ${detail}` : String(activity.name || "RichPresence"));
    } else {
        activitySummaries.delete(service);
    }
    lastActivitySummary = [...activitySummaries.values()].join(" | ");
}

function clearPresence(): void {
    for (const service of Object.keys(SOCKET_IDS) as ServiceKey[]) sendPresenceActivity(service, null);
}

async function resolveExternalAsset(appId: string, url: string): Promise<string | undefined> {
    const response = await RestAPI.post<Array<{ external_asset_path?: string; }>>({
        url: `/applications/${appId}/external-assets`,
        body: { urls: [url] },
    });
    const path = response.body?.[0]?.external_asset_path;
    return path ? `mp:${path}` : undefined;
}

// --- Service 1: Gensokyo Radio ---
async function pollGensokyoRadio(): Promise<Record<string, any> | null> {
    const res = await fetch("https://gensokyoradio.net/api/station/playing/");
    if (!res.ok) return null;
    const data = await res.json<any>();
    const title = data?.SONGINFO?.TITLE;
    if (!title) return null;
    const artist = data?.SONGINFO?.ARTIST || "";
    const album = data?.SONGINFO?.ALBUM || undefined;
    const start = Number(data?.SONGTIMES?.SONGSTART);
    const end = Number(data?.SONGTIMES?.SONGEND);
    return {
        application_id: "1253772057926303804",
        name: "Gensokyo Radio",
        details: title,
        state: artist || undefined,
        timestamps: Number.isFinite(start) && Number.isFinite(end) && start > 0 && end > 0
            ? { start: start * 1000, end: end * 1000 }
            : undefined,
        assets: {
            large_text: album,
            small_text: "Gensokyo Radio",
        },
        type: 2,
        flags: 1,
    };
}

// --- Service 2: stats.fm ---
async function pollStatsFm(): Promise<Record<string, any> | null> {
    const username = settings.store.sfm_username.trim();
    if (!username) return null;
    const appId = "1325126169179197500";
    const currentActivities = PresenceStore.getStatus()?.activities ?? [];
    if (settings.store.sfm_hideWithExternalRPC && currentActivities.some((a: any) => a?.application_id && a.application_id !== appId)) {
        return null;
    }
    if (settings.store.sfm_hideWithSpotify && currentActivities.some((a: any) => a?.type === 2 && a?.application_id !== appId)) {
        return null;
    }

    const res = await fetch(`https://api.stats.fm/api/v1/users/${encodeURIComponent(username)}/streams/current`);
    if (!res.ok) return null;
    const json = await res.json<any>();
    const track = json?.item?.track;
    if (!track?.name) return null;

    const artists = Array.isArray(track.artists) && track.artists.length
        ? track.artists[0]?.name ?? "Unknown"
        : "Unknown";
    const albums = Array.isArray(track.albums)
        ? track.albums.map((a: any) => a?.name).filter(Boolean).join(", ") || "Unknown"
        : "Unknown";
    const statusName = (() => {
        switch (settings.store.sfm_nameFormat) {
            case NameFormat.ArtistFirst: return `${artists} - ${track.name}`;
            case NameFormat.SongFirst: return `${track.name} - ${artists}`;
            case NameFormat.ArtistOnly: return artists;
            case NameFormat.SongOnly: return track.name;
            case NameFormat.AlbumName: return albums || settings.store.sfm_statusName;
            default: return settings.store.sfm_statusName || "Stats.fm";
        }
    })();

    const buttons: Array<{ label: string; url: string; }> = [];
    if (settings.store.sfm_shareUsername) {
        buttons.push({ label: "Stats.fm Profile", url: `https://stats.fm/${username}` });
    }
    if (settings.store.sfm_shareSong && track.id != null) {
        buttons.push({ label: "View Song", url: `https://stats.fm/track/${track.id}` });
    }

    return {
        application_id: appId,
        name: statusName,
        details: track.name,
        state: artists,
        assets: {
            large_text: albums || undefined,
            ...(settings.store.sfm_showLogo ? { small_text: "Stats.fm" } : {}),
        },
        buttons: buttons.length ? buttons.map(b => b.label) : undefined,
        metadata: buttons.length ? { button_urls: buttons.map(b => b.url) } : undefined,
        type: settings.store.sfm_useListeningStatus ? 2 : 0,
        flags: 1,
    };
}

// --- Service 3: Jellyfin ---
const JELLYFIN_APP_ID = "1381368130164625469";
const JELLYFIN_POSTER_URL = /^https:\/\/(?:image\.tmdb\.org\/t\/p\/|artworks\.thetvdb\.com\/banners\/|assets\.fanart\.tv\/fanart\/)[\w./%-]+$/i;

function resolveJellyfinCover(
    baseUrl: string,
    headers: Record<string, string>,
    item: { Id?: string; Type?: string; SeriesId?: string; AlbumId?: string; },
): Promise<string | undefined> {
    const [first, fallback] = item.Type === "Episode"
        ? (settings.store.jf_coverType === "series" ? [item.SeriesId, item.Id] : [item.Id, item.SeriesId])
        : [item.Type === "Audio" ? item.AlbumId : undefined, item.Id];
    const ids = [...new Set([first, fallback])].filter((id): id is string => typeof id === "string" && id.length > 0);
    if (!ids.length) return Promise.resolve(undefined);

    const key = JSON.stringify([baseUrl, ...ids]);
    if (jfCover?.key === key && jfCover.expires > Date.now()) return jfCover.asset;

    const asset = (async () => {
        for (const id of ids) {
            const res = await fetch(`${baseUrl}/Items/${encodeURIComponent(id)}/RemoteImages?type=Primary&limit=10`, { headers });
            if (!res.ok) continue;
            const { Images } = await res.json<{ Images?: { Url?: string; }[]; }>();
            const cover = Array.isArray(Images) && Images.find(image => image?.Url && JELLYFIN_POSTER_URL.test(image.Url))?.Url;
            if (!cover) continue;
            const proxy = await resolveExternalAsset(JELLYFIN_APP_ID, cover);
            if (proxy) return proxy;
        }
        return undefined;
    })().catch(() => undefined);
    jfCover = { key, expires: Date.now() + 5 * 60_000, asset };
    return asset;
}

async function pollJellyfin(report?: (message: string, success?: boolean) => void): Promise<Record<string, any> | null> {
    const baseUrl = normalizeUrl(settings.store.jf_serverUrl)?.replace(/\/web(?:\/index\.html)?$/i, "");
    const apiKey = settings.store.jf_apiKey.trim();
    const user = settings.store.jf_userId.trim().toLowerCase();
    if (!baseUrl || !apiKey || !user) {
        report?.("Enter a valid Jellyfin server URL, API key, and user ID or username.");
        return null;
    }
    if (baseUrl.startsWith("http://") && !/^http:\/\/(?:localhost|127\.0\.0\.1|\[::1\])(?::\d+)?(?:\/|$)/i.test(baseUrl)) {
        report?.("Use HTTPS for Jellyfin over the network. Plain HTTP is supported on localhost.");
        return null;
    }

    const headers = {
        Accept: "application/json",
        Authorization: `MediaBrowser Client="Kittycord", Device="Discord Phoenix", DeviceId="kittycord-rich-presence", Version="1.0", Token="${apiKey}"`,
    };
    const res = await fetch(`${baseUrl}/Sessions`, { headers });
    if (!res.ok) {
        report?.(res.status === 401 || res.status === 403
            ? `Jellyfin rejected the API key (HTTP ${res.status}).`
            : `Jellyfin's sessions endpoint returned HTTP ${res.status}. Check the server URL.`);
        return null;
    }
    const sessions = await res.json<any[]>().catch(() => null);
    if (!Array.isArray(sessions)) {
        report?.("The server did not return Jellyfin sessions. Check the server URL.");
        return null;
    }
    const userId = user.replaceAll("-", "");
    const matchesUser = (entry: { UserId?: string; UserName?: string; }) =>
        entry.UserId?.replaceAll("-", "").toLowerCase() === userId || entry.UserName?.toLowerCase() === user;
    const playback = sessions.filter(session => session?.NowPlayingItem
        && (matchesUser(session) || session.AdditionalUsers?.some(matchesUser)));
    const session = playback.find(session => !session.PlayState?.IsPaused) ?? playback[0];
    if (!session) {
        report?.("Jellyfin is reachable. Start playback on the configured account and check its user ID or username.");
        return null;
    }

    const item = session.NowPlayingItem;
    const playState = session.PlayState;
    const isPaused = Boolean(playState?.IsPaused);
    if (isPaused && !settings.store.jf_showPausedState) {
        report?.("Jellyfin detected paused playback. Enable Show When Paused to display it.");
        return null;
    }
    report?.("Jellyfin detected playback for the configured account.", true);

    const media = {
        name: item.Name || "Unknown",
        type: item.Type || "Unknown",
        artist: item.Artists?.[0] || item.AlbumArtist,
        album: item.Album,
        seriesName: item.SeriesName,
        seasonNumber: item.ParentIndexNumber as number | undefined,
        episodeNumber: item.IndexNumber as number | undefined,
        year: item.ProductionYear as number | undefined,
        duration: item.RunTimeTicks ? Math.floor(item.RunTimeTicks / 10000000) : undefined,
        position: playState?.PositionTicks != null ? Math.floor(playState.PositionTicks / 10000000) : undefined,
    };

    const privacy = settings.store.jf_privacyMode;
    const type = settings.store.jf_overrideType !== "off"
        ? parseInt(String(settings.store.jf_overrideType), 10)
        : (media.type === "Audio" ? 2 : 3);

    let appName: string;
    switch (settings.store.jf_nameDisplay || "default") {
        case "full":
            if (media.type === "Episode" && media.seriesName) {
                appName = privacy ? `${media.seriesName} - [Episode Hidden]` : `${media.seriesName} - ${media.name}`;
            } else if (media.type === "Audio") {
                appName = privacy ? "[Track Hidden]" : `${media.artist || "Unknown Artist"} - ${media.name}`;
            } else {
                appName = privacy ? "[Movie Hidden]" : media.name || "Jellyfin";
            }
            break;
        case "custom":
            appName = (settings.store.jf_customName || "{name} on Jellyfin")
                .replace(/\{name\}/g, privacy ? "[Title Hidden]" : media.name || "")
                .replace(/\{series\}/g, privacy ? "[Series Hidden]" : media.seriesName || "")
                .replace(/\{season\}/g, media.seasonNumber?.toString() || "")
                .replace(/\{episode\}/g, media.episodeNumber?.toString() || "")
                .replace(/\{artist\}/g, privacy ? "[Artist Hidden]" : media.artist || "")
                .replace(/\{album\}/g, privacy ? "[Album Hidden]" : media.album || "")
                .replace(/\{year\}/g, media.year?.toString() || "");
            break;
        default:
            appName = media.type === "Episode" && media.seriesName
                ? media.seriesName
                : (privacy ? "[Media Hidden]" : media.name || "Jellyfin");
            break;
    }

    let details = media.type === "Episode" && media.seriesName
        ? (privacy ? "Watching a TV Show" : media.seriesName)
        : (privacy ? "Watching Something" : media.name);
    if (isPaused) details += " - Paused";

    let state: string | undefined;
    if (media.type === "Episode" && media.seriesName) {
        const s = media.seasonNumber;
        const e = media.episodeNumber;
        const fmt = settings.store.jf_episodeFormat || "long";
        let ep = "";
        if (s != null && e != null) {
            if (fmt === "short") ep = `${s}x${String(e).padStart(2, "0")}`;
            else if (fmt === "fulltext") ep = `Season ${s} Episode ${e}`;
            else ep = `S${String(s).padStart(2, "0")}E${String(e).padStart(2, "0")}`;
        } else if (s != null) {
            ep = fmt === "fulltext" ? `Season ${s}` : `S${String(s).padStart(2, "0")}`;
        } else if (e != null) {
            ep = fmt === "fulltext" ? `Episode ${e}` : `E${String(e).padStart(2, "0")}`;
        }
        state = settings.store.jf_showEpisodeName && media.name && !privacy ? `${ep} - ${media.name}` : ep;
    } else if (privacy) {
        state = media.type === "Audio" ? "Listening to music" : (media.year ? "(????)" : undefined);
    } else {
        state = media.artist || (media.year ? `(${media.year})` : undefined);
    }

    if (isPaused) {
        const time = media.position != null && media.duration != null
            ? `${formatDurationMs(media.position * 1000)} / ${formatDurationMs(media.duration * 1000)}`
            : undefined;
        state = [state, time].filter(Boolean).join(" - ") || "Paused";
    }

    const now = Date.now();
    const timestamps = !isPaused && media.position != null && media.duration != null
        ? { start: now - media.position * 1000, end: now + (media.duration - media.position) * 1000 }
        : undefined;

    const cover = !privacy && !report ? await resolveJellyfinCover(baseUrl, headers, item) : undefined;
    return {
        application_id: JELLYFIN_APP_ID,
        name: appName,
        details,
        state: state || "something",
        assets: {
            large_image: settings.store.jf_privacyMode ? undefined : cover,
            large_text: media.seriesName || media.album || undefined,
        },
        timestamps,
        type,
        flags: 1,
    };
}

// --- Service 4: Plex ---
async function pollPlex(): Promise<Record<string, any> | null> {
    const baseUrl = normalizeUrl(settings.store.px_serverUrl);
    const token = settings.store.px_token.trim();
    const username = settings.store.px_username.trim();
    if (!baseUrl || !token || !username) return null;

    const res = await fetch(`${baseUrl}/status/sessions?X-Plex-Token=${encodeURIComponent(token)}`, {
        headers: { Accept: "application/json" },
    });
    if (!res.ok) return null;
    const data = await res.json<any>();
    const sessions: any[] = data?.MediaContainer?.Metadata ?? [];
    const mine = sessions.filter(s => s?.User?.title?.toLowerCase() === username.toLowerCase());
    const session = mine.find(s => s?.Player?.state === "playing") ?? mine[0];
    if (!session) return null;

    const isPaused = session.Player?.state !== "playing";
    if (isPaused && !settings.store.px_showPausedState) return null;

    const privacy = settings.store.px_privacyMode;
    const isEpisode = session.type === "episode";
    const isTrack = session.type === "track";
    const name = session.title || "Unknown";
    const position = session.viewOffset ?? 0;
    const duration = session.duration as number | undefined;

    let details: string;
    let state: string | undefined;
    if (privacy) {
        details = isTrack ? "Listening to music" : isEpisode ? "Watching a TV Show" : "Watching a Movie";
    } else if (isEpisode) {
        details = session.grandparentTitle || name;
        const se = `S${String(session.parentIndex ?? 0).padStart(2, "0")}E${String(session.index ?? 0).padStart(2, "0")}`;
        state = settings.store.px_showEpisodeName ? `${se} - ${name}` : se;
    } else if (isTrack) {
        details = name;
        state = session.originalTitle || session.grandparentTitle;
    } else {
        details = name;
        state = session.year ? `(${session.year})` : undefined;
    }

    if (isPaused) {
        details += " - Paused";
        const time = duration ? `${formatDurationMs(position)} / ${formatDurationMs(duration)}` : undefined;
        state = [state, time].filter(Boolean).join(" - ") || "Paused";
    }

    return {
        application_id: "1571314810077843628",
        name: privacy || isTrack ? "Plex" : isEpisode ? session.grandparentTitle || name : name,
        details,
        state: state || "Plex",
        assets: { large_text: privacy ? undefined : session.parentTitle },
        timestamps: !isPaused && duration
            ? { start: Date.now() - position, end: Date.now() + duration - position }
            : undefined,
        type: isTrack ? 2 : 3,
        flags: 1,
    };
}

// --- Service 5: Navidrome (Subsonic API) ---
function formatNavidromeString(tpl: string, track: Record<string, any>): string {
    return (tpl || "")
        .replaceAll("{song}", track.title ?? "")
        .replaceAll("{artist}", track.artist ?? "")
        .replaceAll("{album}", track.album ?? "")
        .replaceAll("{year}", track.year ? String(track.year) : "")
        .replaceAll("{quality}", track.suffix ? `${String(track.suffix).toUpperCase()}${track.bitRate ? ` ${track.bitRate}kbps` : ""}` : "");
}

async function pollNavidrome(): Promise<Record<string, any> | null> {
    const baseUrl = normalizeUrl(settings.store.nd_serverUrl);
    const username = settings.store.nd_username.trim();
    const password = settings.store.nd_password;
    if (!baseUrl || !username || !password) return null;

    const salt = Math.random().toString(36).substring(2, 8);
    const token = md5Hex(password + salt);
    const q = `u=${encodeURIComponent(username)}&t=${token}&s=${salt}&v=1.12.0&c=kittycord-rpc&f=json`;
    const res = await fetch(`${baseUrl}/rest/getNowPlaying?${q}`);
    if (!res.ok) return null;
    const data = await res.json<any>();
    const entries = data?.["subsonic-response"]?.nowPlaying?.entry;
    if (!Array.isArray(entries) || !entries.length) {
        ndCurrentTrackId = undefined;
        return null;
    }
    const track = entries.find((e: any) => e?.username?.toLowerCase() === username.toLowerCase());
    if (!track) return null;

    const isPaused = String(track.state || "").toLowerCase() === "paused";
    if (isPaused && settings.store.nd_hideOnPause) {
        ndPauseTs = undefined;
        return null;
    }

    const durationMs = (track.duration ?? 0) * 1000;
    if (track.id !== ndCurrentTrackId || !ndStartTs) {
        ndCurrentTrackId = track.id;
        const elapsedMs = track.positionMs ?? ((track.minutesAgo ?? 0) * 60 * 1000);
        ndStartTs = Date.now() - elapsedMs;
    } else if (track.positionMs !== undefined && !isPaused) {
        if (Math.abs((Date.now() - ndStartTs) - track.positionMs) > 2000) {
            ndStartTs = Date.now() - track.positionMs;
        }
    }
    if (isPaused) {
        ndPauseTs ??= Date.now();
    } else {
        ndPauseTs = undefined;
    }

    const endTs = ndStartTs + durationMs;
    if (!isPaused && durationMs > 0 && Date.now() >= endTs) return null;

    const actType = Number(settings.store.nd_activityType ?? 2);
    const isPlayingType = actType === 0;
    const name = !isPlayingType ? formatNavidromeString(settings.store.nd_nameString || "Navidrome", track) : "Navidrome";
    const details = formatNavidromeString(settings.store.nd_detailsString, track);
    let state = formatNavidromeString(settings.store.nd_stateString, track);
    if (isPaused) state = state ? `${state} (Paused)` : "Paused";

    const assets: Record<string, any> = {};
    if (settings.store.nd_showAlbum && settings.store.nd_largeTextString) {
        const largeText = formatNavidromeString(settings.store.nd_largeTextString, track);
        if (largeText) {
            if (isPlayingType) state = state ? `${state} • ${largeText}` : largeText;
            else assets.large_text = largeText;
        }
    }
    const albumArtMode = settings.store.nd_albumArtMode ?? "none";
    if (albumArtMode === "instance" && track.coverArt) {
        const artSalt = Math.random().toString(36).substring(2, 8);
        const artToken = md5Hex(password + artSalt);
        assets.large_image = `${baseUrl}/rest/getCoverArt?id=${encodeURIComponent(String(track.coverArt))}&u=${encodeURIComponent(username)}&t=${artToken}&s=${artSalt}&v=1.12.0&c=kittycord-rpc`;
    } else if (albumArtMode === "lastfm" && track.artist) {
        const apiKey = settings.store.nd_lastfmApiKey.trim() || "feff915bf5987580c9dc354d523dc6b9";
        const cacheKey = `${track.id}:${apiKey}`;
        let coverUrl: string | null = null;
        if (ndLastFmCache.has(cacheKey)) {
            coverUrl = ndLastFmCache.get(cacheKey) ?? null;
        } else {
            try {
                const artistEnc = encodeURIComponent(String(track.artist));
                let image: string | undefined;
                if (track.album) {
                    const albumEnc = encodeURIComponent(String(track.album));
                    const r = await fetch(`https://ws.audioscrobbler.com/2.0/?method=album.getinfo&api_key=${apiKey}&artist=${artistEnc}&album=${albumEnc}&format=json`);
                    if (r.ok) {
                        const j = await r.json<any>();
                        const imgs = j?.album?.image;
                        image = Array.isArray(imgs) && imgs.length ? imgs[imgs.length - 1]?.["#text"] : undefined;
                    }
                }
                if (!image && track.title) {
                    const titleEnc = encodeURIComponent(String(track.title));
                    const r = await fetch(`https://ws.audioscrobbler.com/2.0/?method=track.getinfo&api_key=${apiKey}&artist=${artistEnc}&track=${titleEnc}&format=json`);
                    if (r.ok) {
                        const j = await r.json<any>();
                        const imgs = j?.track?.album?.image;
                        image = Array.isArray(imgs) && imgs.length ? imgs[imgs.length - 1]?.["#text"] : undefined;
                    }
                }
                coverUrl = image || null;
            } catch {
                coverUrl = null;
            }
            ndLastFmCache.set(cacheKey, coverUrl);
        }
        if (coverUrl) assets.large_image = coverUrl;
    }
    if (settings.store.nd_showSmallImage) assets.small_text = "Navidrome";

    const statusDisplayMap: Record<string, number> = { off: 0, artist: 1, track: 2 };
    const appId = settings.store.nd_clientId.trim() || "1470554657506984069";

    return {
        application_id: appId,
        name: name || "Navidrome",
        details: details || undefined,
        state: state || undefined,
        status_display_type: statusDisplayMap[settings.store.nd_statusDisplayType] ?? 1,
        type: isPaused && !settings.store.nd_hideOnPause ? 0 : actType,
        flags: 1,
        timestamps: isPaused && !settings.store.nd_hideOnPause
            ? { start: ndPauseTs }
            : { start: ndStartTs, end: durationMs > 0 ? endTs : undefined },
        assets,
    };
}

// --- Service 6: AudioBookShelf ---
const ABS_APP_ID = "1381423044907503636";

type AudiobookMetadata = {
    title?: string;
    author?: string;
    authorName?: string;
    asin?: string;
    publisher?: string;
    series?: { name: string; }[];
};

function resolveAudiobookCover(baseUrl: string, token: string, media: AudiobookMetadata): Promise<string | undefined> {
    const asin = media.asin?.trim().toUpperCase();
    const title = media.title?.trim();
    const author = (media.author ?? media.authorName)?.trim();
    if (!asin && (!title || !author)) return Promise.resolve(undefined);

    const key = JSON.stringify([baseUrl, asin, title, author]);
    if (absCover?.key === key && absCover.expires > Date.now()) return absCover.asset;

    const asset = (async () => {
        const query = new URLSearchParams({ provider: "audible", title: asin || title || "", author: asin ? "" : author || "" });
        const res = await fetch(`${baseUrl}/api/search/books?${query}`, {
            headers: { Authorization: `Bearer ${token}` },
        });
        if (!res.ok) return;
        const books = await res.json<Array<{ asin?: string; title?: string; author?: string; cover?: string; }>>();
        if (!Array.isArray(books)) return;
        const book = books.find(book => book?.cover && (asin
            ? book.asin?.toUpperCase() === asin
            : book.title?.trim().toLowerCase() === title?.toLowerCase()
                && book.author?.trim().toLowerCase() === author?.toLowerCase()));
        if (!book?.cover || !/^https:\/\/m\.media-amazon\.com\/images\/I\/[\w.+%-]+$/i.test(book.cover)) return;
        return resolveExternalAsset(ABS_APP_ID, book.cover);
    })().catch(() => undefined);
    absCover = { key, expires: Date.now() + 5 * 60_000, asset };
    return asset;
}

async function pollAudioBookShelf(retried = false): Promise<Record<string, any> | null> {
    const baseUrl = normalizeUrl(settings.store.abs_serverUrl);
    const username = settings.store.abs_username.trim();
    const password = settings.store.abs_password;
    if (!baseUrl || !username || !password) return null;

    if (!absToken) {
        const loginRes = await fetch(`${baseUrl}/login`, {
            method: "POST",
            headers: { "Content-Type": "application/json" },
            body: JSON.stringify({ username, password }),
        });
        if (!loginRes.ok) return null;
        const loginData = await loginRes.json<any>();
        absToken = loginData?.user?.token ?? null;
        if (!absToken) return null;
    }

    const token = absToken;
    const res = await fetch(`${baseUrl}/api/me/listening-sessions`, {
        headers: { Authorization: `Bearer ${token}` },
    });
    if (res.status === 401) {
        absToken = null;
        if (!retried) return pollAudioBookShelf(true);
        return null;
    }
    if (!res.ok) return null;
    const data = await res.json<{ sessions?: any[]; }>();
    const active = (data?.sessions ?? []).find(s => s?.updatedAt && !s?.isFinished && Date.now() - s.updatedAt <= 30_000);

    const media: AudiobookMetadata | undefined = active?.mediaMetadata;
    if (!media) return null;
    const author = media.author || media.authorName || media.publisher;
    const series = media.series?.[0]?.name;
    const state = series && author ? `${series} • ${author}` : (author || "AudioBook");
    const timestamps = active.currentTime != null && active.duration != null
        ? {
            start: Date.now() - active.currentTime * 1000,
            end: Date.now() + (active.duration - active.currentTime) * 1000,
        }
        : undefined;

    return {
        application_id: ABS_APP_ID,
        name: "AudioBookShelf",
        details: media.title || "Unknown",
        state,
        assets: {
            large_image: await resolveAudiobookCover(baseUrl, token, media),
            large_text: series || author || undefined,
        },
        timestamps,
        type: 2,
        flags: 1,
    };
}

// --- Service 7: osu! (tosu via localSocket.connectWs) ---
const TOSU_GAME_STATES: Record<number, string> = {
    0: "Main Menu",
    1: "Edit",
    4: "Song Select (Edit)",
    5: "Song Select (Play)",
    6: "Select Drawings",
    9: "Busy",
    10: "Update",
    11: "Lobby",
    12: "Match Setup",
    13: "Select Multi",
    14: "Ranking Vs",
    15: "Online Selection",
    16: "Options Offset Wizard",
    17: "Ranking Tag Coop",
    18: "Ranking Team",
    19: "Beatmap Import",
    20: "Package Updater",
    21: "Benchmark",
    22: "Tourney",
    23: "Charts",
};

const TOSU_MODE_ASSETS: Record<number, { small_image: string; small_text: string; }> = {
    0: { small_image: "373370493127884800", small_text: "osu!" },
    1: { small_image: "373370519891738624", small_text: "osu!taiko" },
    2: { small_image: "373370543161999361", small_text: "osu!catch" },
    3: { small_image: "373370588703621136", small_text: "osu!mania" },
};

const TOSU_BANCHO_STATES: Record<number, string> = {
    0: "Idle", 1: "AFK", 2: "Playing", 3: "Editing", 4: "Modding",
    5: "Multiplayer", 6: "Watching", 7: "Testing", 8: "Submitting",
    9: "Paused", 10: "Lobby", 11: "Multiplaying", 12: "osu!direct",
};

function parseTosuMessage(raw: string): Record<string, any> | null {
    try {
        const json = JSON.parse(raw);
        if (json?.error || !json?.state || !json?.beatmap || !json?.profile) return null;
        const { state, session, profile, beatmap, play, resultsScreen } = json;
        const modeAsset = TOSU_MODE_ASSETS[profile?.mode?.number];
        const assets: Record<string, any> = modeAsset ? { ...modeAsset } : {};
        const activity: Record<string, any> = {
            application_id: "367827983903490050",
            name: "osu!",
            type: 0,
            assets,
            timestamps: session?.playTime != null ? { start: Date.now() - session.playTime } : undefined,
            flags: 1,
        };
        const stars = beatmap?.stats?.stars?.total?.toFixed?.(2) ?? "0.00";
        if (state.number === 2 && play) {
            const isPlaying = profile.banchoStatus?.number === 2;
            activity.type = isPlaying ? 0 : 3;
            const hideSelf = settings.store.tosu_privacyMode && play.playerName === profile.name;
            const player = isPlaying || hideSelf ? "" : `${play.playerName} | `;
            const mods = play.mods?.name ? `+${play.mods.name} ` : "";
            activity.name = `${player}${beatmap.artist} - ${beatmap.title} [${beatmap.version}] ${mods}(${beatmap.mapper}, ${stars}*)`;
            const isFc = play.hits?.[0] === 0 && play.hits?.sliderBreaks === 0;
            const combo = isFc ? `${play.combo?.current ?? 0}x` : `${play.combo?.current ?? 0}x/${play.combo?.max ?? 0}x`;
            const pp = isFc
                ? `${Math.round(play.pp?.current ?? 0)}pp`
                : `${Math.round(play.pp?.current ?? 0)}pp/${Math.round(play.pp?.fc ?? 0)}pp`;
            activity.details = `${(play.accuracy ?? 0).toFixed(2)}% | ${combo} | ${pp}`;
            activity.state = [
                play.hits?.[100] > 0 ? `${play.hits[100]}x100` : "",
                play.hits?.[50] > 0 ? `${play.hits[50]}x50` : "",
                play.hits?.[0] > 0 ? `${play.hits[0]}xMiss` : "",
                play.hits?.sliderBreaks > 0 ? `${play.hits.sliderBreaks}xSB` : "",
            ].filter(Boolean).join(" | ") || undefined;
        } else if (state.number === 7 && resultsScreen) {
            activity.type = 3;
            const mods = resultsScreen.mods?.name ? `+${resultsScreen.mods.name} ` : "";
            activity.name = `${resultsScreen.playerName} | ${beatmap.artist} - ${beatmap.title} [${beatmap.version}] ${mods}(${beatmap.mapper}, ${stars}*)`;
            const fc = resultsScreen.maxCombo === beatmap.stats?.maxCombo
                ? "FC"
                : `| ${resultsScreen.maxCombo}x/${beatmap.stats?.maxCombo ?? 0}x`;
            const pp = !resultsScreen.pp?.current
                ? ""
                : Math.round(resultsScreen.pp.current) === Math.round(resultsScreen.pp.fc)
                    ? `| ${Math.round(resultsScreen.pp.current)}pp`
                    : `| ${Math.round(resultsScreen.pp.current)}pp/${Math.round(resultsScreen.pp.fc)}pp`;
            activity.details = `${(resultsScreen.accuracy ?? 0).toFixed(2)}% ${fc} ${pp}`.trim();
            activity.state = [
                resultsScreen.hits?.[100] > 0 ? `${resultsScreen.hits[100]}x100` : "",
                resultsScreen.hits?.[50] > 0 ? `${resultsScreen.hits[50]}x50` : "",
                resultsScreen.hits?.[0] > 0 ? `${resultsScreen.hits[0]}xMiss` : "",
            ].filter(Boolean).join(" | ") || undefined;
        } else {
            activity.type = 2;
            const mods = play?.mods?.name ? `+${play.mods.name} ` : "";
            activity.name = `${beatmap.artist} - ${beatmap.title} [${beatmap.version}] ${mods}(${beatmap.mapper}, ${stars}*)`;
            activity.details = TOSU_GAME_STATES[state.number] ?? "Idle";
            activity.state = TOSU_BANCHO_STATES[profile.banchoStatus?.number] ?? undefined;
        }
        return activity;
    } catch {
        return null;
    }
}

function stopTosu(): void {
    if (tosuReconnectTimer !== null) {
        clearTimeout(tosuReconnectTimer);
        tosuReconnectTimer = null;
    }
    if (tosuThrottleTimer !== null) {
        clearTimeout(tosuThrottleTimer);
        tosuThrottleTimer = null;
    }
    if (tosuIdleTimer !== null) {
        clearTimeout(tosuIdleTimer);
        tosuIdleTimer = null;
    }
    tosuInThrottle = false;
    sendPresenceActivity("tosu", null);
    if (tosuSocket) {
        try { tosuSocket.close(); } catch { /* ignore */ }
        tosuSocket = null;
    }
}

function startTosu(): void {
    stopTosu();
    if (!running || !settings.store.servicesEnabled || !settings.store.tosu_enabled) return;
    const host = (settings.store.tosu_serverUrl || "127.0.0.1:24050").trim().replace(/^ws:\/\//i, "").replace(/\/$/, "");
    const url = `ws://${host}/websocket/v2`;
    try {
        tosuSocket = connectWs(url, {
            onMessage(data) {
                if (tosuInThrottle) return;
                tosuInThrottle = true;
                tosuThrottleTimer = setTimeout(() => { tosuInThrottle = false; }, 3000);
                if (tosuIdleTimer !== null) clearTimeout(tosuIdleTimer);
                tosuIdleTimer = setTimeout(() => sendPresenceActivity("tosu", null), 6000);
                sendPresenceActivity("tosu", parseTosuMessage(data));
            },
            onError() {
                tosuSocket?.close();
            },
            onClose() {
                tosuSocket = null;
                if (running && settings.store.servicesEnabled && settings.store.tosu_enabled) {
                    tosuReconnectTimer = setTimeout(startTosu, 5000);
                }
            },
        });
    } catch (err) {
        log.warn(`tosu connect failed: ${err instanceof Error ? err.message : String(err)}`);
    }
}

function computePollIntervalMs(): number {
    const intervals: number[] = [];
    if (settings.store.gr_enabled) intervals.push(Math.max(1, Number(settings.store.gr_refreshInterval) || 15) * 1000);
    if (settings.store.nd_enabled) intervals.push(Math.max(1, Number(settings.store.nd_refreshInterval) || 10) * 1000);
    if (settings.store.abs_enabled || settings.store.jf_enabled || settings.store.px_enabled) intervals.push(10_000);
    if (settings.store.sfm_enabled) intervals.push(16_000);
    return intervals.length ? Math.min(...intervals) : 15_000;
}

function schedulePollTimer(): void {
    if (pollTimer !== null) {
        clearInterval(pollTimer);
        pollTimer = null;
    }
    if (!running || !settings.store.servicesEnabled) return;
    pollTimer = setInterval(() => {
        void pollActiveService(false);
    }, computePollIntervalMs());
}

function syncServices(): void {
    if (!running) return;
    if (!settings.store.servicesEnabled) {
        if (pollTimer !== null) {
            clearInterval(pollTimer);
            pollTimer = null;
        }
        stopTosu();
        if (lastActivitySummary) clearPresence();
        return;
    }
    if (settings.store.tosu_enabled) {
        if (!tosuSocket) startTosu();
    } else {
        stopTosu();
    }
    schedulePollTimer();
    void pollActiveService(false);
}

async function pollActiveService(notify: boolean): Promise<void> {
    if (!running || !settings.store.servicesEnabled) return;

    const pollers: Array<{ key: ServiceKey; enabled: boolean; fn: () => Promise<Record<string, any> | null>; }> = [
        { key: "abs", enabled: settings.store.abs_enabled, fn: () => pollAudioBookShelf(false) },
        { key: "sfm", enabled: settings.store.sfm_enabled, fn: pollStatsFm },
        { key: "jf", enabled: settings.store.jf_enabled, fn: pollJellyfin },
        { key: "px", enabled: settings.store.px_enabled, fn: pollPlex },
        { key: "nd", enabled: settings.store.nd_enabled, fn: pollNavidrome },
        { key: "gr", enabled: settings.store.gr_enabled, fn: pollGensokyoRadio },
    ];

    await Promise.all(pollers.map(async poller => {
        if (!poller.enabled) {
            sendPresenceActivity(poller.key, null);
            return;
        }
        try {
            const activity = await poller.fn();
            if (!running || !settings.store.servicesEnabled) return;
            sendPresenceActivity(poller.key, activity);
        } catch {
            sendPresenceActivity(poller.key, null);
        }
    }));

    if (notify) {
        showToast?.(lastActivitySummary ? `RPC: ${lastActivitySummary}` : "RichPresence: no active track from enabled services", lastActivitySummary ? "success" : "info");
    }
}

function renderTabFields(tab: ServiceKey): Equicord.UiNode[] {
    const s = settings.store;
    const textInput = (key: keyof typeof settings.store, label: string, placeholder: string, sensitive = false): Equicord.UiNode => ({
        type: "stack",
        gap: 4,
        children: [
            { type: "text", text: label, size: 12, color: "muted" },
            { type: "input", id: `rpc-in-${key}`, value: String(s[key] ?? ""), placeholder, sensitive, action: `set:${key}` },
        ],
    });
    const toggle = (key: keyof typeof settings.store, label: string, description?: string): Equicord.UiNode => ({
        type: "switch",
        id: `rpc-sw-${String(key)}`,
        label,
        description,
        value: Boolean(s[key]),
        action: `bool:${String(key)}`,
    });
    const select = (key: keyof typeof settings.store, label: string, options: ReadonlyArray<{ label: string; value: string; }>): Equicord.UiNode => ({
        type: "stack",
        gap: 4,
        children: [
            { type: "text", text: label, size: 12, color: "muted" },
            { type: "select", id: `rpc-sel-${String(key)}`, value: String(s[key] ?? options[0]?.value ?? ""), options, action: `sel:${String(key)}` },
        ],
    });
    const slider = (key: keyof typeof settings.store, label: string, markers: readonly number[]): Equicord.UiNode => ({
        type: "stack",
        gap: 4,
        children: [
            { type: "text", text: label, size: 12, color: "muted" },
            { type: "slider", id: `rpc-sel-${String(key)}`, value: Number(s[key]), markers, action: `sel:${String(key)}` },
        ],
    });

    switch (tab) {
        case "abs":
            return [
                toggle("abs_enabled", "Enable AudioBookShelf", "Display currently playing audiobooks."),
                textInput("abs_serverUrl", "Server URL", "https://abs.example.com"),
                textInput("abs_username", "Username", "AudioBookShelf username"),
                textInput("abs_password", "Password", "AudioBookShelf password", true),
            ];
        case "tosu":
            return [
                toggle("tosu_enabled", "Enable osu! (tosu)", "Connect to local tosu WebSocket."),
                textInput("tosu_serverUrl", "Server URL", "127.0.0.1:24050"),
                toggle("tosu_privacyMode", "Privacy Mode", "Hides your username inside the presence."),
            ];
        case "sfm":
            return [
                toggle("sfm_enabled", "Enable stats.fm", "Show currently playing track via stats.fm."),
                textInput("sfm_username", "Username", "stats.fm username"),
                textInput("sfm_statusName", "Custom Status Text", "Stats.fm"),
                select("sfm_nameFormat", "Name Format", [
                    { label: "Use custom status name", value: NameFormat.StatusName },
                    { label: "Use format 'artist - song'", value: NameFormat.ArtistFirst },
                    { label: "Use format 'song - artist'", value: NameFormat.SongFirst },
                    { label: "Use artist name only", value: NameFormat.ArtistOnly },
                    { label: "Use song name only", value: NameFormat.SongOnly },
                    { label: "Use album name", value: NameFormat.AlbumName },
                ]),
                select("sfm_missingArt", "Missing Art Fallback", [
                    { label: "Use large Stats.fm logo", value: "StatsFmLogo" },
                    { label: "Use generic placeholder", value: "placeholder" },
                ]),
                toggle("sfm_useListeningStatus", "Show Listening Status"),
                toggle("sfm_showLogo", "Show Stats.fm Logo"),
                toggle("sfm_shareUsername", "Show Profile Link"),
                toggle("sfm_shareSong", "Show Song Link"),
                toggle("sfm_hideWithSpotify", "Hide With Spotify"),
                toggle("sfm_hideWithExternalRPC", "Hide With External RPC"),
                toggle("sfm_alwaysHideArt", "Disable Album Art"),
            ];
        case "jf":
            return [
                toggle("jf_enabled", "Enable Jellyfin", "Show what you're playing on Jellyfin."),
                textInput("jf_serverUrl", "Server URL", "https://jellyfin.example.com"),
                textInput("jf_apiKey", "API Key", "Jellyfin API key", true),
                textInput("jf_userId", "User ID or Username", "Jellyfin user ID or username"),
                { type: "button", id: "rpc-jf-check", label: "Check Playback", variant: "secondary", action: "check:jf" },
                select("jf_nameDisplay", "Name Display", [
                    { label: "Series/Movie Name", value: "default" },
                    { label: "Series - Episode/Track/Movie Name", value: "full" },
                    { label: "Custom", value: "custom" },
                ]),
                textInput("jf_customName", "Custom Name Template", "{name} on Jellyfin"),
                select("jf_coverType", "Cover Type", [
                    { label: "Series Cover", value: "series" },
                    { label: "Episode Cover", value: "episode" },
                ]),
                select("jf_episodeFormat", "Episode Format", [
                    { label: "S01E01", value: "long" },
                    { label: "1x01", value: "short" },
                    { label: "Season 1 Episode 1", value: "fulltext" },
                ]),
                select("jf_overrideType", "Override Presence Type", [
                    { label: "Off", value: "off" },
                    { label: "Listening", value: "2" },
                    { label: "Playing", value: "0" },
                    { label: "Streaming", value: "1" },
                    { label: "Watching", value: "3" },
                ]),
                toggle("jf_showEpisodeName", "Show Episode Name"),
                toggle("jf_showPausedState", "Show When Paused"),
                toggle("jf_privacyMode", "Privacy Mode"),
            ];
        case "gr":
            return [
                toggle("gr_enabled", "Enable Gensokyo Radio", "Discord rich presence for Gensokyo Radio."),
                slider("gr_refreshInterval", "Refresh Interval (seconds)", [1, 2, 2.5, 3, 5, 10, 15]),
            ];
        case "nd":
            return [
                toggle("nd_enabled", "Enable Navidrome", "Show what you're listening to via Navidrome."),
                textInput("nd_serverUrl", "Server URL", "https://navidrome.example.com"),
                textInput("nd_username", "Username", "Navidrome username"),
                textInput("nd_password", "Password", "Navidrome password", true),
                textInput("nd_clientId", "Client ID (optional)", "1470554657506984069"),
                select("nd_albumArtMode", "Album Art Mode", [
                    { label: "None", value: "none" },
                    { label: "Navidrome Instance (Exposes Server URL, no auth sent)", value: "instance" },
                    { label: "Last.fm API (Sends track metadata to Last.fm)", value: "lastfm" },
                ]),
                ...(s.nd_albumArtMode === "lastfm"
                    ? [textInput("nd_lastfmApiKey", "Last.fm API Key (optional)", "Last.fm API key", true)]
                    : []),
                select("nd_activityType", "Activity Type", [
                    { label: "Listening", value: "2" },
                    { label: "Playing", value: "0" },
                    { label: "Watching", value: "3" },
                ]),
                select("nd_statusDisplayType", "Status Display Type", [
                    { label: "Don't show", value: "off" },
                    { label: "Show artist name", value: "artist" },
                    { label: "Show track name", value: "track" },
                ]),
                textInput("nd_nameString", "Activity Name Format", "Navidrome"),
                textInput("nd_detailsString", "Details Format", "{song}"),
                textInput("nd_stateString", "State Format", "{artist}"),
                textInput("nd_largeTextString", "Large Text Format", "{album}"),
                slider("nd_refreshInterval", "Refresh Interval (seconds)", [1, 2, 5, 10, 15]),
                toggle("nd_showAlbum", "Show Album"),
                toggle("nd_showSmallImage", "Show Small Image"),
                toggle("nd_hideOnPause", "Hide On Pause"),
            ];
        case "px":
            return [
                toggle("px_enabled", "Enable Plex", "Show what you're playing on Plex."),
                textInput("px_serverUrl", "Server URL", "https://1-2-3-4.abc123.plex.direct:32400"),
                textInput("px_token", "Plex Token", "X-Plex-Token", true),
                textInput("px_username", "Plex Username", "Plex username"),
                toggle("px_showEpisodeName", "Show Episode Name"),
                toggle("px_showCover", "Show Cover Art"),
                toggle("px_showPausedState", "Show When Paused"),
                toggle("px_privacyMode", "Privacy Mode"),
            ];
    }
}

const settings = definePluginSettings({
    servicesEnabled: {
        description: "Enable rich presence services.",
        type: OptionType.BOOLEAN,
        default: true,
        restartNeeded: false,
        onChange: () => syncServices(),
    },
    serviceSettings: {
        type: OptionType.COMPONENT,
        description: "Service configuration.",
        render(): Equicord.UiNode {
            return {
                type: "stack",
                gap: 8,
                children: [
                    {
                        type: "row",
                        gap: 6,
                        wrap: true,
                        children: SERVICE_TABS.map(tab => {
                            const active = selectedTab === tab.key;
                            const on = Boolean(settings.store[tab.enableKey]);
                            return {
                                type: "button" as const,
                                id: `rpc-tab-${tab.key}`,
                                label: `${on ? "● " : ""}${tab.label}`,
                                variant: active ? ("primary" as const) : ("secondary" as const),
                                active,
                                action: `tab:${tab.key}`,
                            };
                        }),
                    },
                    {
                        type: "card",
                        gap: 8,
                        padding: 10,
                        bordered: true,
                        children: renderTabFields(selectedTab),
                    },
                    {
                        type: "text",
                        text: lastActivitySummary || "No active RichPresence broadcast yet.",
                        color: "muted",
                    },
                ],
            };
        },
        onAction(action, value) {
            if (action === "check:jf") {
                void pollJellyfin((message, success) => showToast?.(message, success ? "success" : "info"))
                    .catch(() => showToast?.("Could not connect to Jellyfin. Check the server URL and connection.", "danger"));
                return;
            }
            if (action.startsWith("tab:")) {
                const k = action.slice(4) as ServiceKey;
                if (SERVICE_TABS.some(t => t.key === k)) selectedTab = k;
                return;
            }
            if (action.startsWith("set:")) {
                const key = action.slice(4);
                (settings.store as Record<string, unknown>)[key] = value ?? "";
                if (key === "abs_serverUrl" || key === "abs_username" || key === "abs_password") {
                    absToken = null;
                    absCover = undefined;
                }
                if (key === "jf_serverUrl" || key === "jf_apiKey") jfCover = undefined;
                if (key === "tosu_serverUrl" && settings.store.tosu_enabled) startTosu();
                return;
            }
            if (action.startsWith("bool:")) {
                const key = action.slice(5);
                const next = !Boolean((settings.store as Record<string, unknown>)[key]);
                (settings.store as Record<string, unknown>)[key] = next;
                syncServices();
                return;
            }
            if (action.startsWith("sel:")) {
                const key = action.slice(4);
                const raw = value ?? "";
                if (key === "gr_refreshInterval" || key === "nd_refreshInterval" || key === "nd_activityType") {
                    const num = Number(raw);
                    if (!Number.isNaN(num)) (settings.store as Record<string, unknown>)[key] = num;
                } else {
                    (settings.store as Record<string, unknown>)[key] = raw;
                }
                syncServices();
            }
        },
    },
    abs_enabled: { description: "Enable AudioBookShelf presence.", type: OptionType.BOOLEAN, default: false, hidden: true, onChange: () => syncServices() },
    tosu_enabled: { description: "Enable osu! (tosu) presence.", type: OptionType.BOOLEAN, default: false, hidden: true, onChange: () => syncServices() },
    sfm_enabled: { description: "Enable stats.fm presence.", type: OptionType.BOOLEAN, default: false, hidden: true, onChange: () => syncServices() },
    jf_enabled: { description: "Enable Jellyfin presence.", type: OptionType.BOOLEAN, default: false, hidden: true, onChange: () => syncServices() },
    gr_enabled: { description: "Enable Gensokyo Radio presence.", type: OptionType.BOOLEAN, default: false, hidden: true, onChange: () => syncServices() },
    nd_enabled: { description: "Enable Navidrome presence.", type: OptionType.BOOLEAN, default: false, hidden: true, onChange: () => syncServices() },
    px_enabled: { description: "Enable Plex presence.", type: OptionType.BOOLEAN, default: false, hidden: true, onChange: () => syncServices() },
    abs_serverUrl: { description: "AudioBookShelf server URL.", type: OptionType.STRING, default: "", hidden: true },
    abs_username: { description: "AudioBookShelf username.", type: OptionType.STRING, default: "", hidden: true },
    abs_password: { description: "AudioBookShelf password.", type: OptionType.STRING, default: "", hidden: true },
    sfm_username: { description: "Stats.fm username.", type: OptionType.STRING, default: "", hidden: true },
    sfm_shareUsername: { description: "Show link to stats.fm profile.", type: OptionType.BOOLEAN, default: false, hidden: true },
    sfm_shareSong: { description: "Show link to song on stats.fm.", type: OptionType.BOOLEAN, default: true, hidden: true },
    sfm_hideWithSpotify: { description: "Hide stats.fm presence if Spotify is running.", type: OptionType.BOOLEAN, default: false, hidden: true },
    sfm_hideWithExternalRPC: { description: "Hide stats.fm presence if an external RPC is running.", type: OptionType.BOOLEAN, default: false, hidden: true },
    sfm_statusName: { description: "Custom status text.", type: OptionType.STRING, default: "Stats.fm", hidden: true },
    sfm_nameFormat: {
        description: "Name format.",
        type: OptionType.SELECT,
        options: [
            { label: "Use custom status name", value: NameFormat.StatusName, default: true },
            { label: "Use format 'artist - song'", value: NameFormat.ArtistFirst },
            { label: "Use format 'song - artist'", value: NameFormat.SongFirst },
            { label: "Use artist name only", value: NameFormat.ArtistOnly },
            { label: "Use song name only", value: NameFormat.SongOnly },
            { label: "Use album name", value: NameFormat.AlbumName },
        ],
        hidden: true,
    },
    sfm_useListeningStatus: { description: "Show listening status.", type: OptionType.BOOLEAN, default: true, hidden: true },
    sfm_missingArt: {
        description: "Fallback when art is missing.",
        type: OptionType.SELECT,
        options: [
            { label: "Use large Stats.fm logo", value: "StatsFmLogo", default: true },
            { label: "Use generic placeholder", value: "placeholder" },
        ],
        hidden: true,
    },
    sfm_showLogo: { description: "Show Stats.fm logo next to album art.", type: OptionType.BOOLEAN, default: true, hidden: true },
    sfm_alwaysHideArt: { description: "Disable downloading album art.", type: OptionType.BOOLEAN, default: false, hidden: true },
    tosu_serverUrl: { description: "tosu domain URL.", type: OptionType.STRING, default: "", hidden: true },
    tosu_privacyMode: { description: "Privacy Mode", type: OptionType.BOOLEAN, default: false, hidden: true },
    jf_serverUrl: { description: "Jellyfin server URL.", type: OptionType.STRING, default: "", hidden: true },
    jf_apiKey: { description: "Jellyfin API key.", type: OptionType.STRING, default: "", hidden: true },
    jf_userId: { description: "Jellyfin user ID or username.", type: OptionType.STRING, default: "", hidden: true },
    jf_nameDisplay: {
        description: "Name display format.",
        type: OptionType.SELECT,
        options: [
            { label: "Series/Movie Name", value: "default", default: true },
            { label: "Series - Episode/Track/Movie Name", value: "full" },
            { label: "Custom", value: "custom" },
        ],
        hidden: true,
    },
    jf_customName: { description: "Custom name template.", type: OptionType.STRING, default: "", hidden: true },
    jf_coverType: {
        description: "Cover type for TV shows.",
        type: OptionType.SELECT,
        options: [
            { label: "Series Cover", value: "series", default: true },
            { label: "Episode Cover", value: "episode" },
        ],
        hidden: true,
    },
    jf_episodeFormat: {
        description: "Episode number format.",
        type: OptionType.SELECT,
        options: [
            { label: "S01E01", value: "long", default: true },
            { label: "1x01", value: "short" },
            { label: "Season 1 Episode 1", value: "fulltext" },
        ],
        hidden: true,
    },
    jf_showEpisodeName: { description: "Show episode name after season/episode info.", type: OptionType.BOOLEAN, default: false, hidden: true },
    jf_overrideType: {
        description: "Override rich presence type.",
        type: OptionType.SELECT,
        options: [
            { label: "Off", value: "off", default: true },
            { label: "Listening", value: "2" },
            { label: "Playing", value: "0" },
            { label: "Streaming", value: "1" },
            { label: "Watching", value: "3" },
        ],
        hidden: true,
    },
    jf_showPausedState: { description: "Show presence when media is paused.", type: OptionType.BOOLEAN, default: true, hidden: true },
    jf_privacyMode: { description: "Hide media details.", type: OptionType.BOOLEAN, default: false, hidden: true },
    px_serverUrl: { description: "Plex server URL.", type: OptionType.STRING, default: "", hidden: true },
    px_token: { description: "Plex token.", type: OptionType.STRING, default: "", hidden: true },
    px_username: { description: "Plex username to show sessions for.", type: OptionType.STRING, default: "", hidden: true },
    px_showEpisodeName: { description: "Show episode name after season/episode info.", type: OptionType.BOOLEAN, default: true, hidden: true },
    px_showCover: { description: "Show cover art. Your Plex token is sent to Discord in the image URL.", type: OptionType.BOOLEAN, default: false, hidden: true },
    px_showPausedState: { description: "Show presence when media is paused.", type: OptionType.BOOLEAN, default: true, hidden: true },
    px_privacyMode: { description: "Hide media details.", type: OptionType.BOOLEAN, default: false, hidden: true },
    gr_refreshInterval: { description: "Refresh interval in seconds.", type: OptionType.SLIDER, markers: [1, 2, 2.5, 3, 5, 10, 15], default: 15, hidden: true },
    nd_serverUrl: { description: "Navidrome Server URL (e.g. https://navidrome.example.com)", type: OptionType.STRING, default: "", hidden: true },
    nd_username: { description: "Navidrome Username", type: OptionType.STRING, default: "", hidden: true },
    nd_password: { description: "Navidrome Password", type: OptionType.STRING, default: "", hidden: true },
    nd_clientId: { description: "Optional Discord Application Client ID", type: OptionType.STRING, default: "", hidden: true },
    nd_showSmallImage: { description: "Show Navidrome logo in bottom right of album art.", type: OptionType.BOOLEAN, default: false, hidden: true },
    nd_showAlbum: { description: "Show album name in presence.", type: OptionType.BOOLEAN, default: true, hidden: true },
    nd_albumArtMode: {
        description: "How to fetch album art.",
        type: OptionType.SELECT,
        options: [
            { label: "None", value: "none", default: true },
            { label: "Navidrome Instance (Exposes Server URL to Discord, no auth sent)", value: "instance" },
            { label: "Last.fm API (Sends track metadata to Last.fm)", value: "lastfm" },
        ],
        hidden: true,
    },
    nd_lastfmApiKey: { description: "Optional Last.fm API Key", type: OptionType.STRING, default: "", hidden: true },
    nd_refreshInterval: { description: "Refresh interval in seconds.", type: OptionType.SLIDER, markers: [1, 2, 5, 10, 15], default: 10, hidden: true },
    nd_activityType: {
        type: OptionType.SELECT,
        description: "Which type of activity",
        options: [
            { label: "Listening", value: 2, default: true },
            { label: "Playing (Fixes hidden lines)", value: 0 },
            { label: "Watching", value: 3 },
        ],
        hidden: true,
    },
    nd_nameString: { type: OptionType.STRING, description: "Activity name format string", default: "Navidrome", hidden: true },
    nd_detailsString: { type: OptionType.STRING, description: "Activity details format string", default: "{song}", hidden: true },
    nd_stateString: { type: OptionType.STRING, description: "Activity state format string", default: "{artist}", hidden: true },
    nd_largeTextString: { type: OptionType.STRING, description: "Activity large text format string", default: "{album}", hidden: true },
    nd_statusDisplayType: {
        description: "Show the track / artist name in the member list",
        type: OptionType.SELECT,
        options: [
            { label: "Don't show (shows generic listening message)", value: "off" },
            { label: "Show artist name", value: "artist", default: true },
            { label: "Show track name", value: "track" },
        ],
        hidden: true,
    },
    nd_hideOnPause: { description: "Hide Rich Presence when music is paused", type: OptionType.BOOLEAN, default: true, hidden: true },
});

definePlugin({
    name: "RichPresence",
    description: "Unified rich presence hub for AudioBookShelf, osu!, stats.fm, Jellyfin, Plex, Navidrome, and Gensokyo Radio.",
    tags: ["Activity"],
    authors: [EquicordDevs.vmohammad, Devs.AutumnVN, EquicordDevs.Crxa, Devs.SerStars, EquicordDevs.ZcraftElite, EquicordDevs.qouesm, Devs.RyanCaoDev, EquicordDevs.Prince527, Devs.creations, EquicordDevs.Star123451, EquicordDevs.dev0xz02],
    settings,

    start() {
        const target = Settings.plugins.RichPresence;
        if (!target._migrated) {
            const configured = Object.entries(settings.def).filter(([key, option]) => {
                if (!key.includes("_") || target[key] == null) return false;
                if ("default" in option) return target[key] !== option.default;
                if ("options" in option) return target[key] !== option.options.find(item => "default" in item && item.default)?.value;
                return false;
            });
            for (const [name, prefix, fields] of [
                ["AudioBookShelfRichPresence", "abs", ["serverUrl", "username", "password"]],
                ["StatsfmPresence", "sfm", ["username", "shareUsername", "shareSong", "hideWithSpotify", "hideWithExternalRPC", "statusName", "nameFormat", "useListeningStatus", "missingArt", "showStatsFmLogo", "alwaysHideArt"]],
                ["JellyfinRichPresence", "jf", ["serverUrl", "apiKey", "userId", "nameDisplay", "customName", "coverType", "episodeFormat", "showEpisodeName", "overrideRichPresenceType", "showPausedState", "privacyMode"]],
                ["GensokyoRadioRPC", "gr", ["refreshInterval"]],
                ["TosuRPC", "tosu", []],
            ] as const) {
                const source = Settings.plugins[name];
                if (!source || configured.some(([key]) => key.startsWith(prefix + "_"))) continue;
                if (source.enabled) target[prefix + "_enabled"] = true;
                for (const field of fields) {
                    const key = field === "showStatsFmLogo" ? "showLogo" : field === "overrideRichPresenceType" ? "overrideType" : field;
                    if (source[field] != null) target[prefix + "_" + key] = source[field];
                }
            }
            target._migrated = true;
        }
        running = true;
        absToken = null;
        syncServices();
    },

    stop() {
        running = false;
        if (pollTimer !== null) {
            clearInterval(pollTimer);
            pollTimer = null;
        }
        stopTosu();
        absToken = null;
        absCover = undefined;
        jfCover = undefined;
        ndLastFmCache.clear();
        ndCurrentTrackId = undefined;
        ndStartTs = undefined;
        ndPauseTs = undefined;
        if (lastActivitySummary) clearPresence();
    },
});
