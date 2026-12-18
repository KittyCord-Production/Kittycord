import { definePluginSettings } from "@api/Settings";
import { ChannelStore } from "@api/Stores";
import { EquicordDevs } from "@utils/constants";
import { openChannel } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const settings = definePluginSettings({
    onlyWhenUnfocused: {
        type: OptionType.BOOLEAN,
        default: true,
        description: "Only automatically jump to messages when Discord's window is unfocused.",
    },
});

const mutedGuilds = new Set<string>();
const mutedChannels = new Set<string>();

function isEntryMuted(entry: Record<string, any>): boolean {
    if (!entry?.muted) return false;
    const endTime = entry?.mute_config?.end_time;
    if (typeof endTime === "string" && endTime) {
        const parsed = Date.parse(endTime);
        if (Number.isFinite(parsed) && parsed <= Date.now()) return false;
    }
    return true;
}

function ingestGuildSettings(entry: Record<string, any>): void {
    if (!entry || typeof entry !== "object") return;
    const gid = entry.guild_id ? String(entry.guild_id) : null;
    if (gid) {
        if (isEntryMuted(entry)) mutedGuilds.add(gid);
        else mutedGuilds.delete(gid);
    }
    if (Array.isArray(entry.channel_overrides)) {
        for (const ov of entry.channel_overrides) {
            if (!ov?.channel_id) continue;
            const cid = String(ov.channel_id);
            if (isEntryMuted(ov)) mutedChannels.add(cid);
            else mutedChannels.delete(cid);
        }
    }
}

definePlugin({
    name: "AutoJumpToMessage",
    description: "Automatically opens the channel from new messages.",
    tags: ["Chat", "Utility"],
    authors: [EquicordDevs.k304],
    settings,

    stop() {
        mutedGuilds.clear();
        mutedChannels.clear();
    },

    gateway: {
        READY(data: { user_guild_settings?: { entries?: Record<string, any>[]; } | Record<string, any>[]; }) {
            const entries = Array.isArray(data?.user_guild_settings)
                ? data.user_guild_settings
                : Array.isArray(data?.user_guild_settings?.entries)
                    ? data.user_guild_settings.entries
                    : [];
            for (const entry of entries) ingestGuildSettings(entry);
        },
        USER_GUILD_SETTINGS_UPDATE(entry: Record<string, any>) {
            ingestGuildSettings(entry);
        },
        "equicord:notification"({ channelId, focused }: Equicord.MessageNotification) {
            if (settings.store.onlyWhenUnfocused && focused) return;
            const channel = ChannelStore.getChannel(channelId);
            const guildId = channel?.guild_id ? String(channel.guild_id) : undefined;
            if (mutedChannels.has(channelId) || mutedChannels.has(String(channel?.parent_id)) || guildId && mutedGuilds.has(guildId)) return;
            openChannel?.(channelId, guildId);
        },
    },
});
