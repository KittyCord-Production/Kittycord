import * as Storage from "@api/Storage";
import { ChannelStore, GuildStore, UserStore, VoiceStateStore } from "@api/Stores";
import { EquicordDevs } from "@utils/constants";
import definePlugin from "@utils/types";

const STORAGE_KEY = "totals";
const SAVE_INTERVAL_MS = 30_000;

let selfId: string | null = null;
let trackedChannelId: string | null = null;
const channelOccupants = new Map<string, Set<string>>();
const userChannel = new Map<string, string>();
const sessionStarts = new Map<string, number>();
const totals = new Map<string, number>();
let saveTimer: number | null = null;

function loadTotals(): void {
    totals.clear();
    const raw = Storage.get<unknown>(STORAGE_KEY, {});
    if (!raw || typeof raw !== "object" || Array.isArray(raw)) return;
    for (const [uid, secs] of Object.entries(raw as Record<string, unknown>)) {
        if (typeof secs === "number" && Number.isFinite(secs)) totals.set(uid, secs);
    }
}

function persistTotals(): void {
    const out: Record<string, number> = {};
    for (const [uid, secs] of totals) out[uid] = secs;
    Storage.set(STORAGE_KEY, out as unknown as Equicord.Json);
}

function flushActive(): void {
    const now = Date.now();
    for (const [uid, started] of sessionStarts) {
        const delta = Math.floor((now - started) / 1000);
        if (delta > 0) {
            totals.set(uid, (totals.get(uid) ?? 0) + delta);
            sessionStarts.set(uid, started + delta * 1000);
        }
    }
}

function startTracking(channelId: string): void {
    trackedChannelId = channelId;
    const now = Date.now();
    const occupants = new Set<string>(channelOccupants.get(channelId) ?? []);
    for (const st of VoiceStateStore.getVoiceStatesForChannel(channelId)) {
        if (typeof st?.user_id === "string") occupants.add(st.user_id);
    }
    for (const uid of occupants) {
        if (uid !== selfId) sessionStarts.set(uid, now);
    }
    if (saveTimer === null) {
        saveTimer = setInterval(() => {
            flushActive();
            persistTotals();
        }, SAVE_INTERVAL_MS);
    }
}

function stopTracking(): void {
    if (saveTimer !== null) {
        clearInterval(saveTimer);
        saveTimer = null;
    }
    if (!trackedChannelId) return;
    flushActive();
    sessionStarts.clear();
    trackedChannelId = null;
    persistTotals();
}

function updateOccupant(userId: string, newChannel: string | null): void {
    const prev = userChannel.get(userId);
    if (prev) {
        channelOccupants.get(prev)?.delete(userId);
    }
    if (newChannel) {
        userChannel.set(userId, newChannel);
        let set = channelOccupants.get(newChannel);
        if (!set) {
            set = new Set();
            channelOccupants.set(newChannel, set);
        }
        set.add(userId);
    } else {
        userChannel.delete(userId);
    }
}

definePlugin({
    name: "VoiceStats",
    description: "Shows how long you've spent in voice with each user in their profile",
    authors: [EquicordDevs.Moowi],
    tags: ["Voice", "Friends"],
    renderProfileSection: {
        render({ userId, isSideBar }) {
            const started = sessionStarts.get(userId);
            const seconds = (totals.get(userId) ?? 0) + (started ? Math.floor((Date.now() - started) / 1000) : 0);
            if (seconds <= 0) return null;
            const h = Math.floor(seconds / 3600);
            const m = Math.floor((seconds % 3600) / 60);
            const s = seconds % 60;
            const text: Equicord.UiNode = { type: "text", text: h > 0 ? `${h}h ${m}m ${s}s` : m > 0 ? `${m}m ${s}s` : `${s}s`, size: 14 };
            const heading: Equicord.UiNode = { type: "text", text: "Voice Time", size: 12, weight: isSideBar ? 600 : 500 };
            if (isSideBar) return { type: "stack", gap: 4, children: [heading, text] };
            return {
                type: "stack",
                gap: 4,
                children: [heading, { type: "row", gap: 8, align: "center", children: [{ type: "icon", icon: "icons/Microphone.svg", size: 16 }, text] }],
            };
        },
        priority: 0,
    },

    start() {
        loadTotals();
        const me = UserStore.getCurrentUser();
        if (typeof me?.id === "string") selfId = me.id;
        for (const g of GuildStore.getGuilds()) {
            if (Array.isArray(g?.voice_states)) {
                for (const vs of g.voice_states) {
                    if (typeof vs?.user_id === "string") {
                        updateOccupant(vs.user_id, typeof vs.channel_id === "string" ? vs.channel_id : null);
                    }
                }
            }
        }
        for (const ch of ChannelStore.getChannels()) {
            if (typeof ch?.id === "string" && (ch.type === 2 || ch.type === 13)) {
                for (const vs of VoiceStateStore.getVoiceStatesForChannel(ch.id)) {
                    if (typeof vs?.user_id === "string") updateOccupant(vs.user_id, ch.id);
                }
            }
        }
        if (selfId) {
            const myCh = userChannel.get(selfId) ?? VoiceStateStore.getVoiceStateForUser(selfId)?.channel_id;
            if (typeof myCh === "string") startTracking(myCh);
        }
    },

    stop() {
        stopTracking();
        totals.clear();
        channelOccupants.clear();
        userChannel.clear();
        selfId = null;
    },

    gateway: {
        READY(data: { user?: { id?: string }; guilds?: { voice_states?: { user_id?: string; channel_id?: string | null }[] }[] }) {
            if (typeof data?.user?.id === "string") selfId = data.user.id;
            if (Array.isArray(data?.guilds)) {
                for (const g of data.guilds) {
                    if (Array.isArray(g?.voice_states)) {
                        for (const vs of g.voice_states) {
                            if (typeof vs?.user_id === "string") {
                                updateOccupant(vs.user_id, typeof vs.channel_id === "string" ? vs.channel_id : null);
                            }
                        }
                    }
                }
            }
        },
        GUILD_CREATE(g: { voice_states?: { user_id?: string; channel_id?: string | null }[] }) {
            if (Array.isArray(g?.voice_states)) {
                for (const vs of g.voice_states) {
                    if (typeof vs?.user_id === "string") {
                        updateOccupant(vs.user_id, typeof vs.channel_id === "string" ? vs.channel_id : null);
                    }
                }
            }
        },
        VOICE_STATE_UPDATE(vs: { user_id?: string; channel_id?: string | null }) {
            const uid = vs?.user_id;
            if (typeof uid !== "string") return;
            const oldCh = userChannel.get(uid) ?? null;
            const newCh = typeof vs.channel_id === "string" ? vs.channel_id : null;
            updateOccupant(uid, newCh);

            const meId = selfId ?? UserStore.getCurrentUser()?.id ?? null;
            if (meId && uid === meId) {
                selfId = meId;
                if (!oldCh && newCh) startTracking(newCh);
                else if (oldCh && !newCh) stopTracking();
                else if (newCh && newCh !== oldCh) {
                    stopTracking();
                    startTracking(newCh);
                }
                return;
            }

            if (trackedChannelId && newCh === trackedChannelId && oldCh !== trackedChannelId) {
                sessionStarts.set(uid, Date.now());
            } else if (trackedChannelId && oldCh === trackedChannelId && newCh !== trackedChannelId) {
                const started = sessionStarts.get(uid);
                if (started !== undefined) {
                    const accrued = Math.floor((Date.now() - started) / 1000);
                    sessionStarts.delete(uid);
                    if (accrued > 0) {
                        totals.set(uid, (totals.get(uid) ?? 0) + accrued);
                        persistTotals();
                    }
                }
            }
        },
    },
});
