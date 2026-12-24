import { definePluginSettings } from "@api/Settings";
import { ChannelStore, GuildStore, RelationshipStore, UserStore } from "@api/Stores";
import { EquicordDevs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

const settings = definePluginSettings({
    globalMention: {
        type: OptionType.BOOLEAN,
        description: "Mention users from any server, not just the current one",
        default: false,
        restartNeeded: true,
    },
    onlyDMUsers: {
        type: OptionType.BOOLEAN,
        description: "Only show users you've had DMs with",
        default: false,
        restartNeeded: true,
    },
    globalMentionWarning: {
        type: OptionType.COMPONENT,
        render(): Equicord.UiNode {
            return { type: "notice", color: "warn", text: "Using Global Mention can cause performance issues and show an absurd amount of users in the autocomplete." };
        },
    },
});

const channelToGuild = new Map<string, string>();
const dmUsers = new Map<string, string>(); // lower username -> id
const globalUsers = new Map<string, string>(); // lower username -> id
const guildUsers = new Map<string, Map<string, string>>(); // guildId -> (lower username/nick -> id)

function indexUser(target: Map<string, string>, id: unknown, username: unknown, globalName?: unknown, nick?: unknown): void {
    if (typeof id !== "string") return;
    if (typeof username === "string" && username) target.set(username.toLowerCase(), id);
    if (typeof globalName === "string" && globalName) target.set(globalName.toLowerCase(), id);
    if (typeof nick === "string" && nick) target.set(nick.toLowerCase(), id);
}

function getGuildMap(guildId: string): Map<string, string> {
    let map = guildUsers.get(guildId);
    if (!map) {
        map = new Map();
        guildUsers.set(guildId, map);
    }
    return map;
}

function recordGuild(g: Record<string, any>): void {
    if (typeof g?.id !== "string") return;
    if (Array.isArray(g.channels)) {
        for (const ch of g.channels) {
            if (typeof ch?.id === "string") channelToGuild.set(ch.id, g.id);
        }
    }
    const map = getGuildMap(g.id);
    if (Array.isArray(g.members)) {
        for (const m of g.members) {
            if (m?.user) {
                indexUser(map, m.user.id, m.user.username, m.user.global_name, m.nick);
                indexUser(globalUsers, m.user.id, m.user.username, m.user.global_name);
            }
        }
    }
}

function recordDmChannel(ch: Record<string, any>): void {
    if (!ch) return;
    if (Array.isArray(ch.recipients)) {
        for (const u of ch.recipients) {
            indexUser(dmUsers, u?.id, u?.username, u?.global_name);
            indexUser(globalUsers, u?.id, u?.username, u?.global_name);
        }
    }
    if (Array.isArray(ch.recipient_ids)) {
        for (const id of ch.recipient_ids) {
            if (typeof id !== "string") continue;
            const u = UserStore.getUser(id);
            if (u) {
                indexUser(dmUsers, u.id, u.username, u.global_name);
                indexUser(globalUsers, u.id, u.username, u.global_name);
            }
        }
    }
}

function hydrateFromStores(): void {
    for (const g of GuildStore.getGuilds()) recordGuild(g);
    for (const ch of ChannelStore.getChannels()) {
        if (typeof ch?.id === "string" && typeof ch?.guild_id === "string") {
            channelToGuild.set(ch.id, ch.guild_id);
        }
        if (ch?.type === 1 || ch?.type === 3 || Array.isArray(ch?.recipients) || Array.isArray(ch?.recipient_ids)) {
            recordDmChannel(ch);
        }
    }
    for (const rel of RelationshipStore.getFriends()) {
        const u = rel?.user ?? (typeof rel?.id === "string" ? UserStore.getUser(rel.id) : undefined);
        if (u) indexUser(globalUsers, u.id, u.username, u.global_name);
    }
}

function rewriteSegment(segment: string, currentGuildMap?: Map<string, string>): string {
    return segment.replace(/(^|\s)@([a-zA-Z0-9._-]{2,32})(?![a-zA-Z0-9._-])/g, (full, lead: string, name: string) => {
        const key = name.toLowerCase();
        if (key === "everyone" || key === "here" || key === "someone" || key === "time") return full;
        let userId: string | undefined;
        if (settings.store.onlyDMUsers) {
            userId = dmUsers.get(key);
        } else if (settings.store.globalMention) {
            userId = currentGuildMap?.get(key) ?? dmUsers.get(key) ?? globalUsers.get(key);
        } else {
            userId = currentGuildMap?.get(key) ?? dmUsers.get(key);
        }
        return userId ? `${lead}<@${userId}>` : full;
    });
}

definePlugin({
    name: "UniversalMention",
    description: "Mention any user, regardless of channel access.",
    authors: [EquicordDevs.justjxke],
    tags: ["Chat", "Servers", "Utility"],
    settings,

    start() {
        hydrateFromStores();
    },

    stop() {
        channelToGuild.clear();
        dmUsers.clear();
        globalUsers.clear();
        guildUsers.clear();
    },

    gateway: {
        READY(data: Record<string, any>) {
            const readyUsers = new Map<string, Record<string, any>>();
            if (Array.isArray(data?.users)) {
                for (const u of data.users) {
                    if (typeof u?.id === "string") readyUsers.set(u.id, u);
                    indexUser(globalUsers, u?.id, u?.username, u?.global_name);
                }
            }
            if (Array.isArray(data?.private_channels)) {
                for (const ch of data.private_channels) {
                    recordDmChannel(ch);
                    if (Array.isArray(ch?.recipient_ids)) {
                        for (const id of ch.recipient_ids) {
                            const u = typeof id === "string" ? readyUsers.get(id) : undefined;
                            if (u) {
                                indexUser(dmUsers, u.id, u.username, u.global_name);
                                indexUser(globalUsers, u.id, u.username, u.global_name);
                            }
                        }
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
        GUILD_DELETE(g: Record<string, any>) {
            if (typeof g?.id === "string") guildUsers.delete(g.id);
        },
        CHANNEL_CREATE(ch: Record<string, any>) {
            if (typeof ch?.id === "string" && typeof ch?.guild_id === "string") {
                channelToGuild.set(ch.id, ch.guild_id);
            }
            if (ch?.type === 1 || ch?.type === 3 || Array.isArray(ch?.recipients) || Array.isArray(ch?.recipient_ids)) {
                recordDmChannel(ch);
            }
        },
        CHANNEL_UPDATE(ch: Record<string, any>) {
            if (typeof ch?.id === "string" && typeof ch?.guild_id === "string") {
                channelToGuild.set(ch.id, ch.guild_id);
            }
        },
        GUILD_MEMBER_ADD(m: Record<string, any>) {
            if (typeof m?.guild_id === "string" && m?.user) {
                indexUser(getGuildMap(m.guild_id), m.user.id, m.user.username, m.user.global_name, m.nick);
                indexUser(globalUsers, m.user.id, m.user.username, m.user.global_name);
            }
        },
        GUILD_MEMBER_UPDATE(m: Record<string, any>) {
            if (typeof m?.guild_id === "string" && m?.user) {
                indexUser(getGuildMap(m.guild_id), m.user.id, m.user.username, m.user.global_name, m.nick);
                indexUser(globalUsers, m.user.id, m.user.username, m.user.global_name);
            }
        },
        GUILD_MEMBERS_CHUNK(chunk: Record<string, any>) {
            if (typeof chunk?.guild_id !== "string" || !Array.isArray(chunk?.members)) return;
            const map = getGuildMap(chunk.guild_id);
            for (const m of chunk.members) {
                if (m?.user) {
                    indexUser(map, m.user.id, m.user.username, m.user.global_name, m.nick);
                    indexUser(globalUsers, m.user.id, m.user.username, m.user.global_name);
                }
            }
        },
        MESSAGE_CREATE(msg: Record<string, any>) {
            if (Array.isArray(msg?.mentions)) {
                for (const u of msg.mentions) {
                    indexUser(globalUsers, u?.id, u?.username, u?.global_name);
                    if (typeof msg.guild_id === "string") {
                        indexUser(getGuildMap(msg.guild_id), u?.id, u?.username, u?.global_name, u?.member?.nick);
                    }
                }
            }
            if (!msg?.author) return;
            indexUser(globalUsers, msg.author.id, msg.author.username, msg.author.global_name);
            if (typeof msg.guild_id === "string") {
                indexUser(getGuildMap(msg.guild_id), msg.author.id, msg.author.username, msg.author.global_name, msg.member?.nick);
            } else if (typeof msg.channel_id === "string") {
                indexUser(dmUsers, msg.author.id, msg.author.username, msg.author.global_name);
            }
        },
    },

    onBeforeMessageSend(channelId, message) {
        if (typeof message.content !== "string" || !message.content.includes("@")) return;
        const guildId = channelToGuild.get(channelId) ?? ChannelStore.getChannel(channelId)?.guild_id;
        const currentGuildMap = typeof guildId === "string" ? guildUsers.get(guildId) : undefined;

        // Preserve fenced and inline code spans untouched.
        const parts = message.content.split(/(```[\s\S]*?```|`[^`\n]+`)/g);
        message.content = parts
            .map((part, idx) => (idx % 2 === 1 ? part : rewriteSegment(part, currentGuildMap)))
            .join("");
    },
});
