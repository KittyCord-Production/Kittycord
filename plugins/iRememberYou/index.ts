import * as DataStore from "@api/DataStore";
import { definePluginSettings } from "@api/Settings";
import * as Storage from "@api/Storage";
import { ChannelStore, GuildStore, MessageStore, UserStore } from "@api/Stores";
import { copyToClipboard } from "@utils/clipboard";
import { EquicordDevs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

interface RememberedUser {
    id: string;
    username: string;
    tag: string;
    iconURL?: string;
    extra?: { isOwner?: boolean; updatedAt?: number; };
}

interface Group {
    id: string;
    name: string;
    users: Record<string, RememberedUser>;
}

const STORAGE_KEY = "irememberyou.data";
let groups: Record<string, Group> = {};
let dirty = false;
let saveTimer: number | null = null;
let filterQuery = "";

function flush() {
    if (!dirty) return;
    dirty = false;
    void DataStore.set(STORAGE_KEY, groups);
}

function remember(user: Record<string, any> | undefined, guildId = "dm", isOwner = false) {
    if (!user || typeof user.id !== "string" || !user.username || user.bot) return;
    guildId ||= "dm";
    const group = groups[guildId] ??= {
        id: guildId,
        name: GuildStore.getGuild(guildId)?.name || guildId,
        users: {},
    };
    const { id, username, discriminator, avatar } = user;
    group.users[id] = {
        id,
        username,
        tag: discriminator && discriminator !== "0" ? `${username}#${discriminator}` : username,
        iconURL: avatar ? `https://cdn.discordapp.com/avatars/${id}/${avatar}.png` : group.users[id]?.iconURL,
        extra: { isOwner: isOwner || group.users[id]?.extra?.isOwner, updatedAt: Date.now() },
    };
    dirty = true;
}

function rememberGuild(guild: Record<string, any>, users?: Map<string, Record<string, any>>) {
    if (!guild?.id || !guild.owner_id) return;
    remember(users?.get(guild.owner_id) ?? UserStore.getUser(guild.owner_id), guild.id, true);
    if (guild.owner_id === UserStore.getCurrentUser()?.id && Array.isArray(guild.members)) {
        for (const member of guild.members.slice(0, 1000)) {
            const user = member.user ?? (member.user_id && (users?.get(member.user_id) ?? UserStore.getUser(member.user_id)));
            if (user) remember(user, guild.id);
        }
    }
    if (groups[guild.id] && guild.name) groups[guild.id].name = guild.name;
}

function formatSeen(ts?: number): string {
    if (!ts) return "";
    try {
        return new Date(ts).toISOString().slice(0, 10);
    } catch {
        return "";
    }
}

function userRow(key: string, u: RememberedUser, owner = false): Equicord.UiNode {
    return {
        type: "row",
        align: "center",
        gap: 8,
        children: [
            u.iconURL ? { type: "image", src: u.iconURL, size: 24, radius: 12 } : { type: "avatar", userId: u.id, name: u.username, size: 24 },
            { type: "user_mention", userId: u.id, name: u.tag },
            { type: "text", text: (owner ? "(owner) " : "") + formatSeen(u.extra?.updatedAt), color: "muted" },
            {
                type: "button", id: `copy-${key}-${u.id}`, label: u.id, tooltip: "Copy User ID",
                variant: "secondary", size: "small", action: `copy:${u.id}`,
            },
        ],
    };
}

const settings = definePluginSettings({
    rememberedUsers: {
        type: OptionType.COMPONENT,
        description: "Provides a list of users you have mentioned or replied to, or those who own the servers you belong to (owner*), or are members of your guild",
        render(): Equicord.UiNode {
            const list = Object.values(groups)
                .map(group => ({ name: group.name, id: group.id, users: Object.values(group.users) }))
                .sort((a, b) => b.users.length - a.users.length);
            const rows: Equicord.UiNode[] = [];
            if (filterQuery) {
                for (const { id, users } of list) {
                    for (const user of users) {
                        if (user.tag.includes(filterQuery) || user.username.includes(filterQuery)) rows.push(userRow("search-" + id, user));
                    }
                }
            }
            if (!list.length) rows.push({ type: "text", text: "It's empty right now", color: "muted" });
            for (const { id: key, name, users } of list) {
                const heading: Equicord.UiNode[] = [{ type: "text", text: name, weight: 600 }];
                if (key !== "dm") heading.push({
                    type: "button", id: `copy-guild-${key}`, label: `(${key})`, tooltip: "Copy Server ID",
                    variant: "secondary", size: "small", action: `copyGuild:${key}`,
                });
                rows.push({ type: "row", justify: "between", children: heading });
                for (const u of users) rows.push(userRow(key, u, u.extra?.isOwner));
            }
            return {
                type: "stack",
                gap: 8,
                children: [
                    { type: "input", id: "filter-users", value: filterQuery, placeholder: "Filter by tag, username", action: "filter" },
                    {
                        type: "card",
                        bordered: true,
                        gap: 4,
                        children: [{ type: "scroll", id: "remembered-users", maxHeight: 400, gap: 4, children: rows }],
                    },
                ],
            };
        },
        onAction(action: string, value?: string) {
            if (action === "filter") {
                filterQuery = value ?? "";
            } else if (action.startsWith("copy:")) {
                const id = action.slice(5);
                copyToClipboard?.(id);
            } else if (action.startsWith("copyGuild:")) {
                const id = action.slice(10);
                copyToClipboard?.(id);
            }
        },
    },
});

definePlugin({
    name: "IRememberYou",
    description: "Locally saves everyone you've been communicating with (including servers), in case of lose",
    authors: [EquicordDevs.zoodogood, EquicordDevs.keircn, EquicordDevs.tt],
    tags: ["Chat", "Servers"],
    settings,

    async start() {
        const stored = await DataStore.get<Record<string, Group>>(STORAGE_KEY);
        if (stored) {
            groups = stored;
        } else {
            const legacy = Storage.get<Record<string, any>>("usersCollection", {});
            for (const [id, user] of Object.entries(legacy)) {
                if (!user?.username) continue;
                const key = user.guildId || "dm";
                const group = groups[key] ??= { id: key, name: user.guildName || key, users: {} };
                group.users[id] = {
                    id, username: user.username, tag: user.username,
                    extra: { isOwner: user.isOwner, updatedAt: user.lastSeen },
                };
                dirty = true;
            }
        }
        for (const guild of GuildStore.getGuilds()) rememberGuild(guild);
        saveTimer = setInterval(flush, 180_000);
    },

    stop() {
        flush();
        if (saveTimer !== null) {
            clearInterval(saveTimer);
            saveTimer = null;
        }
        groups = {};
        filterQuery = "";
    },

    onBeforeMessageSend(channelId, message) {
        if (!message.content) return;
        const guildId = ChannelStore.getChannel(channelId)?.guild_id;
        for (const m of message.content.matchAll(/<@!?(\d{17,23})>/g)) {
            const u = UserStore.getUser(m[1]);
            if (u) remember(u, guildId);
        }
    },

    onBeforeRestRequest(req) {
        if (req.method !== "POST" || !/^\/channels\/(\d+)\/messages(?:\?|$)/.test(req.url)) return;
        const ref = req.body?.message_reference;
        if (ref?.channel_id && ref?.message_id) {
            const replied = MessageStore.getMessage(String(ref.channel_id), String(ref.message_id));
            if (replied?.author) {
                const guildId = ChannelStore.getChannel(String(ref.channel_id))?.guild_id;
                remember(replied.author, guildId);
            }
        }
    },

    gateway: {
        READY(data: Record<string, any>) {
            const users = new Map<string, Record<string, any>>();
            for (const user of data.users ?? []) users.set(user.id, user);
            for (const guild of data.guilds ?? []) rememberGuild(guild, users);
        },
        GUILD_CREATE(guild: Record<string, any>) {
            rememberGuild(guild);
        },
    },
});
