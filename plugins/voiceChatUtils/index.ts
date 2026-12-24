import { NavContextMenuPatchCallback } from "@api/ContextMenu";
import { RestAPI } from "@api/RestAPI";
import { definePluginSettings } from "@api/Settings";
import { ChannelStore, GuildStore, UserStore, VoiceStateStore } from "@api/Stores";
import { Devs, EquicordDevs } from "@utils/constants";
import { insertTextIntoChatInputBox } from "@utils/discord";
import definePlugin, { OptionType } from "@utils/types";

const settings = definePluginSettings({
    waitAfter: {
        type: OptionType.SLIDER,
        description: "Amount of API actions to perform before waiting (to avoid rate limits)",
        default: 5,
        markers: [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20],
    },
    waitSeconds: {
        type: OptionType.SLIDER,
        description: "Time to wait between each action (in seconds)",
        default: 2,
        markers: [1, 1.5, 2, 2.5, 3, 3.5, 4, 4.5, 5, 5.5, 6, 6.5, 7, 7.5, 8, 8.5, 9, 9.5, 10],
    },
});

let selfId: string | null = null;
let runGeneration = 0;
const activeTimers = new Set<number>();
const userVoice = new Map<string, { guildId: string; channelId: string }>();

function sleepCancellable(ms: number): Promise<void> {
    return new Promise(resolve => {
        const id = setTimeout(() => {
            activeTimers.delete(id);
            resolve();
        }, ms);
        activeTimers.add(id);
    });
}

function recordGuildVoiceStates(g: Record<string, any>): void {
    if (typeof g?.id !== "string" || !Array.isArray(g.voice_states)) return;
    for (const vs of g.voice_states) {
        if (typeof vs?.user_id === "string" && typeof vs?.channel_id === "string") {
            userVoice.set(vs.user_id, { guildId: g.id, channelId: vs.channel_id });
        }
    }
}

function getChannelVoiceContext(preferredChannelId?: string, preferredGuildId?: string): { guildId: string; channelId: string; userIds: string[] } | null {
    const meId = selfId ?? UserStore.getCurrentUser()?.id ?? null;
    const selfState = meId ? userVoice.get(meId) : undefined;
    const channelId = preferredChannelId || selfState?.channelId || (meId ? VoiceStateStore.getVoiceStateForUser(meId)?.channel_id : undefined);
    if (!channelId) return null;

    const ch = ChannelStore.getChannel(channelId);
    const guildId = preferredGuildId || ch?.guild_id || (selfState && selfState.channelId === channelId ? selfState.guildId : undefined);
    if (!guildId) return null;

    const ids = new Set<string>();
    for (const [uid, st] of userVoice) {
        if (st.guildId === guildId && st.channelId === channelId) ids.add(uid);
    }
    for (const st of VoiceStateStore.getVoiceStatesForChannel(channelId)) {
        if (typeof st?.user_id === "string") ids.add(st.user_id);
    }
    return { guildId, channelId, userIds: Array.from(ids) };
}

async function runBulkPatch(
    guildId: string,
    userIds: string[],
    body: Record<string, Equicord.Json>,
    bypassSelf = false,
): Promise<void> {
    const meId = selfId ?? UserStore.getCurrentUser()?.id ?? null;
    const targets = bypassSelf ? userIds : userIds.filter(uid => uid !== meId);
    if (targets.length === 0) return;

    const batch = Math.max(1, Math.round(Number(settings.store.waitAfter) || 5));
    const waitMs = Math.max(0, (Number(settings.store.waitSeconds) || 2) * 1000);
    const gen = runGeneration;
    let count = 0;
    for (const uid of targets) {
        if (gen !== runGeneration) return;
        await RestAPI.patch({ url: `/guilds/${guildId}/members/${uid}`, body }).catch(() => {});
        count++;
        if (count % batch === 0 && count < targets.length && waitMs > 0) {
            await sleepCancellable(waitMs);
            if (gen !== runGeneration) return;
        }
    }
}

const VoiceChannelContext: NavContextMenuPatchCallback = (children, { channelId }) => {
    const channel = channelId ? ChannelStore.getChannel(channelId) : undefined;
    if (!channel || (channel.type !== 2 && channel.type !== 13)) return;
    if (!getChannelVoiceContext(channelId, channel.guild_id)?.userIds.length) return;
    const voiceChannels = ChannelStore.getChannels(channel.guild_id)
        .filter(ch => (ch.type === 2 || ch.type === 13) && ch.id !== channel.id)
        .sort((a, b) => (a.position ?? 0) - (b.position ?? 0));
    const patchAll = (body: Record<string, Equicord.Json>, bypassSelf = false) => () => {
        const ctx = getChannelVoiceContext(channelId, channel.guild_id);
        if (ctx) void runBulkPatch(ctx.guildId, ctx.userIds, body, bypassSelf);
    };
    const mentionAll = () => {
        const meId = selfId ?? UserStore.getCurrentUser()?.id ?? null;
        const mentions = getChannelVoiceContext(channelId, channel.guild_id)?.userIds
            .filter(uid => uid !== meId)
            .map(uid => `<@${uid}>`) ?? [];
        if (mentions.length) insertTextIntoChatInputBox(`${mentions.join(" ")} `);
    };
    children.splice(-1, 0, {
        id: "voice-tools",
        label: "Voice Tools",
        children: [
            { id: "voice-tools-mention-all", label: "Mention all Users", onClick: mentionAll },
            { id: "voice-tools-disconnect-all", label: "Disconnect all", onClick: patchAll({ channel_id: null }) },
            { id: "voice-tools-mute-all", label: "Mute all", onClick: patchAll({ mute: true }) },
            { id: "voice-tools-unmute-all", label: "Unmute all", onClick: patchAll({ mute: false }) },
            { id: "voice-tools-deafen-all", label: "Deafen all", onClick: patchAll({ deaf: true }) },
            { id: "voice-tools-undeafen-all", label: "Undeafen all", onClick: patchAll({ deaf: false }) },
            {
                id: "voice-tools-move-all",
                label: "Move all",
                children: voiceChannels.map(vc => ({ id: String(vc.id), label: String(vc.name), onClick: patchAll({ channel_id: vc.id }, true) })),
            },
        ],
    });
};

definePlugin({
    name: "VoiceChatUtilities",
    description: "This plugin allows you to perform multiple actions on an entire channel (move, mute, disconnect, etc.) (originally by dutake)",
    authors: [Devs.D3SOX, EquicordDevs.nickwoah],
    tags: ["Chat", "Servers", "Voice"],
    settings,

    contextMenus: {
        "channel-context": VoiceChannelContext,
    },

    start() {
        const me = UserStore.getCurrentUser();
        if (typeof me?.id === "string") selfId = me.id;
        for (const g of GuildStore.getGuilds()) recordGuildVoiceStates(g);
    },

    stop() {
        runGeneration++;
        for (const id of activeTimers) clearTimeout(id);
        activeTimers.clear();
        selfId = null;
        userVoice.clear();
    },

    gateway: {
        READY(data: { user?: { id?: string }; guilds?: Record<string, any>[] }) {
            if (typeof data?.user?.id === "string") selfId = data.user.id;
            userVoice.clear();
            if (Array.isArray(data?.guilds)) {
                for (const g of data.guilds) recordGuildVoiceStates(g);
            }
        },
        GUILD_CREATE(g: Record<string, any>) {
            recordGuildVoiceStates(g);
        },
        VOICE_STATE_UPDATE(vs: { user_id?: string; guild_id?: string; channel_id?: string | null }) {
            if (typeof vs?.user_id !== "string") return;
            if (typeof vs.channel_id === "string" && typeof vs.guild_id === "string") {
                userVoice.set(vs.user_id, { guildId: vs.guild_id, channelId: vs.channel_id });
            } else {
                userVoice.delete(vs.user_id);
            }
        },
    },
});
