import { findOption, OptionalMessageOption, sendBotMessage } from "@api/Commands";
import { PresenceStore, UserStore } from "@api/Stores";
import { Devs } from "@utils/constants";
import definePlugin from "@utils/types";

interface SpotifyTrackInfo {
    syncId: string | null;
    details?: string;
    state?: string;
    album?: string;
    albumId?: string;
    artistId?: string;
}

let selfId: string | null = null;
let currentTrack: SpotifyTrackInfo | null = null;

function extractSpotify(activities: unknown): SpotifyTrackInfo | null {
    if (!Array.isArray(activities)) return null;
    for (const act of activities) {
        if (act && act.type === 2 && (act.name === "Spotify" || act.id === "spotify:1")) {
            const albumId = typeof act.metadata?.album_id === "string" && act.metadata.album_id
                ? act.metadata.album_id
                : undefined;
            const artistId = Array.isArray(act.metadata?.artist_ids) && typeof act.metadata.artist_ids[0] === "string"
                ? act.metadata.artist_ids[0]
                : undefined;
            return {
                syncId: typeof act.sync_id === "string" && act.sync_id ? act.sync_id : null,
                details: typeof act.details === "string" ? act.details : undefined,
                state: typeof act.state === "string" ? act.state : undefined,
                album: typeof act.assets?.large_text === "string" ? act.assets.large_text : undefined,
                albumId,
                artistId,
            };
        }
    }
    return null;
}

function getActiveTrack(): SpotifyTrackInfo | null {
    if (currentTrack) return currentTrack;
    const fromStore = extractSpotify(PresenceStore.getStatus()?.activities);
    if (fromStore) currentTrack = fromStore;
    return fromStore;
}

function makeCommand(name: string, formatUrl: (track: SpotifyTrackInfo & { syncId: string }) => string): Equicord.Command {
    return {
        name,
        description: `Share your current Spotify ${name} in chat`,
        options: [OptionalMessageOption],
        execute(options, { channel }) {
            const track = getActiveTrack();
            if (!track) {
                sendBotMessage(channel.id, {
                    content: "You're not listening to any music.",
                });
                return;
            }

            if (track.syncId == null) {
                sendBotMessage(channel.id, {
                    content: "Failed to find the track on spotify.",
                });
                return;
            }

            const data = formatUrl(track as SpotifyTrackInfo & { syncId: string });
            const message = findOption<string>(options, "message");
            return { content: message ? `${message} ${data}` : data };
        },
    };
}

definePlugin({
    name: "SpotifyShareCommands",
    description: "Share your current Spotify track, album or artist via slash command (/track, /album, /artist)",
    authors: [Devs.katlyn],
    isVencord: true,
    tags: ["Media", "Commands"],

    start() {
        selfId = UserStore.getCurrentUser()?.id ?? null;
        currentTrack = extractSpotify(PresenceStore.getStatus()?.activities);
    },

    stop() {
        selfId = null;
        currentTrack = null;
    },

    gateway: {
        READY(data: { user?: { id?: string }; sessions?: { activities?: unknown }[] }) {
            selfId = data.user?.id ?? null;
            currentTrack = null;
            if (Array.isArray(data?.sessions)) {
                for (const s of data.sessions) {
                    const found = extractSpotify(s?.activities);
                    if (found) {
                        currentTrack = found;
                        return;
                    }
                }
            }
        },
        SESSIONS_REPLACE(data: { activities?: unknown }[] | { sessions?: { activities?: unknown }[] }) {
            const sessions = Array.isArray(data) ? data : data?.sessions;
            if (!Array.isArray(sessions)) return;
            for (const s of sessions) {
                const found = extractSpotify(s?.activities);
                if (found) {
                    currentTrack = found;
                    return;
                }
            }
            currentTrack = null;
        },
        PRESENCE_UPDATE(data: { user?: { id?: string }; activities?: unknown }) {
            const me = selfId ?? UserStore.getCurrentUser()?.id ?? null;
            if (me && data?.user?.id === me) {
                currentTrack = extractSpotify(data.activities);
            }
        },
    },

    gatewaySend: {
        PRESENCE_UPDATE(d: { activities?: unknown }) {
            if (Array.isArray(d?.activities)) {
                currentTrack = extractSpotify(d.activities);
            }
        },
    },

    commands: [
        makeCommand("track", track => `https://open.spotify.com/track/${track.syncId}`),
        makeCommand("album", track =>
            track.albumId
                ? `https://open.spotify.com/album/${track.albumId}`
                : track.album
                    ? `https://open.spotify.com/search/${encodeURIComponent(track.album)}`
                    : `https://open.spotify.com/track/${track.syncId}`),
        makeCommand("artist", track => {
            if (track.artistId) return `https://open.spotify.com/artist/${track.artistId}`;
            const artist = track.state?.split(";")[0]?.trim();
            return artist
                ? `https://open.spotify.com/search/${encodeURIComponent(artist)}`
                : `https://open.spotify.com/track/${track.syncId}`;
        }),
    ],
});
