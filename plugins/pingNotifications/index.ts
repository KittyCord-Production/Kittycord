import { showNotification } from "@api/Notifications";
import { definePluginSettings } from "@api/Settings";
import { ChannelStore, PresenceStore, RelationshipStore, SelectedChannelStore, UserStore } from "@api/Stores";
import { EquicordDevs } from "@utils/constants";
import { openChannel } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const settings = definePluginSettings({
    friends: {
        type: OptionType.BOOLEAN,
        default: false,
        description: "Notify when friends send messages in servers",
    },
    mentions: {
        type: OptionType.BOOLEAN,
        default: true,
        description: "Notify when someone @mentions you directly",
    },
    dms: {
        type: OptionType.BOOLEAN,
        default: true,
        description: "Notify for direct messages (DMs)",
    },
    showInActive: {
        type: OptionType.BOOLEAN,
        default: false,
        description: "Show notifications even for currently active channel",
    },
    ignoreMuted: {
        type: OptionType.BOOLEAN,
        default: true,
        description: "Skip notifications from muted servers, channels, or users",
    },
});

interface ChannelInfo {
    id: string;
    name?: string;
    type: number;
    guildId?: string;
    parentId?: string;
    recipientIds?: string[];
}

let selfId: string | null = null;
let selfStatus = "online";
let activeChannelId: string | null = null;
const friends = new Set<string>();
const blocked = new Set<string>();
const channels = new Map<string, ChannelInfo>();
const mutedGuilds = new Set<string>();
const mutedChannels = new Set<string>();

function isMuteActive(muted: unknown, muteConfig: Record<string, any> | null | undefined): boolean {
    if (!muted) return false;
    const endTime = muteConfig?.end_time;
    if (typeof endTime === "string") {
        const parsed = Date.parse(endTime);
        if (!Number.isNaN(parsed) && parsed <= Date.now()) return false;
    }
    return true;
}

function recordChannel(ch: Record<string, any>, guildId?: string): void {
    if (!ch || typeof ch.id !== "string") return;
    const recipients = Array.isArray(ch.recipients)
        ? ch.recipients.map((r: any) => (typeof r === "string" ? r : r?.id)).filter((id: unknown) => typeof id === "string")
        : Array.isArray(ch.recipient_ids)
            ? ch.recipient_ids.filter((id: unknown) => typeof id === "string")
            : undefined;
    channels.set(ch.id, {
        id: ch.id,
        name: typeof ch.name === "string" ? ch.name : undefined,
        type: typeof ch.type === "number" ? ch.type : 0,
        guildId: typeof ch.guild_id === "string" ? ch.guild_id : guildId,
        parentId: typeof ch.parent_id === "string" ? ch.parent_id : undefined,
        recipientIds: recipients,
    });
}

function recordGuildSettings(entry: Record<string, any>): void {
    if (!entry) return;
    if (typeof entry.guild_id === "string") {
        if (isMuteActive(entry.muted, entry.mute_config)) mutedGuilds.add(entry.guild_id);
        else mutedGuilds.delete(entry.guild_id);
    }
    if (Array.isArray(entry.channel_overrides)) {
        for (const ov of entry.channel_overrides) {
            if (typeof ov?.channel_id !== "string") continue;
            if (isMuteActive(ov.muted, ov.mute_config)) mutedChannels.add(ov.channel_id);
            else mutedChannels.delete(ov.channel_id);
        }
    }
}

function hydrateFromStores(): void {
    const me = UserStore.getCurrentUser();
    if (typeof me?.id === "string") selfId = me.id;
    const status = PresenceStore.getStatus()?.status;
    if (typeof status === "string" && status) selfStatus = status;
    for (const rel of RelationshipStore.getFriends()) {
        const id = rel?.id ?? rel?.user?.id;
        if (typeof id === "string") friends.add(id);
    }
    for (const rel of RelationshipStore.getBlocked()) {
        const id = rel?.id ?? rel?.user?.id;
        if (typeof id === "string") blocked.add(id);
    }
    for (const ch of ChannelStore.getChannels()) {
        recordChannel(ch);
    }
}

function formatContent(message: Record<string, any>): string {
    let content = typeof message.content === "string" ? message.content : "";
    if (Array.isArray(message.mentions)) {
        for (const user of message.mentions) {
            if (user?.id && user?.username) {
                const escapedId = String(user.id).replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
                content = content.replace(new RegExp(`<@!?${escapedId}>`, "g"), `@${user.username}`);
            }
        }
    }
    return content.slice(0, 200) + (content.length > 200 ? "..." : "");
}

function isMuted(ch: ChannelInfo | undefined, guildId: string | undefined, channelId: string): boolean {
    if (!settings.store.ignoreMuted) return false;
    if (mutedChannels.has(channelId)) return true;
    if (guildId && mutedGuilds.has(guildId)) return true;
    if (ch?.parentId && mutedChannels.has(ch.parentId)) return true;
    if (ch && (ch.type === 1 || ch.type === 3) && ch.recipientIds) {
        for (const uid of ch.recipientIds) {
            if (blocked.has(uid)) return true;
        }
    }
    return false;
}

definePlugin({
    name: "PingNotifications",
    description: "Customizable notifications with improved mention formatting",
    authors: [EquicordDevs.smuki],
    tags: ["Chat", "Friends", "Notifications", "Servers"],
    settings,

    start() {
        selfId = null;
        selfStatus = "online";
        activeChannelId = null;
        friends.clear();
        blocked.clear();
        channels.clear();
        mutedGuilds.clear();
        mutedChannels.clear();
        hydrateFromStores();
    },

    stop() {
        selfId = null;
        selfStatus = "online";
        activeChannelId = null;
        friends.clear();
        blocked.clear();
        channels.clear();
        mutedGuilds.clear();
        mutedChannels.clear();
    },

    onBeforeMessageSend(channelId) {
        if (channelId) activeChannelId = channelId;
    },

    onBeforeRestRequest(req) {
        if (req.method === "GET" || req.method === "POST") {
            const match = req.url.match(/\/channels\/([^/?#]+)\/messages(?:\/[^/?#]+\/ack)?(?:\?|$)/);
            if (match?.[1]) activeChannelId = match[1];
        }
    },

    gateway: {
        READY(data: Record<string, any>) {
            if (typeof data?.user?.id === "string") selfId = data.user.id;
            if (Array.isArray(data?.sessions) && data.sessions[0]?.status) {
                selfStatus = data.sessions[0].status;
            }
            friends.clear();
            blocked.clear();
            channels.clear();
            mutedGuilds.clear();
            mutedChannels.clear();
            if (Array.isArray(data?.relationships)) {
                for (const rel of data.relationships) {
                    const id = rel?.id ?? rel?.user?.id;
                    if (typeof id !== "string") continue;
                    if (rel.type === 1) friends.add(id);
                    else if (rel.type === 2) blocked.add(id);
                }
            }
            if (Array.isArray(data?.private_channels)) {
                for (const ch of data.private_channels) recordChannel(ch);
            }
            if (Array.isArray(data?.guilds)) {
                for (const g of data.guilds) {
                    if (Array.isArray(g?.channels)) {
                        for (const ch of g.channels) recordChannel(ch, g.id);
                    }
                }
            }
            const ugs = data?.user_guild_settings?.entries ?? data?.user_guild_settings;
            if (Array.isArray(ugs)) {
                for (const entry of ugs) recordGuildSettings(entry);
            }
        },
        SESSIONS_REPLACE(data: { status?: string }[]) {
            if (Array.isArray(data) && data[0]?.status) selfStatus = data[0].status;
        },
        PRESENCE_UPDATE(data: { user?: { id?: string }; status?: string }) {
            if (selfId && data?.user?.id === selfId && typeof data.status === "string") {
                selfStatus = data.status;
            }
        },
        RELATIONSHIP_ADD(rel: { id?: string; type?: number; user?: { id?: string } }) {
            const id = rel?.id ?? rel?.user?.id;
            if (typeof id !== "string") return;
            friends.delete(id);
            blocked.delete(id);
            if (rel.type === 1) friends.add(id);
            else if (rel.type === 2) blocked.add(id);
        },
        RELATIONSHIP_UPDATE(rel: { id?: string; type?: number; user?: { id?: string } }) {
            const id = rel?.id ?? rel?.user?.id;
            if (typeof id !== "string") return;
            friends.delete(id);
            blocked.delete(id);
            if (rel.type === 1) friends.add(id);
            else if (rel.type === 2) blocked.add(id);
        },
        RELATIONSHIP_REMOVE(rel: { id?: string; user?: { id?: string } }) {
            const id = rel?.id ?? rel?.user?.id;
            if (typeof id === "string") {
                friends.delete(id);
                blocked.delete(id);
            }
        },
        CHANNEL_CREATE(ch: Record<string, any>) {
            recordChannel(ch);
        },
        CHANNEL_UPDATE(ch: Record<string, any>) {
            recordChannel(ch);
        },
        CHANNEL_DELETE(ch: { id?: string }) {
            if (typeof ch?.id === "string") {
                channels.delete(ch.id);
                mutedChannels.delete(ch.id);
            }
        },
        GUILD_CREATE(g: { id?: string; channels?: Record<string, any>[] }) {
            if (Array.isArray(g?.channels)) {
                for (const ch of g.channels) recordChannel(ch, g.id);
            }
        },
        GUILD_DELETE(g: { id?: string }) {
            if (typeof g?.id !== "string") return;
            mutedGuilds.delete(g.id);
            for (const [id, ch] of channels) {
                if (ch.guildId === g.id) channels.delete(id);
            }
        },
        USER_GUILD_SETTINGS_UPDATE(entry: Record<string, any>) {
            recordGuildSettings(entry);
        },
        MESSAGE_CREATE(msg: Record<string, any>) {
            const currentUserId = selfId ?? (typeof UserStore.getCurrentUser()?.id === "string" ? String(UserStore.getCurrentUser()!.id) : null);
            if (!msg?.channel_id || msg.state === "SENDING" || !currentUserId) return;
            if (msg.author?.id === currentUserId) return;
            if (selfStatus === "dnd") return;

            let ch = channels.get(msg.channel_id);
            if (!ch) {
                const storeCh = ChannelStore.getChannel(msg.channel_id);
                if (storeCh) {
                    recordChannel(storeCh);
                    ch = channels.get(msg.channel_id);
                }
            }
            if (!ch) return;
            const guildId: string | undefined = typeof msg.guild_id === "string" ? msg.guild_id : ch.guildId;
            const isDM = ch.type === 1 || ch.type === 3;

            if (isMuted(ch, guildId, msg.channel_id)) return;
            if (settings.store.ignoreMuted && blocked.has(msg.author?.id)) return;
            if (!settings.store.showInActive && msg.channel_id === (SelectedChannelStore.getChannelId() ?? activeChannelId)) return;

            const directMention =
                Array.isArray(msg.mentions) && msg.mentions.some((u: any) => u?.id === currentUserId);

            let shouldNotify = false;
            if (settings.store.mentions && directMention) {
                shouldNotify = true;
            } else if (settings.store.friends && friends.has(msg.author?.id) && !isDM) {
                shouldNotify = true;
            } else if (isDM && settings.store.dms) {
                shouldNotify = true;
            }

            if (!shouldNotify) return;

            const authorName = UserStore.getUser(msg.author?.id)?.username || msg.author?.username || "Unknown";
            const channelName = ch.name || (isDM ? "DM" : "Group");
            const body = formatContent(msg);
            const authorId = msg.author?.id ? String(msg.author.id) : "";
            const avatarHash = msg.author?.avatar ?? (authorId ? UserStore.getUser(authorId)?.avatar : undefined);
            const icon = authorId && avatarHash
                ? `https://cdn.discordapp.com/avatars/${authorId}/${avatarHash}.png?size=128`
                : undefined;
            showNotification({
                title: `${authorName} in ${channelName}`,
                body,
                icon,
                onClick: () => openChannel?.(msg.channel_id, guildId ?? null, msg.id),
            });
        },
    },
});
