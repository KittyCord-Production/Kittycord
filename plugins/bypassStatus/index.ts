import { playAudio } from "@api/AudioPlayer";
import { addContextMenuItem } from "@api/ContextMenu";
import { showNotification } from "@api/Notifications";
import { definePluginSettings } from "@api/Settings";
import { ChannelStore, GuildStore, PresenceStore, SelectedChannelStore, UserStore, WindowStore } from "@api/Stores";
import { Devs } from "@utils/constants";
import { openChannel } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const SILENT_PING_FLAG = 1 << 12;

function processIds(value: string): string {
    return value
        .replace(/\s/g, "")
        .split(",")
        .filter(id => id.trim() !== "")
        .join(", ");
}

function parseIds(value: string): Set<string> {
    const out = new Set<string>();
    for (const part of String(value ?? "").split(",")) {
        const trimmed = part.trim();
        if (trimmed) out.add(trimmed);
    }
    return out;
}

const settings = definePluginSettings({
    guilds: {
        type: OptionType.STRING,
        description: "Guilds to let bypass (notified when pinged anywhere in guild)",
        default: "",
        onChange(value) {
            const normalized = processIds(value);
            if (normalized !== value) settings.store.guilds = normalized;
        },
        placeholder: "Separate with commas",
    },
    channels: {
        type: OptionType.STRING,
        description: "Channels to let bypass (notified when pinged in that channel)",
        default: "",
        onChange(value) {
            const normalized = processIds(value);
            if (normalized !== value) settings.store.channels = normalized;
        },
        placeholder: "Separate with commas",
    },
    users: {
        type: OptionType.STRING,
        description: "Users to let bypass (notified for all messages sent in DMs)",
        default: "",
        onChange(value) {
            const normalized = processIds(value);
            if (normalized !== value) settings.store.users = normalized;
        },
        placeholder: "Separate with commas",
    },
    allowOutsideOfDms: {
        type: OptionType.BOOLEAN,
        description: "Allow selected users to bypass status outside of DMs too (acts like a channel/guild bypass, but it's for all messages sent by the selected users)",
        default: false,
    },
    notificationSound: {
        type: OptionType.BOOLEAN,
        description: "Whether the notification sound should be played",
        default: true,
    },
    respectSilentPings: {
        type: OptionType.BOOLEAN,
        description: "Respect silent pings (@silent / suppress notifications)",
        default: true,
    },
    statusToUse: {
        type: OptionType.SELECT,
        description: "Status to use for whitelist",
        options: [
            { label: "Online", value: "online" },
            { label: "Idle", value: "idle" },
            { label: "Do Not Disturb", value: "dnd", default: true },
            { label: "Invisible", value: "invisible" },
        ],
    },
});

interface ChannelMeta {
    name?: string;
    parentId?: string;
    type?: number;
}

let selfId: string | null = null;
let selfStatus = "online";
const channelMeta = new Map<string, ChannelMeta>();
const userNames = new Map<string, string>();
const dmChannels = new Set<string>();
const cleanups: (() => void)[] = [];

function recordChannel(ch: Record<string, any>): void {
    if (!ch || typeof ch.id !== "string") return;
    channelMeta.set(ch.id, {
        name: typeof ch.name === "string" ? ch.name : undefined,
        parentId: typeof ch.parent_id === "string" ? ch.parent_id : undefined,
        type: typeof ch.type === "number" ? ch.type : undefined,
    });
    if (ch.type === 1 || ch.type === 3) {
        dmChannels.add(ch.id);
    }
    if (Array.isArray(ch.recipients)) {
        for (const r of ch.recipients) {
            if (typeof r?.id === "string") {
                userNames.set(r.id, r.global_name || r.username || r.id);
            }
        }
    }
}

function hydrateFromStores(): void {
    const me = UserStore.getCurrentUser();
    if (typeof me?.id === "string") selfId = me.id;
    const st = PresenceStore.getStatus();
    if (typeof st?.status === "string" && st.status) selfStatus = st.status;
    for (const ch of ChannelStore.getChannels()) {
        recordChannel(ch);
    }
}

function formatBody(content: string, mentions: any[] | undefined): string {
    let text = content.replace(/<#(\d{17,20})>/g, (_m, id: string) => {
        const ch = channelMeta.get(id) ?? ChannelStore.getChannel(id);
        return ch?.name ? `#${ch.name}` : `<#${id}>`;
    });
    if (Array.isArray(mentions)) {
        for (const u of mentions) {
            if (typeof u?.id === "string") {
                userNames.set(u.id, u.global_name || u.username || u.id);
            }
        }
    }
    text = text.replace(/<@!?(\d{17,20})>/g, (_m, id: string) => {
        const cached = userNames.get(id);
        if (cached) return `@${cached}`;
        const user = UserStore.getUser(id);
        const name = user?.global_name || user?.username;
        return name ? `@${name}` : `<@${id}>`;
    });
    return text;
}

function getAvatarUrl(author: Record<string, any>): string | undefined {
    if (typeof author?.id !== "string") return undefined;
    if (typeof author.avatar === "string" && author.avatar) {
        return `https://cdn.discordapp.com/avatars/${author.id}/${author.avatar}.png?size=128`;
    }
    return undefined;
}

function toggleBypass(kind: "guild" | "channel" | "user", id: string | undefined): void {
    if (!id) return;
    const myId = selfId ?? UserStore.getCurrentUser()?.id ?? null;
    if (kind === "user" && myId && id === myId) return;

    const key = `${kind}s` as "guilds" | "channels" | "users";
    const list = Array.from(parseIds(settings.store[key]));
    const next = list.includes(id) ? list.filter(item => item !== id) : [...list, id];
    settings.store[key] = next.join(", ");
}

function renderBypass(kind: "guild" | "channel" | "user", id: string | undefined) {
    if (!id || (kind === "user" && id === (selfId ?? UserStore.getCurrentUser()?.id))) return null;
    return { label: `${parseIds(settings.store[`${kind}s`]).has(id) ? "Remove" : "Add"} Status Bypass` };
}

definePlugin({
    name: "BypassStatus",
    description: "Still get notifications from specific sources when in do not disturb mode. Right-click on users/channels/guilds to set them to bypass do not disturb mode.",
    authors: [Devs.Inbestigator],
    tags: ["Activity", "Customisation", "Notifications", "Servers"],
    settings,

    start() {
        selfId = null;
        selfStatus = "online";
        channelMeta.clear();
        userNames.clear();
        dmChannels.clear();
        hydrateFromStores();

        cleanups.push(
            addContextMenuItem("guild-context", {
                id: "status-guild-bypass",
                label: "Toggle Status Bypass",
                icon: "icons/Bell.svg",
                render: ({ guildId }) => renderBypass("guild", guildId),
                onClick(event) {
                    toggleBypass("guild", event.guildId);
                },
            }),
            addContextMenuItem("channel-context", {
                id: "status-channel-bypass",
                label: "Toggle Status Bypass",
                icon: "icons/Bell.svg",
                render: ({ channelId }) => renderBypass("channel", channelId),
                onClick(event) {
                    toggleBypass("channel", event.channelId);
                },
            }),
            addContextMenuItem("user-context", {
                id: "status-user-bypass",
                label: "Toggle Status Bypass",
                icon: "icons/Bell.svg",
                render: ({ userId }) => renderBypass("user", userId),
                onClick(event) {
                    toggleBypass("user", event.userId);
                },
            }),
        );
    },

    stop() {
        while (cleanups.length) cleanups.pop()?.();
        selfId = null;
        selfStatus = "online";
        channelMeta.clear();
        userNames.clear();
        dmChannels.clear();
    },

    gatewaySend: {
        PRESENCE_UPDATE(data: { status?: string; }) {
            if (typeof data?.status === "string") {
                selfStatus = data.status;
            }
        },
    },

    gateway: {
        READY(data: Record<string, any>) {
            if (typeof data?.user?.id === "string") selfId = data.user.id;
            if (Array.isArray(data?.sessions) && typeof data.sessions[0]?.status === "string") {
                selfStatus = data.sessions[0].status;
            }
            if (Array.isArray(data?.private_channels)) {
                for (const ch of data.private_channels) recordChannel(ch);
            }
            if (Array.isArray(data?.guilds)) {
                for (const g of data.guilds) {
                    if (Array.isArray(g?.channels)) {
                        for (const ch of g.channels) recordChannel(ch);
                    }
                }
            }
        },
        SESSIONS_REPLACE(data: { status?: string; }[]) {
            if (Array.isArray(data) && typeof data[0]?.status === "string") {
                selfStatus = data[0].status;
            }
        },
        USER_SETTINGS_UPDATE(data: { status?: string; }) {
            if (typeof data?.status === "string") {
                selfStatus = data.status;
            }
        },
        PRESENCE_UPDATE(data: { user?: { id?: string; }; status?: string; }) {
            const myId = selfId ?? UserStore.getCurrentUser()?.id ?? null;
            if (myId && data?.user?.id === myId && typeof data.status === "string") {
                selfStatus = data.status;
            }
        },
        CHANNEL_CREATE(ch: Record<string, any>) {
            recordChannel(ch);
        },
        CHANNEL_UPDATE(ch: Record<string, any>) {
            recordChannel(ch);
        },
        GUILD_CREATE(g: { channels?: Record<string, any>[]; }) {
            if (Array.isArray(g?.channels)) {
                for (const ch of g.channels) recordChannel(ch);
            }
        },
        MESSAGE_CREATE(msg: Record<string, any>) {
            const myId = selfId ?? UserStore.getCurrentUser()?.id ?? null;
            if (!myId || !msg || !msg.content || !msg.author?.id) return;
            if (msg.author.id === myId) return;
            if (msg.channel_id === SelectedChannelStore.getChannelId() && WindowStore.isFocused()) return;

            const currentStatus = selfStatus || PresenceStore.getStatus()?.status;
            if (currentStatus !== settings.store.statusToUse) return;
            if (settings.store.respectSilentPings && (Number(msg.flags) & SILENT_PING_FLAG)) return;

            const channelId: string = msg.channel_id;
            const chCached = channelMeta.get(channelId);
            const chStore = ChannelStore.getChannel(channelId);
            const guildId: string | undefined = typeof msg.guild_id === "string"
                ? msg.guild_id
                : (typeof chStore?.guild_id === "string" ? chStore.guild_id : undefined);

            let roleMentioned = false;
            if (guildId && Array.isArray(msg.mention_roles) && msg.mention_roles.length > 0) {
                const guild = GuildStore.getGuild(guildId);
                const members = Array.isArray(guild?.members) ? guild.members : [];
                const myMember = members.find((m: any) => String(m?.user?.id ?? m?.user_id ?? "") === myId);
                if (Array.isArray(myMember?.roles)) {
                    const myRoles = new Set(myMember.roles.map(String));
                    roleMentioned = msg.mention_roles.some((r: any) => myRoles.has(String(r)));
                }
            }

            const mentioned =
                Boolean(msg.mention_everyone) ||
                roleMentioned ||
                (Array.isArray(msg.mentions) && msg.mentions.some((u: any) => u?.id === myId));

            const guilds = parseIds(settings.store.guilds);
            const chans = parseIds(settings.store.channels);
            const users = parseIds(settings.store.users);

            const chType = chCached?.type ?? chStore?.type;
            const isDM = !guildId || dmChannels.has(channelId) || chType === 1 || chType === 3;

            let shouldNotify = false;
            if (((guildId && guilds.has(guildId)) || chans.has(channelId)) && mentioned) {
                shouldNotify = true;
            } else if (users.has(msg.author.id)) {
                if (isDM || (mentioned && settings.store.allowOutsideOfDms)) {
                    shouldNotify = true;
                }
            }

            if (!shouldNotify) return;

            const authorName = msg.author.global_name || msg.author.username || "Unknown";
            const chName = chCached?.name ?? chStore?.name;
            const parentId = chCached?.parentId ?? chStore?.parent_id;
            const parentName = parentId ? (channelMeta.get(parentId)?.name ?? ChannelStore.getChannel(parentId)?.name) : undefined;
            const suffix = guildId
                ? ` (#${chName ?? "channel"}${parentName ? `, ${parentName}` : ""})`
                : "";

            showNotification({
                title: `${authorName}${suffix}`,
                body: formatBody(msg.content, msg.mentions),
                icon: getAvatarUrl(msg.author),
                onClick: () => openChannel?.(msg.channel_id, guildId ?? null, msg.id),
            });

            if (settings.store.notificationSound) {
                playAudio("message1");
            }
        },
    },
});
