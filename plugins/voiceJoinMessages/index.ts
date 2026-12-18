import { sendBotMessage } from "@api/Commands";
import { definePluginSettings } from "@api/Settings";
import { ChannelStore, GuildStore, PermissionStore, RelationshipStore, UserStore, VoiceStateStore } from "@api/Stores";
import { Devs, PermissionsBits } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

const settings = definePluginSettings({
    friendDirectMessages: {
        type: OptionType.BOOLEAN,
        description: "Recieve notifications in your friends' DMs when they join a voice channel",
        default: true,
    },
    friendDirectMessagesShowMembers: {
        type: OptionType.BOOLEAN,
        description: "Show a list of other members in the voice channel when recieving a DM notification of your friend joining a voice channel",
        default: true,
    },
    friendDirectMessagesShowMemberCount: {
        type: OptionType.BOOLEAN,
        description: "Show the count of other members in the voice channel when recieving a DM notification of your friend joining a voice channel",
        default: false,
    },
    friendDirectMessagesSelf: {
        type: OptionType.BOOLEAN,
        description: "Recieve notifications in your friends' DMs even if you are in the same voice channel as them",
        default: false,
    },
    friendDirectMessagesSilent: {
        type: OptionType.BOOLEAN,
        description: "Join messages in your friends DMs will be silent",
        default: false,
    },
    allowedFriends: {
        type: OptionType.STRING,
        description: "Comma or space separated list of friends' user IDs you want to recieve join messages from",
        default: "",
    },
    ignoredFriends: {
        type: OptionType.STRING,
        description: "Comma or space separated list of friends' user IDs you do NOT want to recieve join messages from",
        default: "",
    },
    ignoreBlockedUsers: {
        type: OptionType.BOOLEAN,
        description: "Do not send messages about blocked users joining/leaving/moving voice channels",
        default: true,
    },
});

let selfId: string | null = null;
let selfVoiceChannel: string | null = null;
const friends = new Set<string>();
const blocked = new Set<string>();
const userVoiceChannel = new Map<string, string>();
const userNames = new Map<string, string>();

function parseList(raw: string): string[] {
    return raw.split(/[,\s]+/).map(s => s.trim()).filter(Boolean);
}

function isFriend(userId: string): boolean {
    if (friends.has(userId)) return true;
    return RelationshipStore.getRelationship(userId)?.type === 1;
}

function isBlocked(userId: string): boolean {
    if (blocked.has(userId)) return true;
    return RelationshipStore.getRelationship(userId)?.type === 2;
}

function isFriendAllowlisted(userId: string): boolean {
    if (!isFriend(userId)) return false;
    const ignored = parseList(settings.store.ignoredFriends);
    if (ignored.includes(userId)) return false;
    const allowed = parseList(settings.store.allowedFriends);
    if (allowed.length === 0) return true;
    return allowed.includes(userId);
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

function humanJoin(items: string[]): string {
    if (items.length <= 1) return items[0] ?? "";
    if (items.length === 2) return `${items[0]} and ${items[1]}`;
    return `${items.slice(0, -1).join(", ")} and ${items[items.length - 1]}`;
}

function recordGuild(g: Record<string, any>): void {
    if (Array.isArray(g?.voice_states)) {
        for (const vs of g.voice_states) {
            if (typeof vs?.user_id === "string" && typeof vs?.channel_id === "string") {
                userVoiceChannel.set(vs.user_id, vs.channel_id);
                if (vs.user_id === selfId) selfVoiceChannel = vs.channel_id;
            }
        }
    }
    if (Array.isArray(g?.members)) {
        for (const m of g.members) {
            if (typeof m?.user?.id === "string") {
                userNames.set(m.user.id, m.user.global_name || m.user.username || m.user.id);
            }
        }
    }
}

definePlugin({
    name: "VoiceJoinMessages",
    description: "Recieve client-side ephemeral messages when your friends join voice channels",
    authors: [Devs.Sqaaakoi, Devs.thororen],
    tags: ["Servers", "Utility", "Voice"],
    settings,

    start() {
        const me = UserStore.getCurrentUser();
        if (typeof me?.id === "string") {
            selfId = me.id;
            const vs = VoiceStateStore.getVoiceStateForUser(me.id);
            selfVoiceChannel = typeof vs?.channel_id === "string" ? vs.channel_id : null;
        }
        for (const f of RelationshipStore.getFriends()) {
            const id = f?.id ?? f?.user?.id;
            if (typeof id === "string") {
                friends.add(id);
                if (f.user) userNames.set(id, f.user.global_name || f.user.username || id);
            }
        }
        for (const b of RelationshipStore.getBlocked()) {
            const id = b?.id ?? b?.user?.id;
            if (typeof id === "string") blocked.add(id);
        }
        for (const g of GuildStore.getGuilds()) recordGuild(g);
        for (const ch of ChannelStore.getChannels()) {
            if (typeof ch?.id === "string") {
                if (ch.type === 2 || ch.type === 13) {
                    for (const vs of VoiceStateStore.getVoiceStatesForChannel(ch.id)) {
                        if (typeof vs?.user_id === "string") {
                            userVoiceChannel.set(vs.user_id, ch.id);
                            if (vs.user_id === selfId) selfVoiceChannel = ch.id;
                        }
                    }
                }
            }
        }
    },

    stop() {
        selfId = null;
        selfVoiceChannel = null;
        friends.clear();
        blocked.clear();
        userVoiceChannel.clear();
        userNames.clear();
    },

    gateway: {
        READY(data: Record<string, any>) {
            if (typeof data?.user?.id === "string") selfId = data.user.id;
            friends.clear();
            blocked.clear();
            if (Array.isArray(data?.relationships)) {
                for (const rel of data.relationships) {
                    const id = rel?.id ?? rel?.user?.id;
                    if (typeof id !== "string") continue;
                    if (rel.type === 1) friends.add(id);
                    else if (rel.type === 2) blocked.add(id);
                    if (rel.user) {
                        userNames.set(id, rel.user.global_name || rel.user.username || id);
                    }
                }
            }
            if (Array.isArray(data?.guilds)) {
                for (const g of data.guilds) recordGuild(g);
            }
        },
        GUILD_CREATE(g: Record<string, any>) {
            recordGuild(g);
        },
        RELATIONSHIP_ADD(rel: { id?: string; type?: number; user?: { id?: string; username?: string; global_name?: string } }) {
            const id = rel?.id ?? rel?.user?.id;
            if (typeof id !== "string") return;
            friends.delete(id);
            blocked.delete(id);
            if (rel.type === 1) friends.add(id);
            else if (rel.type === 2) blocked.add(id);
            if (rel.user) userNames.set(id, rel.user.global_name || rel.user.username || id);
        },
        RELATIONSHIP_REMOVE(rel: { id?: string; user?: { id?: string } }) {
            const id = rel?.id ?? rel?.user?.id;
            if (typeof id === "string") {
                friends.delete(id);
                blocked.delete(id);
            }
        },
        VOICE_STATE_UPDATE(vs: { user_id?: string; channel_id?: string | null; member?: { user?: { username?: string; global_name?: string } } }) {
            const userId = vs?.user_id;
            if (typeof userId !== "string") return;
            const channelId = typeof vs.channel_id === "string" ? vs.channel_id : null;
            const oldChannelId = userVoiceChannel.get(userId) ?? null;

            if (vs.member?.user) {
                userNames.set(userId, vs.member.user.global_name || vs.member.user.username || userId);
            }

            if (channelId) userVoiceChannel.set(userId, channelId);
            else userVoiceChannel.delete(userId);

            if (userId === selfId) {
                selfVoiceChannel = channelId;
                return;
            }
            if (settings.store.ignoreBlockedUsers && isBlocked(userId)) return;
            if (oldChannelId === channelId) return;

            if (settings.store.friendDirectMessages && !oldChannelId && channelId && isFriendAllowlisted(userId)) {
                if (!PermissionStore.can(PermissionsBits.VIEW_CHANNEL, ChannelStore.getChannel(channelId))) return;
                if (selfVoiceChannel === channelId && !settings.store.friendDirectMessagesSelf) return;

                let extra = "";
                if (settings.store.friendDirectMessagesShowMembers || settings.store.friendDirectMessagesShowMemberCount) {
                    const otherIds = new Set<string>();
                    for (const [uid, cid] of userVoiceChannel.entries()) {
                        if (cid === channelId && uid !== userId) otherIds.add(uid);
                    }
                    for (const st of VoiceStateStore.getVoiceStatesForChannel(channelId)) {
                        if (typeof st?.user_id === "string" && st.user_id !== userId) otherIds.add(st.user_id);
                    }
                    const others = Array.from(otherIds, id => `<@${id}>`);
                    if (others.length === 0) {
                        extra = ", nobody else is in the voice channel";
                    } else {
                        if (settings.store.friendDirectMessagesShowMemberCount) {
                            extra += ` with ${others.length} other member${others.length === 1 ? "" : "s"}`;
                        }
                        if (settings.store.friendDirectMessagesShowMembers) {
                            extra += settings.store.friendDirectMessagesShowMemberCount ? ", " : " with ";
                            extra += humanJoin(others);
                        }
                    }
                }

                const dmChannelId = ChannelStore.getChannels().find(ch => ch?.type === 1
                    && (ch.recipient_ids?.includes(userId) || ch.recipients?.some((r: any) => r?.id === userId)))?.id;
                if (!dmChannelId) return;
                const user = UserStore.getUser(userId);
                sendBotMessage(dmChannelId, {
                    content: `Joined voice channel <#${channelId}>${extra}`,
                    flags: settings.store.friendDirectMessagesSilent ? 64 | 4096 : 64,
                    author: { id: userId, username: user?.username ?? resolveUserName(userId), global_name: user?.global_name ?? null, avatar: user?.avatar ?? null, bot: false },
                });
            }
        },
    },
});
