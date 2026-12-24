import * as DataStore from "@api/DataStore";
import { sendGatewayPayload } from "@api/Gateway";
import { connectWs } from "@api/LocalSocket";
import { definePluginSettings, Settings } from "@api/Settings";
import { ChannelStore, GuildStore, MessageStore, RelationshipStore, StreamerModeStore, UserStore, VoiceActions, VoiceStateStore } from "@api/Stores";
import { EquicordDevs } from "@utils/constants";
import { openChannel, showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

interface SoundboardSoundPayload {
    sound_id: string;
    name: string;
    volume: number;
    emoji_id: string | null;
    emoji_name: string | null;
    guild_id: string | null;
    available: boolean;
}

let ws: ReturnType<typeof connectWs> | null = null;
let wsOpen = false;
let stopped = false;
let retryTimer: number | null = null;
let voiceChatEnabled = false;
let currentGuildId: string | null = null;
let currentChannelId: string | null = null;
let selfMute = false;
let selfDeaf = false;
const userChannels = new Map<string, string | null>();
const guildSounds = new Map<string, Map<string, SoundboardSoundPayload>>();

function toSoundboardPayload(sound: Record<string, any>, fallbackGuild?: string | null): SoundboardSoundPayload | null {
    const soundId = sound?.sound_id ?? sound?.soundId;
    if (!soundId) return null;
    const rawGuild = sound?.guild_id ?? sound?.guildId ?? fallbackGuild;
    const guildId = !rawGuild || String(rawGuild) === "0" ? null : String(rawGuild);
    return {
        sound_id: String(soundId),
        name: String(sound?.name ?? ""),
        volume: Number(sound?.volume ?? 1),
        emoji_id: sound?.emoji_id ?? sound?.emojiId ?? null,
        emoji_name: sound?.emoji_name ?? sound?.emojiName ?? null,
        guild_id: guildId,
        available: sound?.available !== false,
    };
}

function recordGuildSounds(guildKey: string, sounds: unknown): void {
    if (!Array.isArray(sounds)) return;
    const map = new Map<string, SoundboardSoundPayload>();
    for (const s of sounds) {
        if (!s || typeof s !== "object") continue;
        const payload = toSoundboardPayload(s as Record<string, any>, guildKey === "0" ? null : guildKey);
        if (payload) map.set(payload.sound_id, payload);
    }
    guildSounds.set(guildKey, map);
}

function getAllSoundboardSounds(): SoundboardSoundPayload[] {
    const out: SoundboardSoundPayload[] = [];
    for (const map of guildSounds.values()) {
        for (const sound of map.values()) out.push(sound);
    }
    return out;
}

function sendSoundboardUpdate(): void {
    if (!ws || !wsOpen) return;
    const sounds = getAllSoundboardSounds();
    if (!sounds.length) return;
    sendOrbolay({ cmd: "SOUNDBOARD_UPDATE", sounds });
}

function hydrateChannelMembers(channelId: string | null, states?: Record<string, any>[]): void {
    if (!channelId) return;
    const list = states ?? VoiceStateStore.getVoiceStatesForChannel(channelId);
    for (const s of list) {
        const uid = s?.user_id ?? s?.userId;
        if (uid) userChannels.set(String(uid), channelId);
    }
}

function sendOrbolay(payload: Record<string, any>) {
    if (!ws || !wsOpen) return;
    try {
        ws.send(payload);
    } catch {
        // ignore dropped local socket
    }
}

function openConfig() {
    if (!ws || !wsOpen) {
        showToast?.("Not connected to Orbolay", "critical");
        return;
    }
    sendOrbolay({ cmd: "OPEN_CONFIG" });
}

const settings = definePluginSettings({
    port: {
        type: OptionType.NUMBER,
        description: "Port to connect to",
        default: 6888,
        restartNeeded: true,
    },
    openConfig: {
        type: OptionType.COMPONENT,
        render(): Equicord.UiNode {
            return {
                type: "button",
                id: "orbolay-cfg",
                label: "Open Orbolay settings",
                action: "open-config",
            };
        },
        onAction(action: string) {
            if (action === "open-config") openConfig();
        },
    },
});

function smynInVoice(): boolean {
    const smyn = Settings.plugins.ShowMeYourName;
    return Boolean(smyn?.enabled) && smyn.voiceChannels !== false;
}

async function customNameFor(guildId: string | null, userId: string): Promise<string | undefined> {
    if (!guildId || !smynInVoice() || Settings.plugins.ShowMeYourName.customNameOnlyInDirectMessages) return;
    return (await DataStore.get<Record<string, string>>("SMYNCustomNicknames"))?.[userId];
}

function resolveUsername(guildId: string | null, userId: string): string | undefined {
    const rel = RelationshipStore.getRelationship(userId);
    const showFriendName = !guildId || smynInVoice() && !Settings.plugins.ShowMeYourName.friendNameOnlyInDirectMessages;
    if (showFriendName && typeof rel?.nickname === "string" && rel.nickname) return rel.nickname;
    if (guildId) {
        const guild = GuildStore.getGuild(guildId);
        const member = Array.isArray(guild?.members)
            ? guild.members.find((m: any) => m?.user?.id === userId || m?.user_id === userId)
            : undefined;
        if (typeof member?.nick === "string" && member.nick) return member.nick;
    }
    const user = UserStore.getUser(userId);
    return user?.global_name || user?.globalName || user?.username;
}

async function stateToPayload(guildId: string | null, state: Record<string, any>) {
    const userId = String(state.user_id ?? state.userId ?? "");
    const user = UserStore.getUser(userId);
    return {
        userId,
        username: await customNameFor(guildId, userId) || resolveUsername(guildId, userId) || userId,
        avatarUrl: user?.avatar ?? null,
        channelId: state.channel_id ?? state.channelId ?? null,
        deaf: Boolean(state.deaf || state.self_deaf || state.selfDeaf),
        mute: Boolean(state.mute || state.self_mute || state.selfMute),
        streaming: Boolean(state.self_stream || state.selfStream),
        speaking: false,
    };
}

function hydrateSelfVoice() {
    const me = UserStore.getCurrentUser()?.id;
    if (!me) return;
    const vs = VoiceStateStore.getVoiceStateForUser(String(me));
    if (!vs) return;
    currentGuildId = vs.guild_id ? String(vs.guild_id) : null;
    currentChannelId = vs.channel_id ? String(vs.channel_id) : null;
    selfMute = Boolean(vs.self_mute);
    selfDeaf = Boolean(vs.self_deaf);
    userChannels.set(String(me), currentChannelId);
    if (currentChannelId) hydrateChannelMembers(currentChannelId);
}

function scheduleReconnect() {
    if (stopped) return;
    if (retryTimer !== null) clearTimeout(retryTimer);
    retryTimer = setTimeout(() => {
        retryTimer = null;
        if (!stopped) connectWebsocket();
    }, 5000);
}

function handleIncoming(msg: Record<string, any>) {
    switch (msg.cmd) {
        case "TOGGLE_MUTE":
            VoiceActions.toggleSelfMute();
            break;
        case "TOGGLE_DEAF":
            VoiceActions.toggleSelfDeaf();
            break;
        case "DISCONNECT":
            sendGatewayPayload(4, { guild_id: currentGuildId, channel_id: null, self_mute: selfMute, self_deaf: selfDeaf });
            break;
        case "STOP_STREAM": {
            const me = UserStore.getCurrentUser()?.id;
            if (!me || !currentChannelId) return;
            const streamKey = currentGuildId
                ? `guild:${currentGuildId}:${currentChannelId}:${me}`
                : `call:${currentChannelId}:${me}`;
            sendGatewayPayload(19, { stream_key: streamKey });
            break;
        }
        case "NAVIGATE": {
            if (!msg.guild_id || !msg.channel_id || !msg.message_id) break;
            openChannel?.(String(msg.channel_id), String(msg.guild_id), String(msg.message_id));
            break;
        }
        case "SET_VOICE_CHANNEL_CHAT":
            voiceChatEnabled = msg.enabled === true;
            break;
    }
}

function connectWebsocket() {
    voiceChatEnabled = false;
    if (ws) {
        const prev = ws;
        ws = null;
        wsOpen = false;
        prev.close();
    }
    const port = Math.max(1, Math.min(65535, Number(settings.store.port) || 6888));
    try {
        let socket: ReturnType<typeof connectWs> | null = null;
        socket = connectWs(`ws://127.0.0.1:${port}/`, {
            async onOpen() {
                if (stopped || ws !== socket) return;
                wsOpen = true;
                const userId = UserStore.getCurrentUser()?.id;
                if (userId) sendOrbolay({ cmd: "REGISTER_CONFIG", userId: String(userId) });
                sendOrbolay({ cmd: "STREAMER_MODE", enabled: StreamerModeStore.enabled });
                showToast?.("Connected to Orbolay server", "success");

                hydrateSelfVoice();
                if (currentChannelId) {
                    const states = VoiceStateStore.getVoiceStatesForChannel(currentChannelId);
                    hydrateChannelMembers(currentChannelId, states);
                    sendOrbolay({
                        cmd: "CHANNEL_JOINED",
                        states: await Promise.all(states.map(s => stateToPayload(currentGuildId, s))),
                    });
                    sendSoundboardUpdate();
                }
            },
            onMessage(raw) {
                if (stopped || ws !== socket) return;
                try {
                    const parsed = JSON.parse(raw);
                    if (parsed && typeof parsed === "object") handleIncoming(parsed);
                } catch {
                    // ignore malformed payload
                }
            },
            onClose() {
                if (ws !== socket) return;
                wsOpen = false;
                ws = null;
                scheduleReconnect();
            },
            onError() {
                if (ws !== socket) return;
                wsOpen = false;
                ws = null;
                socket?.close();
                scheduleReconnect();
            },
        });
        ws = socket;
    } catch {
        ws = null;
        scheduleReconnect();
    }
}

definePlugin({
    name: "OrbolayBridge",
    description: "Bridge plugin to connect Orbolay to Discord",
    tags: ["Utility", "Voice"],
    authors: [EquicordDevs.SpikeHD],
    settings,

    start() {
        stopped = false;
        if (retryTimer !== null) {
            clearTimeout(retryTimer);
            retryTimer = null;
        }
        hydrateSelfVoice();
        connectWebsocket();
    },

    stop() {
        stopped = true;
        if (retryTimer !== null) {
            clearTimeout(retryTimer);
            retryTimer = null;
        }
        wsOpen = false;
        const prev = ws;
        ws = null;
        prev?.close();
        voiceChatEnabled = false;
        currentGuildId = null;
        currentChannelId = null;
        selfMute = false;
        selfDeaf = false;
        userChannels.clear();
        guildSounds.clear();
    },

    gateway: {
        READY(data: Record<string, any>) {
            userChannels.clear();
            guildSounds.clear();
            if (Array.isArray(data?.guilds)) {
                for (const g of data.guilds) {
                    if (typeof g?.id === "string" && Array.isArray(g.soundboard_sounds)) {
                        recordGuildSounds(g.id, g.soundboard_sounds);
                    }
                    if (Array.isArray(g?.voice_states)) {
                        for (const vs of g.voice_states) {
                            if (vs?.user_id) {
                                userChannels.set(String(vs.user_id), vs.channel_id ? String(vs.channel_id) : null);
                            }
                        }
                    }
                }
            }
            hydrateSelfVoice();
            const userId = UserStore.getCurrentUser()?.id;
            if (userId) sendOrbolay({ cmd: "REGISTER_CONFIG", userId: String(userId) });
        },
        GUILD_CREATE(g: Record<string, any>) {
            if (typeof g?.id === "string" && Array.isArray(g.soundboard_sounds)) {
                recordGuildSounds(g.id, g.soundboard_sounds);
            }
            if (Array.isArray(g?.voice_states)) {
                for (const vs of g.voice_states) {
                    if (vs?.user_id) {
                        userChannels.set(String(vs.user_id), vs.channel_id ? String(vs.channel_id) : null);
                    }
                }
            }
        },
        GUILD_DELETE(g: { id?: string }) {
            if (typeof g?.id === "string") guildSounds.delete(g.id);
        },
        SOUNDBOARD_SOUNDS(data: { guild_id?: string; soundboard_sounds?: unknown[] }) {
            const key = data?.guild_id ? String(data.guild_id) : "0";
            recordGuildSounds(key, data?.soundboard_sounds);
        },
        GUILD_SOUNDBOARD_SOUNDS_UPDATE(data: { guild_id?: string; soundboard_sounds?: unknown[] }) {
            const key = data?.guild_id ? String(data.guild_id) : "0";
            recordGuildSounds(key, data?.soundboard_sounds);
            if (currentChannelId) sendSoundboardUpdate();
        },
        GUILD_SOUNDBOARD_SOUND_CREATE(sound: Record<string, any>) {
            const payload = toSoundboardPayload(sound);
            if (!payload) return;
            const key = payload.guild_id ?? "0";
            let map = guildSounds.get(key);
            if (!map) {
                map = new Map();
                guildSounds.set(key, map);
            }
            map.set(payload.sound_id, payload);
            if (currentChannelId) sendSoundboardUpdate();
        },
        GUILD_SOUNDBOARD_SOUND_UPDATE(sound: Record<string, any>) {
            const payload = toSoundboardPayload(sound);
            if (!payload) return;
            const key = payload.guild_id ?? "0";
            let map = guildSounds.get(key);
            if (!map) {
                map = new Map();
                guildSounds.set(key, map);
            }
            map.set(payload.sound_id, payload);
            if (currentChannelId) sendSoundboardUpdate();
        },
        GUILD_SOUNDBOARD_SOUND_DELETE(data: { guild_id?: string; sound_id?: string }) {
            if (!data?.sound_id) return;
            const key = data.guild_id ? String(data.guild_id) : "0";
            guildSounds.get(key)?.delete(String(data.sound_id));
            if (currentChannelId) sendSoundboardUpdate();
        },
        async VOICE_STATE_UPDATE(data: Record<string, any>) {
            const me = UserStore.getCurrentUser()?.id ? String(UserStore.getCurrentUser()!.id) : null;
            const uid = String(data?.user_id ?? "");
            if (!uid) return;

            const guildId = data.guild_id ? String(data.guild_id) : null;
            const channelId = data.channel_id ? String(data.channel_id) : null;
            const oldChannelId = userChannels.get(uid) ?? null;
            userChannels.set(uid, channelId);

            if (me && uid === me) {
                const prevChannel = currentChannelId;
                currentGuildId = guildId;
                currentChannelId = channelId;
                selfMute = Boolean(data.self_mute);
                selfDeaf = Boolean(data.self_deaf);

                if (channelId && channelId !== prevChannel) {
                    const states = VoiceStateStore.getVoiceStatesForChannel(channelId);
                    const hasSelf = states.some(s => String(s?.user_id ?? "") === uid);
                    const allStates = hasSelf ? states : [...states, data];
                    hydrateChannelMembers(channelId, allStates);
                    sendOrbolay({
                        cmd: "CHANNEL_JOINED",
                        states: await Promise.all(allStates.map(s => stateToPayload(guildId, s))),
                    });
                    sendSoundboardUpdate();
                    return;
                }
                if (!channelId && prevChannel) {
                    sendOrbolay({ cmd: "CHANNEL_LEFT" });
                    return;
                }
            }

            if (currentChannelId && (channelId === currentChannelId || oldChannelId === currentChannelId)) {
                sendOrbolay({
                    cmd: "VOICE_STATE_UPDATE",
                    state: await stateToPayload(guildId, data),
                });
            }
        },
        "equicord:notification"({ channelId, messageId }: Equicord.MessageNotification) {
            const message = MessageStore.getMessage(channelId, messageId);
            if (!message?.author?.id) return;
            const guildId = message.guild_id ?? ChannelStore.getChannel(channelId)?.guild_id ?? null;
            const authorId = String(message.author.id);
            sendOrbolay({
                cmd: "MESSAGE_NOTIFICATION",
                message: {
                    title: resolveUsername(guildId, authorId) ?? message.author.username,
                    body: message.content,
                    icon: message.author.avatar ? `https://cdn.discordapp.com/avatars/${authorId}/${message.author.avatar}.png` : undefined,
                    guildId,
                    channelId,
                    messageId,
                },
            });
        },
        "equicord:speaking"({ userId, speakingFlags }: { userId: string; speakingFlags: number; }) {
            sendOrbolay({ cmd: "VOICE_STATE_UPDATE", state: { userId, speaking: speakingFlags === 1 } });
        },
        "equicord:streamer-mode"({ enabled }: { enabled: boolean; }) {
            sendOrbolay({ cmd: "STREAMER_MODE", enabled });
        },
        async MESSAGE_CREATE(data: Record<string, any>) {
            if (!voiceChatEnabled || !currentChannelId || !data?.channel_id || !data?.guild_id) return;
            if (StreamerModeStore.enabled) return;
            const channelId = String(data.channel_id);
            if (channelId !== currentChannelId) return;

            const author = data.author;
            if (!author?.id) return;
            const guildId = String(data.guild_id);
            const rel = RelationshipStore.getRelationship(String(author.id));
            const blocked = rel?.type === 2 || Boolean(rel?.user_ignored);
            const nick = await customNameFor(guildId, String(author.id)) || resolveUsername(guildId, String(author.id)) || null;

            sendOrbolay({
                cmd: "VOICE_CHANNEL_MESSAGE",
                channel_id: channelId,
                channel_name: ChannelStore.getChannel(channelId)?.name ?? null,
                guild_name: GuildStore.getGuild(guildId)?.name ?? null,
                message: {
                    id: String(data.id ?? ""),
                    type: Number(data.type ?? 0),
                    guild_id: guildId,
                    content: String(data.content ?? ""),
                    nick,
                    blocked,
                    author: {
                        id: String(author.id),
                        username: String(author.username ?? ""),
                        global_name: author.global_name ?? null,
                        avatar: author.avatar ?? null,
                    },
                    mentions: Array.isArray(data.mentions)
                        ? data.mentions.map((m: any) => ({
                            id: String(m?.id ?? ""),
                            username: String(m?.username ?? ""),
                            global_name: m?.global_name ?? null,
                        }))
                        : [],
                },
            });
        },
    },
});
