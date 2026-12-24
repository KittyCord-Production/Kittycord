import { definePluginSettings, migrateSettingFromStorage, migrateSettingsFromPlugin } from "@api/Settings";
import { ChannelStore, GuildStore, UserStore, VoiceStateStore } from "@api/Stores";
import { Devs } from "@utils/constants";
import { speak } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const STAGE_CHANNEL_TYPE = 13;

interface UserIdentity {
    username: string;
    displayName: string;
    nickname: string;
}

let selfId: string | null = null;
let sessionId: string | null = null;
const userChannels = new Map<string, string>();
const userMute = new Map<string, boolean>();
const userDeaf = new Map<string, boolean>();
const userIdentities = new Map<string, UserIdentity>();
const channelNames = new Map<string, string>();
const channelTypes = new Map<string, number>();

function cleanName(str: string): string {
    const replacer = settings.store.latinOnly
        ? /[^\p{Script=Latin}\p{Number}\p{Punctuation}\s]/gu
        : /[^\p{Letter}\p{Number}\p{Punctuation}\s]/gu;

    return str
        .normalize("NFKC")
        .replace(replacer, "")
        .replace(/_{2,}/g, "_")
        .trim();
}

function formatTemplate(
    template: string,
    user: string,
    channel: string,
    displayName = user,
    nickname = displayName,
): string {
    return template
        .replace(/\{\{USER\}\}/gi, cleanName(user) || (user ? "Someone" : ""))
        .replace(/\{\{DISPLAY_NAME\}\}/gi, cleanName(displayName) || (displayName ? "Someone" : ""))
        .replace(/\{\{NICKNAME\}\}/gi, cleanName(nickname) || (nickname ? "Someone" : ""))
        .replace(/\{\{CHANNEL\}\}/gi, cleanName(channel) || "channel")
        .trim();
}

function narrate(text: string): void {
    if (!text) return;
    const voice = settings.store.voice;
    const rawRate = Number(settings.store.rate);
    const rawVolume = Number(settings.store.volume);
    const rate = Number.isFinite(rawRate) && rawRate > 0 ? rawRate : 1;
    const volume = Number.isFinite(rawVolume) && rawVolume >= 0 ? rawVolume : 1;
    speak?.(text, rate, volume, voice);
}

const SAMPLE_TYPES = ["join", "leave", "move", "mute", "unmute", "deafen", "undeafen"] as const;

function handleAction(action: string, value?: string) {
    if (action === "setVoice") {
        settings.store.voice = (value ?? "").trim();
    } else if (action.startsWith("sample:")) {
        const key = `${action.slice("sample:".length)}Message` as keyof typeof settings.store;
        const tmpl = settings.store[key];
        if (typeof tmpl === "string") {
            const me = UserStore.getCurrentUser();
            const uname = me?.username || "Kittycord";
            narrate(formatTemplate(tmpl, uname, "general", me?.global_name || uname, uname));
        }
    }
}

const settings = definePluginSettings({
    voice: {
        type: OptionType.COMPONENT,
        default: "" as string,
        render: (): Equicord.UiNode => ({
            type: "stack",
            gap: 8,
            children: [
                { type: "heading", title: "Voice" },
                { type: "input", id: "vcn-voice", value: settings.store.voice, placeholder: "Select a voice", action: "setVoice" },
            ],
        }),
        onAction: handleAction,
    },
    volume: {
        type: OptionType.SLIDER,
        description: "Narrator Volume",
        default: 1,
        markers: [0, 0.25, 0.5, 0.75, 1],
        stickToMarkers: false,
    },
    rate: {
        type: OptionType.SLIDER,
        description: "Narrator Speed",
        default: 1,
        markers: [0.1, 0.5, 1, 2, 5, 10],
        stickToMarkers: false,
    },
    sayOwnName: {
        description: "Say own name",
        type: OptionType.BOOLEAN,
        default: false,
    },
    latinOnly: {
        description: "Strip non latin characters from names before saying them",
        type: OptionType.BOOLEAN,
        default: false,
    },
    joinMessage: {
        type: OptionType.STRING,
        description: "Join Message",
        default: "{{USER}} joined",
    },
    leaveMessage: {
        type: OptionType.STRING,
        description: "Leave Message",
        default: "{{USER}} left",
    },
    moveMessage: {
        type: OptionType.STRING,
        description: "Move Message",
        default: "{{USER}} moved to {{CHANNEL}}",
    },
    muteMessage: {
        type: OptionType.STRING,
        description: "Mute Message (only self for now)",
        default: "{{USER}} muted",
    },
    unmuteMessage: {
        type: OptionType.STRING,
        description: "Unmute Message (only self for now)",
        default: "{{USER}} unmuted",
    },
    deafenMessage: {
        type: OptionType.STRING,
        description: "Deafen Message (only self for now)",
        default: "{{USER}} deafened",
    },
    undeafenMessage: {
        type: OptionType.STRING,
        description: "Undeafen Message (only self for now)",
        default: "{{USER}} undeafened",
    },
});

function recordUser(id: string, username?: string, globalName?: string | null, nick?: string | null): void {
    const prev = userIdentities.get(id);
    const uname = username || prev?.username || id;
    const dname = globalName || prev?.displayName || uname;
    const nname = nick || prev?.nickname || dname;
    userIdentities.set(id, { username: uname, displayName: dname, nickname: nname });
}

function recordChannel(ch: Record<string, any>): void {
    if (typeof ch?.id !== "string") return;
    if (typeof ch.name === "string") channelNames.set(ch.id, ch.name);
    if (typeof ch.type === "number") channelTypes.set(ch.id, ch.type);
}

function recordVoiceState(vs: Record<string, any>): void {
    if (typeof vs?.user_id === "string" && typeof vs?.channel_id === "string" && vs.channel_id) {
        userChannels.set(vs.user_id, vs.channel_id);
        userMute.set(vs.user_id, Boolean(vs.self_mute || vs.mute));
        userDeaf.set(vs.user_id, Boolean(vs.self_deaf || vs.deaf));
    }
}

function hydrateVoiceStates(): void {
    const allVoiceStates = (VoiceStateStore as { voiceStates?: () => Record<string, any>[] }).voiceStates?.();
    if (Array.isArray(allVoiceStates)) {
        for (const vs of allVoiceStates) recordVoiceState(vs);
    }
    for (const ch of ChannelStore.getChannels()) {
        if (typeof ch?.id !== "string") continue;
        const t = Number(ch.type);
        if (t !== 2 && t !== 13) continue;
        for (const vs of VoiceStateStore.getVoiceStatesForChannel(ch.id)) {
            recordVoiceState(vs);
        }
    }
}

function recordGuild(g: Record<string, any>): void {
    if (Array.isArray(g?.channels)) {
        for (const ch of g.channels) recordChannel(ch);
    }
    if (Array.isArray(g?.members)) {
        for (const m of g.members) {
            if (typeof m?.user?.id === "string") {
                recordUser(m.user.id, m.user.username, m.user.global_name, m.nick);
            }
        }
    }
    if (Array.isArray(g?.voice_states)) {
        for (const vs of g.voice_states) {
            recordVoiceState(vs);
        }
    }
}

function getChannelName(channelId: string): string {
    return channelNames.get(channelId) ?? ChannelStore.getChannel(channelId)?.name ?? "voice";
}

function isStageChannel(channelId: string | null): boolean {
    if (!channelId) return false;
    const t = channelTypes.get(channelId) ?? ChannelStore.getChannel(channelId)?.type;
    return t === STAGE_CHANNEL_TYPE;
}

migrateSettingsFromPlugin("VcNarrator", "VcNarratorCustom", "enabled");

definePlugin({
    name: "VcNarrator",
    description: "Announces when users join, leave, or move voice channels via narrator",
    authors: [Devs.Ven],
    isVencord: true,
    tags: ["Voice", "Accessibility"],
    settings,
    settingsAboutComponent(): Equicord.UiNode {
        return {
            type: "stack", gap: 8,
            children: [
                { type: "text", text: "You can customise the spoken messages below. You can disable specific messages by setting them to nothing" },
                { type: "text", text: "The special placeholders {{USER}}, {{DISPLAY_NAME}}, {{NICKNAME}} and {{CHANNEL}} will be replaced with the user's name (nothing if it's yourself), the user's display name, the user's nickname on current server and the channel's name respectively" },
                { type: "heading", title: "Play Example Sounds" },
                {
                    type: "row",
                    gap: 6,
                    wrap: true,
                    children: SAMPLE_TYPES.map((t): Equicord.UiNode => ({
                        type: "button",
                        id: `vcn-sample-${t}`,
                        label: t.charAt(0).toUpperCase() + t.slice(1),
                        action: `sample:${t}`,
                    })),
                },
            ],
        };
    },
    onAboutAction: handleAction,

    start() {
        const me = UserStore.getCurrentUser();
        if (typeof me?.id === "string") {
            selfId = me.id;
            recordUser(me.id, me.username, me.global_name);
            const myVs = VoiceStateStore.getVoiceStateForUser(me.id);
            if (typeof myVs?.channel_id === "string") {
                userChannels.set(me.id, myVs.channel_id);
                userMute.set(me.id, Boolean(myVs.self_mute || myVs.mute));
                userDeaf.set(me.id, Boolean(myVs.self_deaf || myVs.deaf));
            }
        }
        for (const g of GuildStore.getGuilds()) recordGuild(g);
        for (const ch of ChannelStore.getChannels()) recordChannel(ch);
        hydrateVoiceStates();
    },

    stop() {
        selfId = null;
        sessionId = null;
        userChannels.clear();
        userMute.clear();
        userDeaf.clear();
        userIdentities.clear();
        channelNames.clear();
        channelTypes.clear();
    },

    gateway: {
        READY(data: Record<string, any>) {
            if (typeof data?.session_id === "string") {
                sessionId = data.session_id;
            }
            if (typeof data?.user?.id === "string") {
                const uid: string = data.user.id;
                selfId = uid;
                recordUser(uid, data.user.username || "You", data.user.global_name);
            }
            if (Array.isArray(data?.guilds)) {
                for (const g of data.guilds) recordGuild(g);
            }
            hydrateVoiceStates();
        },
        READY_SUPPLEMENTAL(data: Record<string, any>) {
            if (Array.isArray(data?.guilds)) {
                for (const g of data.guilds) recordGuild(g);
            }
            hydrateVoiceStates();
        },
        GUILD_CREATE(g: Record<string, any>) {
            recordGuild(g);
        },
        GUILD_MEMBER_UPDATE(m: Record<string, any>) {
            if (typeof m?.user?.id === "string") {
                recordUser(m.user.id, m.user.username, m.user.global_name, m.nick);
            }
        },
        CHANNEL_CREATE(ch: Record<string, any>) {
            recordChannel(ch);
        },
        CHANNEL_UPDATE(ch: Record<string, any>) {
            recordChannel(ch);
        },
        VOICE_STATE_UPDATE(vs: Record<string, any>) {
            const uid = vs?.user_id;
            if (typeof uid !== "string") return;
            const currentSelfId = selfId ?? UserStore.getCurrentUser()?.id ?? null;
            const isSelf = uid === currentSelfId;
            if (isSelf && sessionId && typeof vs.session_id === "string" && vs.session_id !== sessionId) return;
            if (vs.member?.user) {
                recordUser(uid, vs.member.user.username, vs.member.user.global_name, vs.member.nick);
            }
            const prevCh = userChannels.get(uid) ?? null;
            const nextCh: string | null = typeof vs.channel_id === "string" ? vs.channel_id : null;
            const prevMute = userMute.get(uid) ?? false;
            const prevDeaf = userDeaf.get(uid) ?? false;
            const nextMute = Boolean(vs.self_mute || vs.mute);
            const nextDeaf = Boolean(vs.self_deaf || vs.deaf);

            if (nextCh) userChannels.set(uid, nextCh);
            else userChannels.delete(uid);
            userMute.set(uid, nextMute);
            userDeaf.set(uid, nextDeaf);

            const myCh = currentSelfId ? (userChannels.get(currentSelfId) ?? null) : null;
            if (isStageChannel(myCh)) return;

            const storedUser = UserStore.getUser(uid);
            const ident = userIdentities.get(uid) ?? {
                username: storedUser?.username || "Someone",
                displayName: storedUser?.global_name || storedUser?.username || "Someone",
                nickname: storedUser?.global_name || storedUser?.username || "Someone",
            };
            const uName = isSelf && !settings.store.sayOwnName ? "" : ident.username;
            const dName = uName && ident.displayName;
            const nName = uName && ident.nickname;

            if (isSelf) {
                if (prevCh === nextCh && nextCh) {
                    if (nextDeaf !== prevDeaf) {
                        narrate(formatTemplate(nextDeaf ? settings.store.deafenMessage : settings.store.undeafenMessage, "", getChannelName(nextCh), "", ""));
                    } else if (nextMute !== prevMute) {
                        narrate(formatTemplate(nextMute ? settings.store.muteMessage : settings.store.unmuteMessage, "", getChannelName(nextCh), "", ""));
                    }
                } else if (nextCh && !prevCh) {
                    narrate(formatTemplate(settings.store.joinMessage, uName, getChannelName(nextCh), dName, nName));
                } else if (!nextCh && prevCh) {
                    narrate(formatTemplate(settings.store.leaveMessage, uName, getChannelName(prevCh), dName, nName));
                } else if (nextCh && prevCh && nextCh !== prevCh) {
                    narrate(formatTemplate(settings.store.moveMessage, uName, getChannelName(nextCh), dName, nName));
                }
                return;
            }

            if (!myCh) return;
            if (nextCh === myCh && prevCh !== myCh) {
                narrate(formatTemplate(prevCh ? settings.store.moveMessage : settings.store.joinMessage, uName, getChannelName(myCh), dName, nName));
            } else if (prevCh === myCh && !nextCh) {
                narrate(formatTemplate(settings.store.leaveMessage, uName, getChannelName(myCh), dName, nName));
            } else if (prevCh === myCh && nextCh && nextCh !== myCh) {
                narrate(formatTemplate(settings.store.moveMessage, uName, getChannelName(nextCh), dName, nName));
            }
        },
    },
});

migrateSettingFromStorage("voice", "selectedVoice", voice => typeof voice === "string");
