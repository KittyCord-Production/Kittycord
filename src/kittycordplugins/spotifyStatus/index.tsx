/*
 * Kittycord, a Discord client mod
 * Copyright (c) 2025 Vendicated and contributors
 * SPDX-License-Identifier: GPL-3.0-or-later
 */

import { definePluginSettings } from "@api/Settings";
import { getUserSettingLazy } from "@api/UserSettings";
import { getLyrics } from "@equicordplugins/musicControls/spotify/lyrics/api";
import { LyricsData, SyncedLyric } from "@equicordplugins/musicControls/spotify/lyrics/providers/types";
import { SpotifyStore, Track } from "@equicordplugins/musicControls/spotify/SpotifyStore";
import definePlugin, { OptionType } from "@utils/types";
import { Activity } from "@vencord/discord-types";
import { ActivityFlags, ActivityStatusDisplayType, ActivityType } from "@vencord/discord-types/enums";
import { ApplicationAssetUtils, FluxDispatcher } from "@webpack/common";

interface CustomStatusValue {
    text: string;
    emojiId: string;
    emojiName: string;
    expiresAtMs: string;
    createdAtMs: string;
}

const CustomStatusSetting = getUserSettingLazy<CustomStatusValue | null>("status", "customStatus");

const APPLICATION_ID = "1580683662423494888";
const MAX_TEXT_LENGTH = 128;
const PAUSE_GRACE_MS = 30_000;
const MIN_WRITE_INTERVAL_MS = 5_000;

const settings = definePluginSettings({
    display: {
        type: OptionType.SELECT,
        description: "Where to show what you're listening to.",
        options: [
            { label: "Activity card on your profile", value: "activity", default: true },
            { label: "Custom status", value: "status" }
        ],
        onChange: () => clearAll()
    },
    statusText: {
        type: OptionType.SELECT,
        description: "What to show while Spotify plays. Lyrics update every few seconds.",
        options: [
            { label: "Artist and song", value: "track", default: true },
            { label: "Current lyric line", value: "lyrics" }
        ]
    },
    statusEmoji: {
        type: OptionType.STRING,
        description: "Emoji shown next to the status. Leave empty for none.",
        default: "🎵"
    },
    showGetKittycord: {
        type: OptionType.BOOLEAN,
        description: "Add a Get Kittycord button to the card.",
        default: false
    }
}, {
    statusEmoji: { hidden() { return this.store.display !== "status"; } },
    showGetKittycord: { hidden() { return this.store.display !== "activity"; } }
});

let overriding = false;
let saved: CustomStatusValue | null = null;
let activityShown = false;
let lastKey: string | null = null;
let lastTrackId: string | null = null;
let lyrics: LyricsData | null = null;
let lyricsId: string | null = null;
let cover: string | null = null;
let coverId: string | null = null;
let pausedSince: number | null = null;
let lastWriteAt = 0;
let timer: ReturnType<typeof setInterval> | null = null;

function clip(text: string): string {
    return text.length > MAX_TEXT_LENGTH ? text.slice(0, MAX_TEXT_LENGTH) : text;
}

function artistText(track: Track): string {
    return track.artists?.map(a => a.name).filter(Boolean).join(", ") ?? "";
}

function trackText(track: Track): string {
    const artists = artistText(track);
    return artists ? `${artists} - ${track.name}` : track.name;
}

function currentLyricText(data: LyricsData, positionMs: number): string | null {
    const lines = data.lyricsVersions[data.useLyric];
    if (!lines?.length) return null;

    const posSec = positionMs / 1000;
    let current: SyncedLyric | null = null;
    for (const line of lines) {
        if (line.time <= posSec) current = line;
        else break;
    }

    if (!current || posSec - current.time > 8) return null;
    return current.text;
}

function lyricLine(): string | null {
    if (settings.store.statusText !== "lyrics" || !lyrics) return null;
    return currentLyricText(lyrics, SpotifyStore.position);
}

async function refetchLyrics(track: Track | null) {
    if (settings.store.statusText !== "lyrics" || track?.id === lyricsId) return;

    lyricsId = track?.id ?? null;
    lyrics = null;
    if (!track) return;

    const { id } = track;
    const data = await getLyrics(track);
    if (lyricsId === id) lyrics = data;
}

async function refetchCover(track: Track | null) {
    if (settings.store.display !== "activity" || track?.id === coverId) return;

    coverId = track?.id ?? null;
    cover = null;
    if (!track) return;

    const { id } = track;
    const [asset] = await ApplicationAssetUtils.fetchAssetIds(APPLICATION_ID, [track.album?.image?.url || "kittycord"]);
    if (coverId === id) cover = asset ?? null;
}

function spotifyUrl(type: string, id: string | undefined): string | undefined {
    return id ? `https://open.spotify.com/${type}/${id}` : undefined;
}

function setActivity(activity: Activity | null) {
    FluxDispatcher.dispatch({ type: "LOCAL_ACTIVITY_UPDATE", activity, socketId: "SpotifyStatus" });
}

function buildActivity(track: Track): Activity {
    const start = Date.now() - SpotifyStore.position;
    const artists = artistText(track);
    const trackUrl = track.isLocal ? undefined : spotifyUrl("track", track.id);
    const album = track.album?.name;
    const buttons = settings.store.showGetKittycord ? [{ label: "Get Kittycord", url: "https://kittycord.dev" }] : [];

    return {
        application_id: APPLICATION_ID,
        name: clip(artists || track.name),
        type: ActivityType.LISTENING,
        flags: ActivityFlags.INSTANCE,
        status_display_type: ActivityStatusDisplayType.DETAILS,
        details: clip(track.name),
        details_url: trackUrl,
        state: clip(lyricLine() ?? artists) || undefined,
        state_url: spotifyUrl("artist", track.artists?.[0]?.id),
        timestamps: { start, end: start + track.duration },
        assets: cover ? {
            large_image: cover,
            large_text: album && album !== track.name ? album : undefined,
            large_url: spotifyUrl("album", track.album?.id)
        } : undefined,
        buttons: buttons.length ? buttons.map(b => b.label) : undefined,
        metadata: buttons.length ? { button_urls: buttons.map(b => b.url) } : undefined
    };
}

function write(track: Track, key: string, send: () => void) {
    if (key === lastKey) return;
    if (track.id === lastTrackId && Date.now() - lastWriteAt < MIN_WRITE_INTERVAL_MS) return;

    send();
    lastKey = key;
    lastTrackId = track.id;
    lastWriteAt = Date.now();
}

function showActivity(track: Track) {
    const activity = buildActivity(track);
    write(track, `${activity.details}|${activity.state}|${cover}`, () => {
        setActivity(activity);
        activityShown = true;
    });
}

function showStatus(track: Track) {
    if (!CustomStatusSetting) return;

    if (!overriding) {
        saved = CustomStatusSetting.getSetting() ?? null;
        overriding = true;
    }

    const text = clip(lyricLine() ?? trackText(track));
    write(track, text, () => CustomStatusSetting.updateSetting({
        text,
        emojiName: settings.store.statusEmoji || "",
        emojiId: "0",
        expiresAtMs: "0",
        createdAtMs: String(Date.now())
    }));
}

function clearActivity() {
    if (activityShown) setActivity(null);
    activityShown = false;
}

function restoreStatus() {
    if (overriding && CustomStatusSetting) CustomStatusSetting.updateSetting(saved);
    overriding = false;
}

function clearAll() {
    clearActivity();
    restoreStatus();
    lastKey = null;
    pausedSince = null;
}

function apply() {
    const { track } = SpotifyStore;

    if (!SpotifyStore.device?.is_active || track == null) {
        clearAll();
        return;
    }

    const asActivity = settings.store.display === "activity";

    if (!SpotifyStore.isPlaying) {
        pausedSince ??= Date.now();
        if (asActivity || Date.now() - pausedSince > PAUSE_GRACE_MS) clearAll();
        return;
    }
    pausedSince = null;

    if (asActivity) showActivity(track);
    else showStatus(track);
}

export default definePlugin({
    name: "SpotifyStatus",
    description: "Show your currently playing Spotify song, or its live lyrics, as an activity card or in your custom status.",
    authors: [{ name: "Kittycord", id: 0n }],
    tags: ["Activity", "Media"],
    dependencies: ["UserSettingsAPI"],
    searchTerms: ["spotify", "status", "now playing", "lyrics", "activity", "widget"],
    settings,

    flux: {
        async SPOTIFY_PLAYER_STATE(e: { track: Track | null; }) {
            lastKey = null;
            await Promise.all([refetchLyrics(e.track), refetchCover(e.track)]);
            apply();
        }
    },

    start() {
        const { track } = SpotifyStore;
        Promise.all([refetchLyrics(track), refetchCover(track)]).then(apply);
        timer = setInterval(apply, 2000);
    },

    stop() {
        if (timer) clearInterval(timer);
        timer = null;

        clearAll();
        saved = null;
        lyrics = null;
        lyricsId = null;
        cover = null;
        coverId = null;
        lastTrackId = null;
        lastWriteAt = 0;
    }
});
