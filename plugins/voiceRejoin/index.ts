import * as DataStore from "@api/DataStore";
import { sendGatewayPayload } from "@api/Gateway";
import { definePluginSettings } from "@api/Settings";
import * as Storage from "@api/Storage";
import { ChannelStore, GuildStore, UserStore, VoiceStateStore } from "@api/Stores";
import { EquicordDevs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

const STORAGE_KEY = "lastVoiceSession";
const CHANNEL_KEY = "VCLastVoiceChannel";
const SESSION_KEY = "VCLastVoiceChannelSession";

interface SavedSession {
    guildId: string | null;
    channelId: string;
    isDm: boolean;
    savedAt: number;
    selfMute?: boolean;
    selfDeaf?: boolean;
}

let generation = 0;
let selfId: string | null = null;
const dmChannels = new Set<string>();
const channelOccupants = new Map<string, Set<string>>();
let rejoinTimer: number | null = null;

const settings = definePluginSettings({
    rejoinDelay: {
        type: OptionType.SLIDER,
        description: "Set Delay before rejoining voice channel.",
        markers: [1, 2, 3, 4, 5, 6, 7, 8, 9, 10],
        default: 2,
    },
    rejoinTimeout: {
        type: OptionType.SLIDER,
        description: "Don't attempt to rejoin after this many seconds have passed since disconnecting.",
        markers: [5, 10, 15, 20, 25, 30, 35, 40, 45, 50, 55, 60, 65, 70, 75, 80, 85, 90, 95, 100, 105, 110, 115, 120],
        default: 30,
    },
    preventReconnectIfCallEnded: {
        type: OptionType.SELECT,
        description: "Do not reconnect if the call has ended or the voice channel is empty or does not exist.",
        options: [
            { label: "None", value: "none", default: false },
            { label: "DMs only", value: "dms", default: false },
            { label: "Servers only", value: "servers", default: false },
            { label: "DMs and Servers", value: "both", default: true },
        ],
    },
    applyOnlyToDms: {
        type: OptionType.BOOLEAN,
        description: "Only apply to DMs.",
        default: false,
    },
});

function saveSession(session: SavedSession) {
    Storage.set(STORAGE_KEY, session as unknown as Equicord.Json);
    void DataStore.setMany([
        [CHANNEL_KEY, { guildId: session.guildId, channelId: session.channelId, timestamp: session.savedAt }],
        [SESSION_KEY, true],
    ]);
}

function recordSession(vs: { channel_id?: string | null; guild_id?: string | null; self_mute?: boolean; self_deaf?: boolean }) {
    if (!vs.channel_id) return clearSession();
    saveSession({
        guildId: vs.guild_id ?? null,
        channelId: vs.channel_id,
        isDm: isDmChannel(vs.channel_id, vs.guild_id),
        savedAt: Date.now(),
        selfMute: Boolean(vs.self_mute),
        selfDeaf: Boolean(vs.self_deaf),
    });
}

function clearSession() {
    Storage.delete(STORAGE_KEY);
    void DataStore.set(SESSION_KEY, false);
}

function isDmChannel(channelId: string, guildId?: string | null): boolean {
    if (!guildId) return true;
    if (dmChannels.has(channelId)) return true;
    const ch = ChannelStore.getChannel(channelId);
    return ch?.type === 1 || ch?.type === 3;
}

function recordGuildVoiceStates(g: Record<string, any>): void {
    if (!Array.isArray(g?.voice_states)) return;
    for (const vs of g.voice_states) {
        if (typeof vs?.channel_id === "string" && typeof vs?.user_id === "string") {
            let s = channelOccupants.get(vs.channel_id);
            if (!s) {
                s = new Set();
                channelOccupants.set(vs.channel_id, s);
            }
            s.add(vs.user_id);
        }
    }
}

function isSelfCurrentlyInVoice(): boolean {
    const meId = selfId ?? UserStore.getCurrentUser()?.id ?? null;
    if (!meId) return false;
    for (const set of channelOccupants.values()) {
        if (set.has(meId)) return true;
    }
    return Boolean(VoiceStateStore.getVoiceStateForUser(meId)?.channel_id);
}

function shouldSkipEmpty(session: SavedSession): boolean {
    const mode = settings.store.preventReconnectIfCallEnded;
    if (mode === "none") return false;
    if (mode === "dms" && !session.isDm) return false;
    if (mode === "servers" && session.isDm) return false;

    const meId = selfId ?? UserStore.getCurrentUser()?.id ?? null;
    const others = new Set<string>();
    const occ = channelOccupants.get(session.channelId);
    if (occ) {
        for (const uid of occ) {
            if (uid !== meId) others.add(uid);
        }
    }
    for (const st of VoiceStateStore.getVoiceStatesForChannel(session.channelId)) {
        if (typeof st?.user_id === "string" && st.user_id !== meId) {
            others.add(st.user_id);
        }
    }
    return others.size === 0;
}

definePlugin({
    name: "VoiceRejoin",
    description: "Rejoins DM/Server call automatically when restarting Discord.",
    authors: [EquicordDevs.omaw, EquicordDevs.keircn],
    tags: ["Servers", "Utility", "Voice"],
    settings,

    start() {
        const me = UserStore.getCurrentUser();
        if (typeof me?.id === "string") selfId = me.id;
        for (const g of GuildStore.getGuilds()) recordGuildVoiceStates(g);
        if (selfId) {
            const vs = VoiceStateStore.getVoiceStateForUser(selfId);
            if (vs?.channel_id) recordSession(vs);
        }
    },

    stop() {
        generation++;
        if (rejoinTimer !== null) {
            clearTimeout(rejoinTimer);
            rejoinTimer = null;
        }
        selfId = null;
        dmChannels.clear();
        channelOccupants.clear();
    },

    gateway: {
        async READY(data: Record<string, any>) {
            const request = ++generation;
            if (rejoinTimer !== null) {
                clearTimeout(rejoinTimer);
                rejoinTimer = null;
            }
            if (typeof data?.user?.id === "string") selfId = data.user.id;
            dmChannels.clear();
            channelOccupants.clear();
            if (Array.isArray(data?.private_channels)) {
                for (const ch of data.private_channels) {
                    if (typeof ch?.id === "string") dmChannels.add(ch.id);
                }
            }
            if (Array.isArray(data?.guilds)) {
                for (const g of data.guilds) recordGuildVoiceStates(g);
            }

            const [active, channel] = await Promise.all([
                DataStore.get<boolean>(SESSION_KEY),
                DataStore.get<{ guildId: string | null; channelId: string; timestamp: number }>(CHANNEL_KEY),
            ]);
            if (request !== generation) return;
            if (active === false) {
                Storage.delete(STORAGE_KEY);
                void DataStore.del(CHANNEL_KEY);
                return;
            }
            const local = Storage.get<SavedSession | null>(STORAGE_KEY, null);
            const saved = channel
                ? {
                    ...(local?.channelId === channel.channelId ? local : {}),
                    ...channel,
                    savedAt: channel.timestamp,
                    isDm: isDmChannel(channel.channelId, channel.guildId),
                }
                : local;
            if (!saved || typeof saved.channelId !== "string") return;
            const ageSec = (Date.now() - saved.savedAt) / 1000;
            if (ageSec > (Number(settings.store.rejoinTimeout) || 30)) {
                clearSession();
                return;
            }
            if (settings.store.applyOnlyToDms && !saved.isDm) {
                clearSession();
                return;
            }

            const rawDelay = Number(settings.store.rejoinDelay);
            const delayMs = Math.max(0, (Number.isFinite(rawDelay) ? rawDelay : 2) * 1000);
            rejoinTimer = setTimeout(() => {
                rejoinTimer = null;
                if (request !== generation) return;
                if (Date.now() - saved.savedAt > settings.store.rejoinTimeout * 1000) {
                    clearSession();
                    return;
                }
                if (settings.store.applyOnlyToDms && !saved.isDm) {
                    clearSession();
                    return;
                }
                if (isSelfCurrentlyInVoice() || shouldSkipEmpty(saved)) {
                    clearSession();
                    return;
                }
                saveSession(saved);
                sendGatewayPayload(4, {
                    guild_id: saved.guildId,
                    channel_id: saved.channelId,
                    self_mute: Boolean(saved.selfMute),
                    self_deaf: Boolean(saved.selfDeaf),
                });
            }, delayMs);
        },
        GUILD_CREATE(g: Record<string, any>) {
            recordGuildVoiceStates(g);
        },
        CALL_CREATE(data: { channel_id?: string; voice_states?: Array<{ user_id?: string; channel_id?: string }> }) {
            if (typeof data?.channel_id === "string") {
                dmChannels.add(data.channel_id);
                if (Array.isArray(data.voice_states)) {
                    recordGuildVoiceStates({ voice_states: data.voice_states });
                }
            }
        },
        VOICE_STATE_UPDATE(vs: { user_id?: string; channel_id?: string | null; guild_id?: string | null; self_mute?: boolean; self_deaf?: boolean }) {
            if (typeof vs?.user_id !== "string") return;
            for (const set of channelOccupants.values()) set.delete(vs.user_id);
            if (typeof vs.channel_id === "string") {
                let s = channelOccupants.get(vs.channel_id);
                if (!s) {
                    s = new Set();
                    channelOccupants.set(vs.channel_id, s);
                }
                s.add(vs.user_id);
            }
            const meId = selfId ?? UserStore.getCurrentUser()?.id ?? null;
            if (meId && vs.user_id === meId) {
                generation++;
                if (rejoinTimer !== null) clearTimeout(rejoinTimer);
                rejoinTimer = null;
                recordSession(vs);
            }
        },
    },
});
