import { showNotification } from "@api/Notifications";
import { definePluginSettings } from "@api/Settings";
import { ChannelStore, GuildStore, PresenceStore, RelationshipStore, SelectedChannelStore, UserStore } from "@api/Stores";
import { getLegacyUserSetting } from "@api/UserSettings";
import { Devs, EquicordDevs } from "@utils/constants";
import { openChannel } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const ID_REGEX = /^\d{17,20}$/;

function parseIdList(str: string): string[] {
    if (!str) return [];
    return str.replace(/\s/g, "").split(",").filter(id => ID_REGEX.test(id));
}

let ignoredUsers: string[] = [];
let notifyFor: string[] = [];

function avatarUrl(user: Record<string, any>): string {
    return user.avatar
        ? `https://cdn.discordapp.com/avatars/${user.id}/${user.avatar}.png?size=128`
        : `https://cdn.discordapp.com/embed/avatars/${Number((BigInt(user.id) >> 22n) % 6n)}.png`;
}

function toastOptions() {
    if (settings.store.useDesktopSettings) return undefined;
    return {
        position: settings.store.position ?? "bottom-left",
        opacity: settings.store.opacity / 100,
        timeout: Math.max(1, settings.store.timeout || 5) * 1000,
        limit: Math.max(1, settings.store.maxNotifications || 3),
    };
}

const settings = definePluginSettings({
    useDesktopSettings: {
        type: OptionType.BOOLEAN,
        description: "Follow Kittycord's desktop notification settings instead of always showing a toast.",
        default: false,
    },
    position: {
        type: OptionType.SELECT,
        description: "The position of the toast notification.",
        options: [
            { label: "Bottom Left", value: "bottom-left", default: true },
            { label: "Top Left", value: "top-left" },
            { label: "Top Right", value: "top-right" },
            { label: "Bottom Right", value: "bottom-right" },
        ],
    },
    timeout: {
        type: OptionType.SLIDER,
        description: "Time in seconds notifications will be shown for.",
        default: 5,
        markers: [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15],
    },
    opacity: {
        type: OptionType.SLIDER,
        description: "The visible opacity of the notification.",
        default: 100,
        markers: [10, 20, 30, 40, 50, 60, 70, 80, 90, 100],
    },
    maxNotifications: {
        type: OptionType.SLIDER,
        description: "Maximum number of notifications displayed at once.",
        default: 3,
        markers: [1, 2, 3, 4, 5],
    },
    disableInStreamerMode: {
        type: OptionType.BOOLEAN,
        description: "Do not show notifications when streamer mode is enabled.",
        default: true,
    },
    respectDoNotDisturb: {
        type: OptionType.BOOLEAN,
        description: "Do not show notifications when your status is Do Not Disturb.",
        default: false,
    },
    directMessages: {
        type: OptionType.BOOLEAN,
        description: "Show notifications for direct messages.",
        default: true,
    },
    groupMessages: {
        type: OptionType.BOOLEAN,
        description: "Show notifications for group messages.",
        default: true,
    },
    friendServerNotifications: {
        type: OptionType.BOOLEAN,
        description: "Show notifications when friends send messages in servers they share with you.",
        default: true,
    },
    ignoreUsers: {
        type: OptionType.STRING,
        description: "A list of user IDs (separate by commas) to ignore displaying notifications for.",
        default: "",
        onChange: () => {
            ignoredUsers = parseIdList(settings.store.ignoreUsers);
        },
        placeholder: "000000000000000000,111111111111111111,222222222222222222",
    },
    notifyFor: {
        type: OptionType.STRING,
        description: "A list of channel IDs (separate by commas) to always receive notifications from.",
        default: "",
        onChange: () => {
            notifyFor = parseIdList(settings.store.notifyFor);
        },
        placeholder: "000000000000000000,111111111111111111,222222222222222222",
    },
    exampleButton: {
        type: OptionType.COMPONENT,
        description: "Show an example toast notification.",
        render: () => ({
            type: "row",
            gap: 8,
            children: [
                {
                    type: "button",
                    id: "toast-example",
                    label: "Show Example Notification",
                    variant: "primary",
                    size: "small",
                    action: "example",
                },
            ],
        }),
        onAction: (action) => {
            const me = UserStore.getCurrentUser();
            if (action === "example") {
                showNotification({
                    title: "Example Notification",
                    body: "This is an example toast notification!",
                    icon: typeof me?.id === "string" ? avatarUrl(me) : undefined,
                    permanent: false,
                    noPersist: true,
                    toast: toastOptions(),
                });
            }
        },
    },
});

interface ChannelInfo {
    id: string;
    name?: string;
    type: number;
    guildId?: string;
    parentId?: string;
    recipients?: string[];
}

interface GuildNotifSettings {
    muted: boolean;
    messageNotifications: number;
    channelOverrides: Map<string, { muted: boolean; messageNotifications?: number }>;
}

let selfId: string | null = null;
let selfStatus = "online";
let streamerModeEnabled = false;
const friends = new Set<string>();
const channels = new Map<string, ChannelInfo>();
const guildSettings = new Map<string, GuildNotifSettings>();
const dmMutedChannels = new Set<string>();

function recordChannel(ch: Record<string, any>, guildId?: string): void {
    if (!ch || typeof ch.id !== "string") return;
    const recipients = Array.isArray(ch.recipients)
        ? ch.recipients
            .map((r: any) => (typeof r?.username === "string" ? r.username : null))
            .filter((u: string | null): u is string => Boolean(u))
        : undefined;
    channels.set(ch.id, {
        id: ch.id,
        name: typeof ch.name === "string" ? ch.name : undefined,
        type: typeof ch.type === "number" ? ch.type : 0,
        guildId: typeof ch.guild_id === "string" ? ch.guild_id : guildId,
        parentId: typeof ch.parent_id === "string" ? ch.parent_id : undefined,
        recipients,
    });
}

function recordGuildSettings(entry: Record<string, any>): void {
    if (!entry) return;
    if (entry.guild_id == null) {
        if (Array.isArray(entry.channel_overrides)) {
            for (const ov of entry.channel_overrides) {
                if (typeof ov?.channel_id !== "string") continue;
                if (ov.muted) dmMutedChannels.add(ov.channel_id);
                else dmMutedChannels.delete(ov.channel_id);
            }
        }
        return;
    }
    const overrides = new Map<string, { muted: boolean; messageNotifications?: number }>();
    if (Array.isArray(entry.channel_overrides)) {
        for (const ov of entry.channel_overrides) {
            if (typeof ov?.channel_id !== "string") continue;
            overrides.set(ov.channel_id, {
                muted: Boolean(ov.muted),
                messageNotifications: typeof ov.message_notifications === "number" ? ov.message_notifications : undefined,
            });
        }
    }
    guildSettings.set(String(entry.guild_id), {
        muted: Boolean(entry.muted),
        messageNotifications: typeof entry.message_notifications === "number" ? entry.message_notifications : 2,
        channelOverrides: overrides,
    });
}

function isFriend(userId: string): boolean {
    if (friends.has(userId)) return true;
    return RelationshipStore.getRelationship(userId)?.type === 1;
}

function shouldNotifyForGuildMessage(msg: Record<string, any>, ch: ChannelInfo, currentSelfId: string): boolean {
    if (notifyFor.includes(ch.id)) return true;
    if (settings.store.friendServerNotifications && isFriend(msg.author?.id)) return true;

    const gs = ch.guildId ? guildSettings.get(ch.guildId) : undefined;
    if (!gs) return false;
    if (gs.muted) return false;
    if (gs.channelOverrides.get(ch.id)?.muted) return false;
    if (ch.parentId && gs.channelOverrides.get(ch.parentId)?.muted) return false;

    const overrideLevel = gs.channelOverrides.get(ch.id)?.messageNotifications;
    const level = overrideLevel !== undefined ? overrideLevel : gs.messageNotifications;
    if (level === 2) return false; // NO_MESSAGES
    if (level === 0) return true; // ALL_MESSAGES
    const content = typeof msg.content === "string" ? msg.content : "";
    if (content.includes(`<@${currentSelfId}>`) || content.includes(`<@!${currentSelfId}>`)) return true;
    return Array.isArray(msg.mentions) && msg.mentions.some((m: any) => m?.id === currentSelfId);
}

definePlugin({
    name: "ToastNotifications",
    description: "Show a pop-up toast notification, configurable for DMs, group, friends, or guild channels.",
    authors: [EquicordDevs.Skully, Devs.Ethan, EquicordDevs.Buzzy],
    tags: ["Appearance", "Customisation", "Notifications"],
    settings,

    start() {
        ignoredUsers = parseIdList(settings.store.ignoreUsers);
        notifyFor = parseIdList(settings.store.notifyFor);
        streamerModeEnabled = Boolean(getLegacyUserSetting("streamer_mode", false));
        const me = UserStore.getCurrentUser();
        if (typeof me?.id === "string") selfId = me.id;
        const st = PresenceStore.getStatus();
        if (typeof st?.status === "string" && st.status) selfStatus = st.status;
        for (const f of RelationshipStore.getFriends()) {
            const id = f?.id ?? f?.user?.id;
            if (typeof id === "string") friends.add(id);
        }
        for (const ch of ChannelStore.getChannels()) {
            recordChannel(ch);
        }
    },

    stop() {
        ignoredUsers = [];
        notifyFor = [];
        selfId = null;
        selfStatus = "online";
        streamerModeEnabled = false;
        friends.clear();
        channels.clear();
        guildSettings.clear();
        dmMutedChannels.clear();
    },

    gateway: {
        READY(data: Record<string, any>) {
            if (typeof data?.user?.id === "string") selfId = data.user.id;
            if (Array.isArray(data?.sessions) && typeof data.sessions[0]?.status === "string") {
                selfStatus = data.sessions[0].status;
            }
            friends.clear();
            if (Array.isArray(data?.relationships)) {
                for (const rel of data.relationships) {
                    const id = rel?.id ?? rel?.user?.id;
                    if (typeof id === "string" && rel.type === 1) friends.add(id);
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
            if (Array.isArray(data) && typeof data[0]?.status === "string") selfStatus = data[0].status;
        },
        PRESENCE_UPDATE(data: { user?: { id?: string }; status?: string }) {
            if (selfId && data?.user?.id === selfId && typeof data.status === "string") selfStatus = data.status;
        },
        RELATIONSHIP_ADD(rel: { id?: string; type?: number; user?: { id?: string } }) {
            const id = rel?.id ?? rel?.user?.id;
            if (typeof id !== "string") return;
            if (rel.type === 1) friends.add(id);
            else friends.delete(id);
        },
        RELATIONSHIP_REMOVE(rel: { id?: string; user?: { id?: string } }) {
            const id = rel?.id ?? rel?.user?.id;
            if (typeof id === "string") friends.delete(id);
        },
        CHANNEL_CREATE(ch: Record<string, any>) {
            recordChannel(ch);
        },
        CHANNEL_UPDATE(ch: Record<string, any>) {
            recordChannel(ch);
        },
        CHANNEL_DELETE(ch: Record<string, any>) {
            if (typeof ch?.id === "string") {
                channels.delete(ch.id);
                dmMutedChannels.delete(ch.id);
            }
        },
        GUILD_CREATE(g: { id?: string; channels?: Record<string, any>[] }) {
            if (Array.isArray(g?.channels)) {
                for (const ch of g.channels) recordChannel(ch, g.id);
            }
        },
        GUILD_DELETE(g: { id?: string }) {
            if (typeof g?.id === "string") guildSettings.delete(g.id);
        },
        STREAMER_MODE_UPDATE(data: { value?: boolean; enabled?: boolean }) {
            if (typeof data?.value === "boolean") streamerModeEnabled = data.value;
            else if (typeof data?.enabled === "boolean") streamerModeEnabled = data.enabled;
        },
        USER_GUILD_SETTINGS_UPDATE(entry: Record<string, any>) {
            recordGuildSettings(entry);
        },
        MESSAGE_CREATE(msg: Record<string, any>) {
            const currentSelfId = selfId ?? (typeof UserStore.getCurrentUser()?.id === "string" ? UserStore.getCurrentUser()!.id : null);
            if (!currentSelfId || !msg?.channel_id || !msg?.author?.id) return;
            if (msg.author.id === currentSelfId) return;
            if (msg.channel_id === SelectedChannelStore.getChannelId()) return;
            if (ignoredUsers.includes(msg.author.id)) return;
            const currentStatus = selfStatus || PresenceStore.getStatus()?.status || "online";
            if (settings.store.respectDoNotDisturb && currentStatus === "dnd") return;
            if (settings.store.disableInStreamerMode && (streamerModeEnabled || Boolean(getLegacyUserSetting("streamer_mode", false)))) return;

            const cachedStoreCh = ChannelStore.getChannel(msg.channel_id);
            const ch: ChannelInfo = channels.get(msg.channel_id) ?? (cachedStoreCh
                ? {
                    id: msg.channel_id,
                    name: typeof cachedStoreCh.name === "string" ? cachedStoreCh.name : undefined,
                    type: typeof cachedStoreCh.type === "number" ? cachedStoreCh.type : (msg.guild_id ? 0 : 1),
                    guildId: typeof cachedStoreCh.guild_id === "string" ? cachedStoreCh.guild_id : (typeof msg.guild_id === "string" ? msg.guild_id : undefined),
                    parentId: typeof cachedStoreCh.parent_id === "string" ? cachedStoreCh.parent_id : undefined,
                    recipients: Array.isArray(cachedStoreCh.recipients)
                        ? cachedStoreCh.recipients
                            .map((r: any) => (typeof r?.username === "string" ? r.username : null))
                            .filter((u: string | null): u is string => Boolean(u))
                        : undefined,
                }
                : {
                    id: msg.channel_id,
                    type: msg.guild_id ? 0 : 1,
                    guildId: typeof msg.guild_id === "string" ? msg.guild_id : undefined,
                });

            if (ch.guildId) {
                if (!shouldNotifyForGuildMessage(msg, ch, currentSelfId)) return;
            } else {
                const isGroup = ch.type === 3;
                if (!isGroup && !settings.store.directMessages) return;
                if (isGroup && !settings.store.groupMessages) return;
                if (dmMutedChannels.has(ch.id)) return;
            }

            const author = msg.author.global_name || msg.author.username || "Unknown";
            let place = "";
            if (ch.guildId) {
                const guildName = GuildStore.getGuild(ch.guildId)?.name;
                if (guildName && ch.name) place = ` in ${guildName} › #${ch.name}`;
                else if (ch.name) place = ` in #${ch.name}`;
                else if (guildName) place = ` in ${guildName}`;
            } else if (ch.type === 3) {
                const rawGroup = ch.name?.trim() || (ch.recipients?.slice(0, 3).join(", ") ?? "");
                if (rawGroup) {
                    const groupName = rawGroup.length > 20 ? `${rawGroup.slice(0, 20)}...` : rawGroup;
                    place = ` in ${groupName}`;
                }
            }
            const rawBody = typeof msg.content === "string" ? msg.content : "";
            let body = rawBody.length > 500 ? `${rawBody.slice(0, 500)}...` : rawBody;
            if (!body) {
                if (Array.isArray(msg.attachments) && msg.attachments.length > 0) body = "[Attachment]";
                else if (Array.isArray(msg.sticker_items) && msg.sticker_items.length > 0) body = "[Sticker]";
                else if (Array.isArray(msg.embeds) && msg.embeds.length > 0) body = "[Embed]";
            }
            showNotification({
                title: `${author}${place}`,
                body,
                icon: avatarUrl(msg.author),
                noPersist: true,
                toast: toastOptions(),
                onClick: () => openChannel?.(ch.id, ch.guildId),
            });
        },
    },
});
