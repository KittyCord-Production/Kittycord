import { showNotification } from "@api/Notifications";
import { definePluginSettings } from "@api/Settings";
import { ChannelStore, GuildStore, RelationshipStore, SelectedChannelStore } from "@api/Stores";
import { EquicordDevs } from "@utils/constants";
import { openChannel } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const settings = definePluginSettings({
    users: {
        type: OptionType.STRING,
        description: "Comma separated list of user ids to get message toasts for",
        default: "",
        isValid(value: string) {
            if (value === "") return true;
            for (const id of value.split(",").map(id => id.trim())) {
                if (!/\d+/.test(id)) return `${id} isn't a valid user id`;
            }
            return true;
        },
    },
});

definePlugin({
    name: "MessageNotifier",
    description: "Get toasts for when chosen users send a message",
    authors: [EquicordDevs.cassie, EquicordDevs.mochienya],
    tags: ["Chat", "Notifications"],
    settings,

    gateway: {
        MESSAGE_CREATE(message: {
            id?: string;
            type?: number;
            channel_id?: string;
            guild_id?: string;
            author?: { id?: string; username?: string; global_name?: string | null; };
        }) {
            if (!message?.author?.id || message.type !== 0 || SelectedChannelStore.getChannelId() === message.channel_id) return;

            const userIds = settings.store.users.split(",").map(id => id.trim()).filter(Boolean);
            if (!userIds.includes(message.author.id)) return;

            const rel = RelationshipStore.getRelationship(message.author.id);
            const username = rel?.nickname ?? message.author.global_name ?? message.author.username ?? message.author.id;
            const channel = message.channel_id ? ChannelStore.getChannel(message.channel_id) : undefined;
            const guildId = message.guild_id ?? channel?.guild_id;
            const guild = guildId ? GuildStore.getGuild(guildId) : undefined;
            const locationName = guild
                ? `${guild.name}#${channel?.name ?? message.channel_id ?? "unknown"}`
                : channel?.name ?? "their dms";

            showNotification({
                title: `${username} sent a message`,
                body: `Click to jump to ${locationName}`,
                onClick: () => openChannel?.(message.channel_id!, guildId ?? null, message.id),
            });
        },
    },
});
