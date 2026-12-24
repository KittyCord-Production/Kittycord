import { playAudio } from "@api/AudioPlayer";
import { RestAPI } from "@api/RestAPI";
import { definePluginSettings } from "@api/Settings";
import * as Storage from "@api/Storage";
import { ChannelStore, GuildStore, RelationshipStore, UserStore, VoiceStateStore } from "@api/Stores";
import { Devs, EquicordDevs } from "@utils/constants";
import { openModal } from "@utils/modal";
import { downloadToDownloads, showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

interface VoiceLogEntry {
    ts: number;
    channelId: string;
    userId: string;
    username: string;
    kind: string;
    detail: string;
    oldChannelId?: string | null;
    newChannelId?: string | null;
    soundId?: string;
    emojiName?: string;
    emojiId?: string;
    applicationId?: string;
    activityName?: string;
}

interface PreviousVoiceState {
    channelId: string | null;
    mute: boolean;
    deaf: boolean;
    video: boolean;
    stream: boolean;
}

const STORAGE_KEY = "entries";
const MAX_ENTRIES = 200;

const blockedUsers = new Set<string>();
const userNames = new Map<string, string>();
const channelNames = new Map<string, string>();
const prevStates = new Map<string, PreviousVoiceState>();
const loggedActivities = new Set<string>();
const appNameCache = new Map<string, string>();

let active = false;
let selfId: string | null = null;
let callStartTime: number | null = null;

function getEntries(): VoiceLogEntry[] {
    const raw = Storage.get<unknown>(STORAGE_KEY, []);
    return Array.isArray(raw) ? (raw as VoiceLogEntry[]) : [];
}

function appendLog(entry: VoiceLogEntry): void {
    const list = getEntries().slice(-(MAX_ENTRIES - 1));
    list.push(entry);
    Storage.set(STORAGE_KEY, list as unknown as Equicord.Json);
}

function clearLogs(channelId?: string): void {
    if (!channelId) {
        Storage.set(STORAGE_KEY, []);
        return;
    }
    const remaining = getEntries().filter(e => e.channelId !== channelId);
    Storage.set(STORAGE_KEY, remaining as unknown as Equicord.Json);
}

function isBlocked(userId: string): boolean {
    if (!settings.store.ignoreBlockedUsers) return false;
    if (blockedUsers.has(userId)) return true;
    return RelationshipStore.getRelationship(userId)?.type === 2;
}

function resolveUserName(userId: string): string {
    const cached = userNames.get(userId);
    if (cached) return cached;
    const u = UserStore.getUser(userId);
    if (u) {
        const name = String(u.global_name || u.globalName || u.username || userId);
        userNames.set(userId, name);
        return name;
    }
    return userId;
}

function resolveChannelName(channelId: string): string {
    const cached = channelNames.get(channelId);
    if (cached) return cached;
    const ch = ChannelStore.getChannel(channelId);
    if (ch?.name) {
        const name = String(ch.name);
        channelNames.set(channelId, name);
        return name;
    }
    return channelId;
}

function formatElapsedTime(startMs: number | null, eventMs: number): string | null {
    if (!startMs) return null;
    const elapsed = eventMs - startMs;
    if (elapsed < 0) return null;
    const totalMinutes = Math.floor(elapsed / 60000);
    const hours = Math.floor(totalMinutes / 60);
    const minutes = totalMinutes % 60;
    if (hours > 0) return `${hours}h ${minutes}m into the call`;
    if (minutes > 0) return `${minutes}m into the call`;
    return "start of call";
}

function soundboardUrl(soundId: string): string {
    return `https://cdn.discordapp.com/soundboard-sounds/${soundId}`;
}

function openVoiceChannelLogModal(channelId?: string): void {
    const selfState = selfId ? (prevStates.get(selfId) ?? VoiceStateStore.getVoiceStateForUser(selfId)) : undefined;
    const targetChannelId = channelId || (selfState && "channelId" in selfState ? selfState.channelId : (selfState as any)?.channel_id) || undefined;
    const title = targetChannelId ? `${resolveChannelName(targetChannelId)} logs` : "Voice Channel Logs";

    const buildView = () => {
        const all = getEntries();
        const filtered = targetChannelId ? all.filter(e => e.channelId === targetChannelId) : all;
        const recent = filtered.slice(-80).reverse();
        const rows: Equicord.UiNode[] = [];

        if (recent.length === 0) {
            rows.push({
                type: "stack",
                align: "center",
                paddingY: 36,
                children: [{ type: "text", text: "No logs to display.", size: 14, color: "muted" }],
            });
        } else {
            let lastDate = "";
            for (const [index, entry] of recent.entries()) {
                const day = new Date(entry.ts).toDateString();
                if (day !== lastDate) {
                    if (lastDate) rows.push({ type: "divider" });
                    rows.push({
                        type: "text",
                        text: day,
                        size: 12,
                        weight: 600,
                        color: "muted",
                    });
                    lastDate = day;
                }
                const time = new Date(entry.ts).toTimeString().slice(0, 8);
                const elapsed = formatElapsedTime(callStartTime, entry.ts);
                const children: Equicord.UiNode[] = [
                    { type: "avatar", userId: entry.userId, name: entry.username, size: 28 },
                    {
                        type: "stack",
                        gap: 2,
                        flexGrow: 1,
                        children: [
                            {
                                type: "row",
                                gap: 6,
                                align: "center",
                                children: [
                                    { type: "text", text: entry.username, size: 14, weight: 600, color: "text" },
                                    { type: "text", text: elapsed ? `${time} · ${elapsed}` : time, size: 12, color: "muted" },
                                ],
                            },
                            { type: "text", text: entry.detail, size: 13, color: "muted" },
                        ],
                    },
                ];
                if (entry.kind === "soundboard" && entry.soundId) {
                    children.push(
                        {
                            type: "button",
                            id: `vclog-play-${index}`,
                            label: "Play",
                            icon: "icons/Play.svg",
                            variant: "secondary",
                            size: "small",
                            action: `play:${entry.soundId}`,
                        },
                        {
                            type: "button",
                            id: `vclog-save-${index}`,
                            label: "Save",
                            icon: "icons/Download.svg",
                            variant: "secondary",
                            size: "small",
                            action: `save:${entry.soundId}`,
                        },
                    );
                }
                rows.push({
                    type: "row",
                    align: "center",
                    gap: 10,
                    paddingX: 8,
                    paddingY: 5,
                    radius: 6,
                    hover: true,
                    children,
                });
            }
        }

        return {
            body: {
                type: "scroll",
                id: "vclog-scroll",
                height: 380,
                gap: 4,
                paddingY: 4,
                children: rows,
            } as Equicord.UiNode,
            footer: [
                {
                    id: "vclog-clear",
                    label: "Clear Logs",
                    variant: "danger" as const,
                    disabled: filtered.length === 0,
                    action: "clear",
                },
                {
                    id: "vclog-close",
                    label: "Close",
                    variant: "secondary" as const,
                    action: "__eq_close__",
                },
            ],
        };
    };

    const initial = buildView();
    const modal = openModal({
        title,
        size: "lg",
        body: initial.body,
        footer: initial.footer,
        onAction(action) {
            if (action === "clear") {
                clearLogs(targetChannelId);
                showToast?.(`Cleared ${title}.`, "info");
                modal.update(buildView());
            } else if (action.startsWith("play:")) {
                playAudio(soundboardUrl(action.slice(5)), { volume: settings.store.soundboardVolume * 100 });
            } else if (action.startsWith("save:")) {
                const soundId = action.slice(5);
                downloadToDownloads?.(soundboardUrl(soundId), `${soundId}${settings.store.soundboardFileType}`);
            }
        },
    });
}

async function resolveAppName(appId: string): Promise<string> {
    const cached = appNameCache.get(appId);
    if (cached) return cached;
    try {
        const res = await RestAPI.get<Array<{ id?: string; name?: string }>>({
            url: "/applications/public",
            query: { application_ids: appId },
        });
        const name = Array.isArray(res.body) ? res.body[0]?.name : undefined;
        if (name) {
            appNameCache.set(appId, name);
            return name;
        }
    } catch {
        // Fallback below
    }
    return "Unknown activity";
}

const settings = definePluginSettings({
    logJoinLeave: {
        type: OptionType.BOOLEAN,
        description: "Log when users join, leave, or move between voice channels.",
        default: true,
    },
    logSoundboard: {
        type: OptionType.BOOLEAN,
        description: "Log when users play soundboard sounds.",
        default: true,
    },
    logMuteDeafen: {
        type: OptionType.BOOLEAN,
        description: "Log when users are server muted or deafened.",
        default: true,
    },
    logVideo: {
        type: OptionType.BOOLEAN,
        description: "Log when users turn their camera on or off.",
        default: true,
    },
    logStream: {
        type: OptionType.BOOLEAN,
        description: "Log when users start or stop screensharing.",
        default: true,
    },
    logActivity: {
        type: OptionType.BOOLEAN,
        description: "Log when users start embedded activities.",
        default: true,
    },
    ignoreBlockedUsers: {
        type: OptionType.BOOLEAN,
        description: "Do not log blocked users.",
        default: false,
    },
    soundboardFileType: {
        type: OptionType.SELECT,
        description: "File format for downloading soundboard sounds.",
        options: [
            { label: ".ogg", value: ".ogg", default: true },
            { label: ".mp3", value: ".mp3" },
            { label: ".wav", value: ".wav" },
        ],
    },
    soundboardVolume: {
        type: OptionType.SLIDER,
        description: "Preview volume for soundboard sounds (0 to disable).",
        default: 0.5,
        markers: [0, 0.1, 0.2, 0.3, 0.4, 0.5, 0.6, 0.7, 0.8, 0.9, 1],
    },
});

function recordGuild(g: Record<string, any>): void {
    if (Array.isArray(g?.channels)) {
        for (const ch of g.channels) {
            if (typeof ch?.id === "string" && typeof ch?.name === "string") channelNames.set(ch.id, ch.name);
        }
    }
    if (Array.isArray(g?.members)) {
        for (const m of g.members) {
            if (typeof m?.user?.id === "string") {
                userNames.set(m.user.id, m.nick || m.user.global_name || m.user.username || m.user.id);
            }
        }
    }
    if (Array.isArray(g?.voice_states)) {
        for (const vs of g.voice_states) {
            if (typeof vs?.user_id === "string") {
                prevStates.set(vs.user_id, {
                    channelId: typeof vs.channel_id === "string" ? vs.channel_id : null,
                    mute: Boolean(vs.mute),
                    deaf: Boolean(vs.deaf),
                    video: Boolean(vs.self_video),
                    stream: Boolean(vs.self_stream),
                });
            }
        }
    }
}

definePlugin({
    name: "VoiceChannelLog",
    description: "Logs voice channel activity including joins, leaves, soundboard, mute, camera, screenshare, and more.",
    authors: [Devs.Sqaaakoi, Devs.thororen, Devs.nyx, Devs.Moxxie, EquicordDevs.Fres, Devs.amy],
    tags: ["Servers", "Utility", "Voice"],
    settings,
    contextMenus: {
        "channel-context": (children, { channelId }) => {
            if (![1, 2, 3, 13].includes(Number(channelId && ChannelStore.getChannel(channelId)?.type))) return;
            children.push([{
                id: "vc-view-voice-channel-logs",
                label: "View Voice Channel Logs",
                onClick() {
                    openVoiceChannelLogModal(channelId);
                },
            }]);
        },
    },

    toolboxActions: {
        "Voice Channel Logs"() {
            const channelId = selfId ? VoiceStateStore.getVoiceStateForUser(selfId)?.channel_id : undefined;
            if (channelId) openVoiceChannelLogModal(String(channelId));
        },
    },

    headerBarButton: {
        icon: "icons/Transcript.svg",
        render() {
            const channelId = selfId ? VoiceStateStore.getVoiceStateForUser(selfId)?.channel_id : undefined;
            if (!channelId) return null;
            return {
                icon: "icons/Transcript.svg",
                tooltip: "Voice Channel Logs",
                color: "default",
                onClick() {
                    openVoiceChannelLogModal(String(channelId));
                },
            };
        },
    },

    start() {
        active = true;
        const me = UserStore.getCurrentUser();
        if (typeof me?.id === "string") {
            selfId = me.id;
            const myVs = VoiceStateStore.getVoiceStateForUser(me.id);
            if (myVs?.channel_id) {
                callStartTime = Date.now();
                for (const vs of VoiceStateStore.getVoiceStatesForChannel(myVs.channel_id)) {
                    if (typeof vs?.user_id === "string") {
                        prevStates.set(vs.user_id, {
                            channelId: myVs.channel_id,
                            mute: Boolean(vs.mute),
                            deaf: Boolean(vs.deaf),
                            video: Boolean(vs.self_video),
                            stream: Boolean(vs.self_stream),
                        });
                    }
                }
            }
        }
        for (const rel of RelationshipStore.getBlocked()) {
            if (typeof rel?.id === "string") blockedUsers.add(rel.id);
        }
        for (const g of GuildStore.getGuilds()) {
            recordGuild(g);
        }
    },

    stop() {
        active = false;
        blockedUsers.clear();
        userNames.clear();
        channelNames.clear();
        prevStates.clear();
        loggedActivities.clear();
        appNameCache.clear();
        selfId = null;
        callStartTime = null;
    },

    gateway: {
        READY(data: Record<string, any>) {
            if (typeof data?.user?.id === "string") selfId = data.user.id;
            blockedUsers.clear();
            if (Array.isArray(data?.relationships)) {
                for (const r of data.relationships) {
                    if (r?.type === 2 && typeof r.id === "string") blockedUsers.add(r.id);
                }
            }
            if (Array.isArray(data?.guilds)) {
                for (const g of data.guilds) recordGuild(g);
            }
        },
        GUILD_CREATE(g: Record<string, any>) {
            recordGuild(g);
        },
        RELATIONSHIP_ADD(r: { id?: string; type?: number }) {
            if (typeof r?.id !== "string") return;
            if (r.type === 2) blockedUsers.add(r.id);
            else blockedUsers.delete(r.id);
        },
        RELATIONSHIP_REMOVE(r: { id?: string }) {
            if (typeof r?.id === "string") blockedUsers.delete(r.id);
        },
        VOICE_STATE_UPDATE(vs: Record<string, any>) {
            const uid = vs?.user_id;
            if (typeof uid !== "string") return;
            if (isBlocked(uid)) return;
            if (vs.member?.user) {
                userNames.set(uid, vs.member.nick || vs.member.user.global_name || vs.member.user.username || uid);
            }
            const username = resolveUserName(uid);
            const prev = prevStates.get(uid) ?? { channelId: null, mute: false, deaf: false, video: false, stream: false };
            const next: PreviousVoiceState = {
                channelId: typeof vs.channel_id === "string" ? vs.channel_id : null,
                mute: Boolean(vs.mute),
                deaf: Boolean(vs.deaf),
                video: Boolean(vs.self_video),
                stream: Boolean(vs.self_stream),
            };
            if (next.channelId) {
                prevStates.set(uid, next);
            } else {
                prevStates.delete(uid);
            }
            const now = Date.now();

            if (uid === selfId && prev.channelId !== next.channelId) {
                if (next.channelId) {
                    callStartTime = now;
                } else {
                    callStartTime = null;
                    loggedActivities.clear();
                }
            }

            if (settings.store.logJoinLeave && prev.channelId !== next.channelId) {
                if (!prev.channelId && next.channelId) {
                    appendLog({
                        ts: now,
                        channelId: next.channelId,
                        userId: uid,
                        username,
                        kind: "join",
                        detail: `joined #${resolveChannelName(next.channelId)}`,
                    });
                } else if (prev.channelId && !next.channelId) {
                    appendLog({
                        ts: now,
                        channelId: prev.channelId,
                        userId: uid,
                        username,
                        kind: "leave",
                        detail: `left #${resolveChannelName(prev.channelId)}`,
                    });
                } else if (prev.channelId && next.channelId) {
                    appendLog({
                        ts: now,
                        channelId: prev.channelId,
                        userId: uid,
                        username,
                        kind: "move",
                        oldChannelId: prev.channelId,
                        newChannelId: next.channelId,
                        detail: `moved to #${resolveChannelName(next.channelId)}`,
                    });
                    appendLog({
                        ts: now,
                        channelId: next.channelId,
                        userId: uid,
                        username,
                        kind: "move",
                        oldChannelId: prev.channelId,
                        newChannelId: next.channelId,
                        detail: `moved from #${resolveChannelName(prev.channelId)}`,
                    });
                }
            }
            if (next.channelId) {
                if (settings.store.logMuteDeafen && prev.mute !== next.mute) {
                    appendLog({ ts: now, channelId: next.channelId, userId: uid, username, kind: "mute", detail: next.mute ? "was server muted" : "was server unmuted" });
                }
                if (settings.store.logMuteDeafen && prev.deaf !== next.deaf) {
                    appendLog({ ts: now, channelId: next.channelId, userId: uid, username, kind: "deaf", detail: next.deaf ? "was server deafened" : "was server undeafened" });
                }
                if (settings.store.logVideo && prev.video !== next.video) {
                    appendLog({ ts: now, channelId: next.channelId, userId: uid, username, kind: "video", detail: next.video ? "turned camera on" : "turned camera off" });
                }
                if (settings.store.logStream && prev.stream !== next.stream) {
                    appendLog({ ts: now, channelId: next.channelId, userId: uid, username, kind: "stream", detail: next.stream ? "started streaming" : "stopped streaming" });
                }
            }
        },
        VOICE_CHANNEL_EFFECT_SEND(data: { user_id?: string; channel_id?: string; sound_id?: string; emoji?: { name?: string; id?: string } }) {
            if (!settings.store.logSoundboard || !data?.sound_id || !data?.channel_id || !data?.user_id) return;
            if (isBlocked(data.user_id)) return;
            const emojiLabel = data.emoji?.name ? ` (${data.emoji.name})` : "";
            appendLog({
                ts: Date.now(),
                channelId: data.channel_id,
                userId: data.user_id,
                username: resolveUserName(data.user_id),
                kind: "soundboard",
                soundId: String(data.sound_id),
                emojiName: data.emoji?.name,
                emojiId: data.emoji?.id,
                detail: `played soundboard sound ${data.sound_id}${emojiLabel}`,
            });
        },
        EMBEDDED_ACTIVITY_UPDATE_V2(data: {
            application_id?: string;
            applicationId?: string;
            location?: { channel_id?: string };
            participants?: Array<{ user_id?: string }>;
        }) {
            if (!settings.store.logActivity) return;
            const channelId = data?.location?.channel_id;
            const appId = data?.application_id || data?.applicationId;
            if (!channelId || !appId) return;

            const participants = Array.isArray(data.participants) ? data.participants : [];
            const currentUserIds = new Set<string>();
            const joined: string[] = [];

            for (const p of participants) {
                if (typeof p?.user_id !== "string") continue;
                currentUserIds.add(p.user_id);
                if (isBlocked(p.user_id)) continue;
                const key = `${p.user_id}-${appId}`;
                if (loggedActivities.has(key)) continue;
                loggedActivities.add(key);
                joined.push(p.user_id);
            }

            const left: string[] = [];
            for (const key of Array.from(loggedActivities)) {
                if (!key.endsWith(`-${appId}`)) continue;
                const uid = key.slice(0, -(appId.length + 1));
                if (!currentUserIds.has(uid)) {
                    loggedActivities.delete(key);
                    left.push(uid);
                }
            }

            if (!joined.length && !left.length) return;

            const now = Date.now();
            void resolveAppName(appId).then(activityName => {
                if (!active) return;
                for (const uid of joined) {
                    appendLog({
                        ts: now,
                        channelId,
                        userId: uid,
                        username: resolveUserName(uid),
                        kind: "activity",
                        applicationId: appId,
                        activityName,
                        detail: `started activity ${activityName}`,
                    });
                }
                for (const uid of left) {
                    appendLog({
                        ts: now,
                        channelId,
                        userId: uid,
                        username: resolveUserName(uid),
                        kind: "activity_stop",
                        applicationId: appId,
                        activityName,
                        detail: `stopped activity ${activityName}`,
                    });
                }
            });
        },
    },
});
