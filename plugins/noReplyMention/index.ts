import { definePluginSettings } from "@api/Settings";
import { ChannelStore, GuildStore, MessageStore } from "@api/Stores";
import { Devs, EquicordDevs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

const settings = definePluginSettings({
    userList: {
        description: "List of user ids to allow or exempt pings for (separated by commas or spaces)",
        type: OptionType.STRING,
        default: "1234567890123445,1234567890123445",
        multiline: true,
    },
    roleList: {
        description: "List of role ids to allow or exempt pings for (separated by commas or spaces)",
        type: OptionType.STRING,
        default: "1234567890123445,1234567890123445",
        multiline: true,
    },
    shouldPingListed: {
        description: "Behaviour",
        type: OptionType.SELECT,
        options: [
            { label: "Do not ping the listed users / roles", value: false },
            { label: "Only ping the listed users / roles", value: true, default: true },
        ],
    },
    inverseShiftReply: {
        description: "Invert Discord's shift replying behaviour (enable to make shift reply mention user)",
        type: OptionType.BOOLEAN,
        default: false,
    },
    dmMentionToggle: {
        description: "Show the reply mention toggle in DMs and group DMs",
        type: OptionType.BOOLEAN,
        default: true,
    },
});

const MAX_CACHE = 2000;
const MAX_MEMBERS = 5000;
const msgAuthors = new Map<string, { authorId: string; guildId?: string }>();
const memberRoles = new Map<string, string[]>();

function parseIdList(raw: unknown): Set<string> {
    if (typeof raw !== "string" || !raw) return new Set();
    return new Set(raw.split(/[\s,]+/).filter(Boolean));
}

function cacheMessage(id: unknown, authorId: unknown, guildId: unknown): void {
    if (typeof id !== "string" || typeof authorId !== "string") return;
    if (msgAuthors.size >= MAX_CACHE) {
        const first = msgAuthors.keys().next().value;
        if (first !== undefined) msgAuthors.delete(first);
    }
    msgAuthors.set(id, {
        authorId,
        guildId: typeof guildId === "string" ? guildId : undefined,
    });
}

function recordMember(guildId: string, userId: string, roles: unknown): void {
    if (!Array.isArray(roles)) return;
    const key = `${guildId}:${userId}`;
    if (!memberRoles.has(key) && memberRoles.size >= MAX_MEMBERS) {
        const first = memberRoles.keys().next().value;
        if (first !== undefined) memberRoles.delete(first);
    }
    memberRoles.set(key, roles.map(String));
}

function recordGuildMembers(guildId: unknown, members: unknown): void {
    if (typeof guildId !== "string" || !Array.isArray(members)) return;
    for (const m of members) {
        const uid = m?.user?.id ?? m?.user_id;
        if (typeof uid === "string") recordMember(guildId, uid, m?.roles);
    }
}

function shouldMention(authorId: string, guildId?: string): boolean {
    const users = parseIdList(settings.store.userList);
    let isListed = users.has(authorId);
    if (guildId && !isListed) {
        const roleSet = parseIdList(settings.store.roleList);
        if (roleSet.size > 0) {
            const roles = memberRoles.get(`${guildId}:${authorId}`);
            if (roles && roles.some(role => roleSet.has(role))) {
                isListed = true;
            }
        }
    }
    return settings.store.shouldPingListed ? isListed : !isListed;
}

definePlugin({
    name: "NoReplyMention",
    description: "Disables reply pings by default",
    authors: [Devs.DustyAngel47, Devs.rae, Devs.pylix, Devs.outfoxxed, EquicordDevs.Rockykln],
    isVencord: true,
    tags: ["Chat", "Notifications"],
    settings,

    start() {
        for (const g of GuildStore.getGuilds()) {
            recordGuildMembers(g?.id, g?.members);
        }
    },

    stop() {
        msgAuthors.clear();
        memberRoles.clear();
    },

    gateway: {
        READY(data: { guilds?: { id?: string; members?: unknown }[] }) {
            if (Array.isArray(data?.guilds)) {
                for (const g of data.guilds) {
                    recordGuildMembers(g?.id, g?.members);
                }
            }
        },
        GUILD_CREATE(g: { id?: string; members?: unknown }) {
            recordGuildMembers(g?.id, g?.members);
        },
        GUILD_MEMBERS_CHUNK(chunk: { guild_id?: string; members?: unknown }) {
            recordGuildMembers(chunk?.guild_id, chunk?.members);
        },
        GUILD_MEMBER_LIST_UPDATE(update: { guild_id?: string; ops?: any[] }) {
            if (typeof update?.guild_id !== "string" || !Array.isArray(update?.ops)) return;
            const guildId = update.guild_id;
            for (const op of update.ops) {
                if (!op || typeof op !== "object") continue;
                if (Array.isArray(op.items)) {
                    for (const entry of op.items) {
                        const m = entry?.member;
                        const uid = m?.user?.id ?? m?.user_id;
                        if (typeof uid === "string") recordMember(guildId, uid, m?.roles);
                    }
                }
                const m = op.item?.member;
                const uid = m?.user?.id ?? m?.user_id;
                if (typeof uid === "string") recordMember(guildId, uid, m?.roles);
            }
        },
        GUILD_MEMBER_ADD(m: { guild_id?: string; user?: { id?: string }; roles?: unknown }) {
            if (typeof m?.guild_id === "string" && typeof m?.user?.id === "string") {
                recordMember(m.guild_id, m.user.id, m.roles);
            }
        },
        GUILD_MEMBER_UPDATE(m: { guild_id?: string; user?: { id?: string }; roles?: unknown }) {
            if (typeof m?.guild_id === "string" && typeof m?.user?.id === "string") {
                recordMember(m.guild_id, m.user.id, m.roles);
            }
        },
        MESSAGE_CREATE(msg: Record<string, any>) {
            cacheMessage(msg?.id, msg?.author?.id, msg?.guild_id);
            if (typeof msg?.guild_id === "string" && typeof msg?.author?.id === "string" && msg?.member?.roles) {
                recordMember(msg.guild_id, msg.author.id, msg.member.roles);
            }
            if (msg?.referenced_message?.id && msg?.referenced_message?.author?.id) {
                cacheMessage(msg.referenced_message.id, msg.referenced_message.author.id, msg?.guild_id);
            }
        },
        MESSAGE_UPDATE(msg: Record<string, any>) {
            if (msg?.id && msg?.author?.id) {
                cacheMessage(msg.id, msg.author.id, msg.guild_id);
            }
            if (msg?.referenced_message?.id && msg?.referenced_message?.author?.id) {
                cacheMessage(msg.referenced_message.id, msg.referenced_message.author.id, msg?.guild_id);
            }
        },
    },

    onBeforeRestRequest(req) {
        if (req.method !== "POST" || !req.body || typeof req.body !== "object") return;
        const urlMatch = /^\/channels\/(\d+)\/messages(?:\?|$)/.exec(req.url);
        if (!urlMatch) return;
        const ref = req.body.message_reference;
        if (!ref || typeof ref !== "object") return;
        // Ignore forwarded messages (type === 1); only handle replies (type undefined or 0).
        if (ref.type !== undefined && ref.type !== 0) return;
        const refId: unknown = ref.message_id;
        if (typeof refId !== "string" || !refId) return;

        const channelId = urlMatch[1];
        const refChannelId = typeof ref.channel_id === "string" && ref.channel_id ? ref.channel_id : channelId;
        const refGuildId = typeof ref.guild_id === "string" && ref.guild_id ? ref.guild_id : undefined;
        let target = msgAuthors.get(refId);
        if (!target) {
            const cached = MessageStore.getMessage(refChannelId, refId) ?? (refChannelId !== channelId ? MessageStore.getMessage(channelId, refId) : undefined);
            const authorId = cached?.author?.id;
            if (typeof authorId === "string") {
                const guildId = typeof cached?.guild_id === "string"
                    ? cached.guild_id
                    : (refGuildId ?? (typeof ChannelStore.getChannel(refChannelId)?.guild_id === "string"
                        ? (ChannelStore.getChannel(refChannelId)!.guild_id as string)
                        : undefined));
                target = { authorId, guildId };
            }
        } else if (!target.guildId) {
            const chGuild = refGuildId ?? ChannelStore.getChannel(refChannelId)?.guild_id;
            if (typeof chGuild === "string") {
                target = { authorId: target.authorId, guildId: chGuild };
            }
        }

        const isExempt = target ? shouldMention(target.authorId, target.guildId) : !settings.store.shouldPingListed;
        const wasSuppressed = req.body.allowed_mentions?.replied_user === false;
        const ping = settings.store.inverseShiftReply ? wasSuppressed !== isExempt : !wasSuppressed && isExempt;

        if (!req.body.allowed_mentions || typeof req.body.allowed_mentions !== "object") {
            req.body.allowed_mentions = { parse: ["users", "roles", "everyone"] };
        }
        req.body.allowed_mentions.replied_user = ping;
    },
});
