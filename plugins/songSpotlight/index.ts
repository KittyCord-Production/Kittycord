import { playAudio } from "@api/AudioPlayer";
import { addProfileSection } from "@api/ProfileSections";
import { definePluginSettings } from "@api/Settings";
import * as Storage from "@api/Storage";
import { PresenceStore, UserStore } from "@api/Stores";
import { copyToClipboard, readClipboard } from "@utils/clipboard";
import { EquicordDevs } from "@utils/constants";
import { confirmAction } from "@utils/modal";
import { openExternal, showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const SONGS_KEY = "songs";
const SONG_LIMIT = 6;
const API_BASE = "https://dc.songspotlight.nexpid.xyz/";
const BASE_VOLUME = 0.35;

interface ApiSong {
    service: string;
    type: string;
    id: string;
}

let running = false;
let draftUrl = "";
let removeSection: (() => void) | null = null;
let activePlayer: Equicord.AudioPlayer | null = null;
let playingUrl: string | null = null;
const remoteCache = new Map<string, { urls: string[]; at: number; lastModified?: string }>();

function getSavedSongs(): string[] {
    const raw = Storage.get<string[]>(SONGS_KEY, []);
    return Array.isArray(raw) ? raw.filter(x => typeof x === "string" && x.trim().length > 0) : [];
}

function saveSongs(list: string[]) {
    Storage.set(SONGS_KEY, list.slice(0, SONG_LIMIT));
}

function isValidSongUrl(input: string): boolean {
    try {
        const u = new URL(input);
        return u.protocol === "https:" || u.protocol === "http:";
    } catch {
        return false;
    }
}

function apiSongToUrl(song: ApiSong): string | null {
    if (!song?.service || !song?.type || !song?.id) return null;
    switch (song.service) {
        case "spotify":
            return `https://open.spotify.com/${song.type}/${song.id}`;
        case "apple-music":
        case "appleMusic":
            return `https://music.apple.com/${song.type}/${song.id}`;
        case "soundcloud":
            return `https://soundcloud.com/${song.id}`;
        case "songlink":
            return `https://song.link/${song.id}`;
        default:
            return null;
    }
}

function effectivePreviewVolume(): number {
    return Math.max(0, Math.min(100, BASE_VOLUME * (Number(settings.store.previewVolume) || 0)));
}

function stopPreview() {
    if (activePlayer) {
        activePlayer.stop();
        activePlayer.delete();
        activePlayer = null;
    }
    playingUrl = null;
}

async function resolvePreviewAudioUrl(url: string): Promise<string | null> {
    if (/\.(?:mp3|m4a|ogg|wav)(?:\?|$)/i.test(url)) return url;
    try {
        const u = new URL(url);
        if (u.hostname.endsWith("apple.com")) {
            const trackId = u.searchParams.get("i") || /\/(\d+)(?:\/|$)/.exec(u.pathname)?.[1];
            if (trackId) {
                const res = await fetch(`https://itunes.apple.com/lookup?id=${encodeURIComponent(trackId)}`);
                if (res.ok) {
                    const json = await res.json();
                    const preview = json?.results?.[0]?.previewUrl;
                    if (typeof preview === "string" && preview.startsWith("https://")) return preview;
                }
            }
        }
    } catch {}
    return null;
}

function togglePreview(url: string) {
    if (playingUrl === url && activePlayer) {
        stopPreview();
        return;
    }
    stopPreview();
    playingUrl = url;
    resolvePreviewAudioUrl(url)
        .then(previewUrl => {
            if (!running || playingUrl !== url) return;
            if (!previewUrl) {
                playingUrl = null;
                showToast?.("No direct audio preview available for this link; opening externally.", "info");
                if (isValidSongUrl(url)) openExternal?.(url);
                return;
            }
            activePlayer = playAudio(previewUrl, { volume: effectivePreviewVolume() });
        })
        .catch(() => {
            if (playingUrl === url) playingUrl = null;
            showToast?.("Failed to play song preview!", "critical");
        });
}

function labelForUrl(url: string): string {
    try {
        const u = new URL(url);
        const host = u.hostname.replace(/^www\./, "");
        const path = u.pathname.length > 36 ? `${u.pathname.slice(0, 36)}…` : u.pathname;
        return `${host}${path}`;
    } catch {
        return url.slice(0, 48);
    }
}

async function fetchRemoteSongs(userId: string): Promise<string[]> {
    const cached = remoteCache.get(userId);
    if (cached && Date.now() - cached.at < 60_000) return cached.urls;
    try {
        const headers: Record<string, string> = {};
        if (cached?.lastModified) headers["If-Modified-Since"] = cached.lastModified;
        const res = await fetch(`${API_BASE}api/data/${encodeURIComponent(userId)}`, { headers });
        if (res.status === 304 && cached) {
            cached.at = Date.now();
            return cached.urls;
        }
        if (!res.ok) return cached?.urls ?? [];
        const data = await res.json();
        if (!Array.isArray(data)) return [];
        const urls = data
            .map((entry: any) => (typeof entry === "string" ? entry : apiSongToUrl(entry)))
            .filter((x): x is string => Boolean(x));
        if (running) {
            remoteCache.set(userId, {
                urls,
                at: Date.now(),
                lastModified: res.headers.get("Last-Modified") || cached?.lastModified,
            });
        }
        return urls;
    } catch {
        return cached?.urls ?? [];
    }
}

function showProfileSongsModal(displayName: string, ownProfile: boolean, songs: string[], spotify: any) {
    const limit = Math.max(1, Number(settings.store.profileSongsLimit) || 3);

    if (!songs.length && !spotify) {
        if (!ownProfile) {
            showToast?.("No track is available for this profile.", "info");
            return;
        }
        const clip = (readClipboard?.() || "").trim();
        if (isValidSongUrl(clip)) {
            confirmAction({
                title: "Song Spotlight",
                body: `No spotlight songs saved yet.\n\nAdd clipboard link to Song Spotlight?\n${clip}`,
                confirmText: "Add Song",
                onConfirm() {
                    saveSongs([clip]);
                    showToast?.("SongSpotlight: added song from clipboard.", "success");
                },
            });
        } else {
            showToast?.("SongSpotlight: no spotlight songs saved yet. Add links in plugin settings.", "info");
        }
        return;
    }

    const lines: string[] = [];
    if (spotify) {
        const track = [spotify.details, spotify.state].filter(Boolean).join(" — ");
        lines.push(`Now Playing (${spotify.name || "Listening"}): ${track || "Active track"}`);
        if (songs.length) lines.push("");
    }
    if (songs.length) {
        const shown = settings.store.collapseSongList ? SONG_LIMIT : limit;
        lines.push(`Spotlight Songs (${songs.length}):`);
        for (const s of songs.slice(0, shown)) {
            lines.push(`• ${s}`);
        }
        if (!settings.store.collapseSongList && songs.length > limit) {
            lines.push(`… and ${songs.length - limit} more saved.`);
        }
    }

    const firstUrl = songs[0];
    confirmAction({
        title: `Song Spotlight — ${displayName}`,
        body: lines.join("\n"),
        confirmText: firstUrl ? "Open First Song" : "Copy Track Info",
        onConfirm() {
            if (firstUrl) {
                copyToClipboard?.(firstUrl);
                if (isValidSongUrl(firstUrl)) openExternal?.(firstUrl);
                showToast?.("SongSpotlight: opened & copied spotlight song.", "success");
            } else if (spotify) {
                const track = [spotify.details, spotify.state].filter(Boolean).join(" — ");
                copyToClipboard?.(track || spotify.name || "Spotify");
                showToast?.("SongSpotlight: copied currently playing track.", "success");
            }
        },
    });
}

const settings = definePluginSettings({
    collapseSongList: {
        type: OptionType.BOOLEAN,
        description: "Collapses the song list on user profiles to a button which opens a separate menu",
        default: false,
    },
    profileSongsLimit: {
        type: OptionType.SLIDER,
        description: "How many songs are shown when initially clicking on a user",
        default: 3,
        markers: [1, 2, 3],
        disabled() { return this.store.collapseSongList; },
    },
    previewVolume: {
        type: OptionType.SLIDER,
        description: "Volume of song previews when played",
        markers: [0, 25, 50, 100],
        stickToMarkers: false,
        default: 100,
        onChange() {
            if (activePlayer) activePlayer.volume = effectivePreviewVolume();
        },
    },
    manager: {
        type: OptionType.COMPONENT,
        description: "Manage Song Spotlight tracks",
        render(): Equicord.UiNode {
            const songs = getSavedSongs();
            const songRows: Equicord.UiNode[] = songs.map((url, idx) => ({
                type: "row",
                gap: 6,
                justify: "between",
                children: [
                    { type: "text", text: `${idx + 1}. ${labelForUrl(url)}`, size: 12 },
                    {
                        type: "row",
                        gap: 4,
                        children: [
                            {
                                type: "button",
                                id: `ss-play-${idx}`,
                                label: playingUrl === url ? "Stop" : "Preview",
                                icon: playingUrl === url ? "icons/Stop.svg" : "icons/Play.svg",
                                variant: "secondary",
                                size: "small",
                                action: `play:${idx}`,
                            },
                            {
                                type: "button",
                                id: `ss-up-${idx}`,
                                label: "Up",
                                icon: "icons/ChevronSmallUp.svg",
                                variant: "secondary",
                                size: "small",
                                disabled: idx === 0,
                                action: `up:${idx}`,
                            },
                            {
                                type: "button",
                                id: `ss-down-${idx}`,
                                label: "Down",
                                icon: "icons/ChevronSmallDown.svg",
                                variant: "secondary",
                                size: "small",
                                disabled: idx === songs.length - 1,
                                action: `down:${idx}`,
                            },
                            {
                                type: "button",
                                id: `ss-open-${idx}`,
                                label: "Open",
                                icon: "icons/LinkExternalSmall.svg",
                                variant: "secondary",
                                size: "small",
                                action: `open:${idx}`,
                            },
                            {
                                type: "button",
                                id: `ss-rm-${idx}`,
                                label: "Remove",
                                variant: "danger_secondary",
                                size: "small",
                                action: `remove:${idx}`,
                            },
                        ],
                    },
                ],
            }));

            return {
                type: "card",
                gap: 8,
                padding: 10,
                bordered: true,
                children: [
                    {
                        type: "heading",
                        title: `Songs (${songs.length}/${SONG_LIMIT})`,
                        description: "Add Spotify, Apple Music, SoundCloud, or SongLink URLs to showcase on your profile.",
                    },
                    ...(songRows.length
                        ? songRows
                        : [{ type: "text" as const, text: "No spotlight songs saved yet.", size: 12, color: "muted" as const }]),
                    {
                        type: "input",
                        id: "ss-add-url",
                        value: draftUrl,
                        placeholder: "https://open.spotify.com/track/...",
                        action: "draft-url",
                    },
                    {
                        type: "row",
                        gap: 6,
                        wrap: true,
                        children: [
                            {
                                type: "button",
                                id: "ss-add",
                                label: "Add Song",
                                icon: "icons/Music.svg",
                                variant: "primary",
                                size: "small",
                                disabled: songs.length >= SONG_LIMIT,
                                action: "add-song",
                            },
                            {
                                type: "button",
                                id: "ss-copy",
                                label: "Copy to clipboard",
                                variant: "secondary",
                                size: "small",
                                disabled: songs.length === 0,
                                action: "copy",
                            },
                            {
                                type: "button",
                                id: "ss-import",
                                label: "Import from clipboard",
                                variant: "secondary",
                                size: "small",
                                action: "import",
                            },
                            {
                                type: "button",
                                id: "ss-clear",
                                label: "Delete songs",
                                variant: "danger",
                                size: "small",
                                disabled: songs.length === 0,
                                action: "clear",
                            },
                        ],
                    },
                ],
            };
        },
        onAction(action: string, value?: string) {
            if (action === "draft-url") {
                draftUrl = value ?? "";
                return;
            }
            if (action === "add-song") {
                const candidate = (value ?? draftUrl).trim();
                if (!candidate || !isValidSongUrl(candidate)) {
                    showToast?.("Invalid URL", "critical");
                    return;
                }
                const list = getSavedSongs();
                if (list.length >= SONG_LIMIT) {
                    showToast?.(`You can save at most ${SONG_LIMIT} songs.`, "warning");
                    return;
                }
                if (list.includes(candidate)) {
                    showToast?.("Song is already in your Spotlight.", "warning");
                    return;
                }
                list.push(candidate);
                saveSongs(list);
                draftUrl = "";
                showToast?.("Added song to Song Spotlight!", "success");
                return;
            }
            if (action.startsWith("play:")) {
                const idx = Number(action.slice(5));
                const url = getSavedSongs()[idx];
                if (url) togglePreview(url);
                return;
            }
            if (action.startsWith("up:")) {
                const idx = Number(action.slice(3));
                const list = getSavedSongs();
                if (idx > 0 && idx < list.length) {
                    const tmp = list[idx - 1];
                    list[idx - 1] = list[idx];
                    list[idx] = tmp;
                    saveSongs(list);
                }
                return;
            }
            if (action.startsWith("down:")) {
                const idx = Number(action.slice(5));
                const list = getSavedSongs();
                if (idx >= 0 && idx < list.length - 1) {
                    const tmp = list[idx + 1];
                    list[idx + 1] = list[idx];
                    list[idx] = tmp;
                    saveSongs(list);
                }
                return;
            }
            if (action.startsWith("open:")) {
                const idx = Number(action.slice(5));
                const url = getSavedSongs()[idx];
                if (url && isValidSongUrl(url)) openExternal?.(url);
                return;
            }
            if (action.startsWith("remove:")) {
                const idx = Number(action.slice(7));
                const list = getSavedSongs();
                if (idx >= 0 && idx < list.length) {
                    if (playingUrl === list[idx]) stopPreview();
                    list.splice(idx, 1);
                    saveSongs(list);
                }
                return;
            }
            if (action === "copy") {
                copyToClipboard?.(JSON.stringify(getSavedSongs()));
                showToast?.("Copied Song Spotlight data to clipboard!", "success");
                return;
            }
            if (action === "import") {
                const raw = (readClipboard?.() || "").trim();
                let parsed: unknown;
                try {
                    parsed = JSON.parse(raw);
                } catch {
                    showToast?.("No JSON in clipboard!", "critical");
                    return;
                }
                if (!Array.isArray(parsed)) {
                    showToast?.("Invalid Song Spotlight data in clipboard!", "critical");
                    return;
                }
                const urls = parsed
                    .map(entry => (typeof entry === "string" ? entry : apiSongToUrl(entry)))
                    .filter((u): u is string => Boolean(u && isValidSongUrl(u)))
                    .slice(0, SONG_LIMIT);
                if (!urls.length) {
                    showToast?.("Invalid Song Spotlight data in clipboard!", "critical");
                    return;
                }
                saveSongs(urls);
                showToast?.("Imported songs from clipboard!", "success");
                return;
            }
            if (action === "clear") {
                saveSongs([]);
                showToast?.("Successfully deleted songs!", "success");
            }
        },
    },
});

definePlugin({
    name: "SongSpotlight",
    description: "Show off songs on your profile",
    tags: ["Appearance", "Media"],
    authors: [EquicordDevs.nexpid],
    settings,

    start() {
        running = true;
        removeSection = addProfileSection("song-spotlight", {
            icon: "icons/Music.svg",
            label: "Song Spotlight",
            tooltip: "View spotlight tracks",
            onClick(event) {
                const targetId = event.userId || UserStore.getCurrentUser()?.id || "";
                const user = targetId ? UserStore.getUser(targetId) : undefined;
                const displayName = user?.global_name || user?.username || "Profile";
                const presence = targetId ? PresenceStore.getPresence(targetId) : undefined;
                const activities: any[] = Array.isArray(presence?.activities) ? presence.activities : [];
                const spotify = activities.find(a => a?.name === "Spotify" || a?.type === 2);

                const ownProfile = !targetId || targetId === UserStore.getCurrentUser()?.id;
                if (ownProfile) {
                    showProfileSongsModal(displayName, true, getSavedSongs(), spotify);
                } else {
                    fetchRemoteSongs(targetId)
                        .then(remote => {
                            if (running) showProfileSongsModal(displayName, false, remote, spotify);
                        })
                        .catch(() => {
                            if (running) showProfileSongsModal(displayName, false, [], spotify);
                        });
                }
            },
        });
    },

    stop() {
        running = false;
        removeSection?.();
        removeSection = null;
        stopPreview();
        remoteCache.clear();
        draftUrl = "";
    },

    gateway: {
        READY() {
            remoteCache.clear();
        },
    },
});
