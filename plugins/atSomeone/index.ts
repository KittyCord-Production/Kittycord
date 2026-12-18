import { ChannelStore, GuildStore, MessageStore, UserStore } from "@api/Stores";
import { Devs } from "@utils/constants";
import definePlugin from "@utils/types";

const channelGuild = new Map<string, string>();
const dmRecipients = new Map<string, Set<string>>();
const guildMembers = new Map<string, Set<string>>();
const channelSpeakers = new Map<string, Set<string>>();
let selfId: string | null = null;

function addToSet(map: Map<string, Set<string>>, key: string, value: string): void {
    let set = map.get(key);
    if (!set) {
        set = new Set();
        map.set(key, set);
    }
    set.add(value);
}

function recordChannel(ch: Record<string, any>, guildId?: string): void {
    if (!ch || typeof ch.id !== "string") return;
    const gid = typeof ch.guild_id === "string" ? ch.guild_id : guildId;
    if (gid) channelGuild.set(ch.id, gid);
    if (Array.isArray(ch.recipients)) {
        for (const r of ch.recipients) {
            const id = typeof r === "string" ? r : r?.id;
            if (typeof id === "string") addToSet(dmRecipients, ch.id, id);
        }
    }
    if (Array.isArray(ch.recipient_ids)) {
        for (const id of ch.recipient_ids) {
            if (typeof id === "string") addToSet(dmRecipients, ch.id, id);
        }
    }
}

function recordGuild(g: Record<string, any>): void {
    if (!g || typeof g.id !== "string") return;
    if (Array.isArray(g.channels)) {
        for (const ch of g.channels) recordChannel(ch, g.id);
    }
    if (Array.isArray(g.members)) {
        for (const m of g.members) {
            const uid = m?.user?.id ?? m?.user_id;
            if (typeof uid === "string") addToSet(guildMembers, g.id, uid);
        }
    }
}

function pickRandomUser(channelId: string): string | null {
    const ch = ChannelStore.getChannel(channelId);
    const guildId = channelGuild.get(channelId) ?? (typeof ch?.guild_id === "string" ? ch.guild_id : undefined);
    const poolSet = new Set<string>();

    if (guildId) {
        const tracked = guildMembers.get(guildId);
        if (tracked) {
            for (const id of tracked) poolSet.add(id);
        }
        const storeGuild = GuildStore.getGuild(guildId);
        if (Array.isArray(storeGuild?.members)) {
            for (const m of storeGuild.members) {
                const uid = m?.user?.id ?? m?.user_id;
                if (typeof uid === "string") poolSet.add(uid);
            }
        }
    } else {
        const tracked = dmRecipients.get(channelId);
        if (tracked) {
            for (const id of tracked) poolSet.add(id);
        }
        if (Array.isArray(ch?.recipients)) {
            for (const r of ch.recipients) {
                const id = typeof r === "string" ? r : r?.id;
                if (typeof id === "string") poolSet.add(id);
            }
        }
        if (Array.isArray(ch?.recipient_ids)) {
            for (const id of ch.recipient_ids) {
                if (typeof id === "string") poolSet.add(id);
            }
        }
    }

    if (poolSet.size === 0) {
        const speakers = channelSpeakers.get(channelId);
        if (speakers) {
            for (const id of speakers) poolSet.add(id);
        }
        for (const msg of MessageStore.getMessages(channelId, 50)) {
            if (typeof msg?.author?.id === "string") poolSet.add(msg.author.id);
        }
    }

    if (poolSet.size === 0) {
        const fallbackSelf = selfId ?? (typeof UserStore.getCurrentUser()?.id === "string" ? String(UserStore.getCurrentUser()?.id) : null);
        if (fallbackSelf) poolSet.add(fallbackSelf);
    }

    const pool = Array.from(poolSet);
    if (pool.length === 0) return null;

    return pool[Math.floor(Math.random() * pool.length)];
}

definePlugin({
    name: "AtSomeone",
    description: "Mention someone randomly",
    authors: [Devs.Joona],
    tags: ["Chat", "Fun"],

    start() {
        const me = UserStore.getCurrentUser();
        if (typeof me?.id === "string") selfId = me.id;
        for (const g of GuildStore.getGuilds()) recordGuild(g);
        for (const ch of ChannelStore.getChannels()) recordChannel(ch);
    },

    stop() {
        channelGuild.clear();
        dmRecipients.clear();
        guildMembers.clear();
        channelSpeakers.clear();
        selfId = null;
    },

    gateway: {
        READY(data: Record<string, any>) {
            if (typeof data?.user?.id === "string") selfId = data.user.id;
            if (Array.isArray(data?.private_channels)) {
                for (const ch of data.private_channels) recordChannel(ch);
            }
            if (Array.isArray(data?.guilds)) {
                for (const g of data.guilds) recordGuild(g);
            }
        },
        GUILD_CREATE(g: Record<string, any>) {
            recordGuild(g);
        },
        GUILD_DELETE(g: { id?: string; }) {
            if (typeof g?.id === "string") {
                guildMembers.delete(g.id);
            }
        },
        CHANNEL_CREATE(ch: Record<string, any>) {
            recordChannel(ch);
        },
        CHANNEL_UPDATE(ch: Record<string, any>) {
            if (ch && typeof ch.id === "string" && (Array.isArray(ch.recipients) || Array.isArray(ch.recipient_ids))) {
                dmRecipients.delete(ch.id);
            }
            recordChannel(ch);
        },
        CHANNEL_DELETE(ch: { id?: string; }) {
            if (typeof ch?.id === "string") {
                channelGuild.delete(ch.id);
                dmRecipients.delete(ch.id);
                channelSpeakers.delete(ch.id);
            }
        },
        GUILD_MEMBER_ADD(data: { guild_id?: string; user?: { id?: string; }; }) {
            if (typeof data?.guild_id === "string" && typeof data?.user?.id === "string") {
                addToSet(guildMembers, data.guild_id, data.user.id);
            }
        },
        GUILD_MEMBER_REMOVE(data: { guild_id?: string; user?: { id?: string; }; }) {
            if (typeof data?.guild_id === "string" && typeof data?.user?.id === "string") {
                guildMembers.get(data.guild_id)?.delete(data.user.id);
            }
        },
        GUILD_MEMBERS_CHUNK(data: { guild_id?: string; members?: { user?: { id?: string; }; user_id?: string; }[]; }) {
            if (typeof data?.guild_id !== "string" || !Array.isArray(data.members)) return;
            for (const m of data.members) {
                const uid = m?.user?.id ?? m?.user_id;
                if (typeof uid === "string") addToSet(guildMembers, data.guild_id, uid);
            }
        },
        MESSAGE_CREATE(msg: { channel_id?: string; guild_id?: string; author?: { id?: string; }; }) {
            if (typeof msg?.channel_id !== "string" || typeof msg?.author?.id !== "string") return;
            addToSet(channelSpeakers, msg.channel_id, msg.author.id);
            if (typeof msg.guild_id === "string") {
                channelGuild.set(msg.channel_id, msg.guild_id);
                addToSet(guildMembers, msg.guild_id, msg.author.id);
            }
        },
    },

    onBeforeMessageSend(channelId, message) {
        if (!message.content || !message.content.includes("@someone")) return;
        message.content = message.content.replace(/@someone/g, () => {
            const uid = pickRandomUser(channelId);
            return uid ? `<@${uid}>` : "@someone";
        });
    },
});
