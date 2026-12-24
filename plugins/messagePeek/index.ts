import { refreshMemberListDecorators } from "@api/MemberListDecorators";
import { definePluginSettings } from "@api/Settings";
import { ChannelStore } from "@api/Stores";
import { Devs, EquicordDevs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";
import { timestampFromSnowflake } from "../shared/snowflake";

const settings = definePluginSettings({
    hideMuted: {
        type: OptionType.BOOLEAN,
        description: "Hide message previews and timestamps for muted DMs and group chats.",
        default: false,
    },
});

const lastMessageIds = new Map<string, string>();
const mutedChannels = new Set<string>();

function ingestGuildSettings(entry: Record<string, any>): void {
    if (entry?.guild_id || !Array.isArray(entry?.channel_overrides)) return;
    for (const override of entry.channel_overrides) {
        if (!override?.channel_id) continue;
        const endTime = Date.parse(override.mute_config?.end_time ?? "");
        if (override.muted && !(endTime <= Date.now())) mutedChannels.add(String(override.channel_id));
        else mutedChannels.delete(String(override.channel_id));
    }
}

function formatRelativeTime(timestamp: number): string {
    const diff = Date.now() - timestamp;
    const minutes = Math.floor(diff / 60000);
    const hours = Math.floor(diff / 3600000);
    const days = Math.floor(diff / 86400000);

    if (days >= 365) return `${Math.floor(days / 365)}y`;
    if (days >= 30) return `${Math.floor(days / 30)}mo`;
    if (days > 0) return `${days}d`;
    if (hours > 0) return `${hours}h`;
    return `${Math.max(1, minutes)}m`;
}

definePlugin({
    name: "MessagePeek",
    description: "Shows the last message preview and timestamp in the Direct Messages list.",
    tags: ["Appearance", "Chat"],
    authors: [Devs.prism, EquicordDevs.justjxke],
    settings,

    renderMemberListDecorator({ channel, type }) {
        if (type !== "dm" || !channel?.id) return null;
        const channelId = String(channel.id);
        if (settings.store.hideMuted && mutedChannels.has(channelId)) return null;
        const lastMessageId = lastMessageIds.get(channelId) ?? ChannelStore.getChannel(channelId)?.last_message_id ?? channel.last_message_id;
        if (!lastMessageId) return null;
        return { text: formatRelativeTime(timestampFromSnowflake(String(lastMessageId))) };
    },

    stop() {
        lastMessageIds.clear();
        mutedChannels.clear();
    },

    gateway: {
        READY(data: { user_guild_settings?: { entries?: Record<string, any>[]; } | Record<string, any>[]; }) {
            const entries = Array.isArray(data?.user_guild_settings) ? data.user_guild_settings : data?.user_guild_settings?.entries ?? [];
            for (const entry of entries) ingestGuildSettings(entry);
        },
        USER_GUILD_SETTINGS_UPDATE(entry: Record<string, any>) {
            ingestGuildSettings(entry);
        },
        MESSAGE_CREATE(message: Record<string, any>) {
            if (message?.guild_id || !message?.channel_id || !message?.id) return;
            lastMessageIds.set(String(message.channel_id), String(message.id));
            refreshMemberListDecorators();
        },
    },
});
