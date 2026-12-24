import { addContextMenuItem } from "@api/ContextMenu";
import { RestAPI } from "@api/RestAPI";
import { ChannelStore, UserStore } from "@api/Stores";
import { EquicordDevs } from "@utils/constants";
import { log } from "@utils/Logger";
import { openChannel, showToast } from "@utils/native";
import definePlugin from "@utils/types";

const cleanups: (() => void)[] = [];

async function findLastActive(userId: string, channelId: string | undefined, guildId: string | null | undefined) {
    if (!userId) {
        showToast?.("Channel information not available.", "critical");
        return;
    }

    const rawGuildId = guildId ?? (channelId ? (ChannelStore.getChannel(channelId)?.guild_id ?? null) : null);
    const isDM = !rawGuildId || rawGuildId === "@me";
    const resolvedGuildId = isDM ? "@me" : rawGuildId;

    const searchUrl = isDM
        ? (channelId ? `/channels/${channelId}/messages/search` : null)
        : `/guilds/${resolvedGuildId}/messages/search`;

    if (!searchUrl) {
        showToast?.("Channel information not available.", "critical");
        return;
    }

    try {
        const res = await RestAPI.get({
            url: searchUrl,
            query: {
                author_id: userId,
                channel_id: channelId,
                sort_by: "timestamp",
                sort_order: "desc",
                offset: 0,
            },
        });

        const msg = res.body?.messages?.flat().find((item: any) => item?.author?.id === userId);
        if (!msg?.id) {
            showToast?.("Couldn't find any recent messages from this user.", "critical");
            return;
        }

        openChannel?.(String(msg.channel_id || channelId || ""), isDM ? null : resolvedGuildId, String(msg.id));
    } catch (error) {
        log.error("Error finding last message:", error);
        showToast?.("Failed to find messages. Check console for details.", "critical");
    }
}

definePlugin({
    name: "LastActive",
    description: "A plugin to jump to last active message from yourself or another user in a channel/server.",
    tags: ["Chat", "Utility"],
    authors: [EquicordDevs.Crxa],

    start() {
        const onChannelClick = (event: Equicord.UiClickEvent) => {
            const userId = UserStore.getCurrentUser()?.id || "";
            void findLastActive(userId, event.channelId, event.guildId);
        };

        cleanups.push(
            addContextMenuItem("channel-context", {
                icon: "icons/Clock.svg",
                id: "vc-last-active-channel",
                color: "#aa6746",
                label: "Your Last Message",
                onClick: onChannelClick,
            }),
            addContextMenuItem("thread-context", {
                icon: "icons/Clock.svg",
                id: "vc-last-active-thread",
                color: "#aa6746",
                label: "Your Last Message",
                onClick: onChannelClick,
            }),
            addContextMenuItem("user-context", {
                icon: "icons/UserClock.svg",
                id: "vc-last-active-user",
                color: "#aa6746",
                label: "User's Last Message",
                render: ({ userId, channelId }) => userId && channelId ? {} : null,
                onClick(event) {
                    const userId = event.userId || "";
                    if (!userId) return;
                    void findLastActive(userId, event.channelId, event.guildId);
                },
            }),
        );
    },

    stop() {
        while (cleanups.length) cleanups.pop()?.();
    },
});
