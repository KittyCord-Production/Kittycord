import { addChatBarButton, removeChatBarButton } from "@api/ChatButtons";
import { definePluginSettings } from "@api/Settings";
import { SelectedChannelStore } from "@api/Stores";
import { EquicordDevs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

const BUTTON_ID = "message-fetch-timer";

let currentFetch: { channelId: string; startTime: number; } | null = null;
let currentChannelId: string | null = null;
const channelTimings = new Map<string, number>();

const settings = definePluginSettings({
    showIcon: {
        type: OptionType.BOOLEAN,
        description: "Show fetch time icon in message bar",
        default: true,
        onChange: syncButton,
    },
    showMs: {
        type: OptionType.BOOLEAN,
        description: "Show milliseconds in timing",
        default: true,
        onChange: syncButton,
    },
    iconColor: {
        type: OptionType.STRING,
        description: "Icon color (CSS color value)",
        default: "#00d166",
        onChange: syncButton,
    },
});

function syncButton() {
    const time = currentChannelId ? channelTimings.get(currentChannelId) : undefined;
    const { showIcon, showMs, iconColor } = settings.store;
    if (!showIcon || time === undefined || (!showMs && Math.round(time / 1000) === 0)) {
        removeChatBarButton(BUTTON_ID);
        return;
    }
    const displayTime = showMs ? `${Math.round(time)}ms` : `${Math.round(time / 1000)}s`;
    addChatBarButton(BUTTON_ID, {
        chat: "main",
        node: {
            type: "row",
            gap: 4,
            align: "center",
            children: [
                { type: "icon", icon: "icons/Clock.svg", size: 16 },
                { type: "text", text: displayTime, size: 12, weight: 500, color: iconColor },
            ],
        },
    });
}

function handleMessageLoad(channelId: string) {
    if (!currentFetch || channelId !== currentFetch.channelId) return;
    if (channelTimings.has(currentFetch.channelId)) return;

    channelTimings.set(currentFetch.channelId, Date.now() - currentFetch.startTime);
    currentFetch = null;
    syncButton();
}

definePlugin({
    name: "MessageFetchTimer",
    description: "Shows how long it took to fetch messages for the current channel",
    authors: [EquicordDevs.GroupXyz],
    tags: ["Chat", "Utility"],
    settings,

    start() {
        currentChannelId = SelectedChannelStore.getChannelId() ?? null;
    },

    stop() {
        removeChatBarButton(BUTTON_ID);
        currentFetch = null;
        channelTimings.clear();
        currentChannelId = null;
    },

    gateway: {
        "equicord:channel-select"({ channelId }: { channelId: string; }) {
            if (channelId && channelId !== currentChannelId) {
                currentChannelId = channelId;
                currentFetch = { channelId, startTime: Date.now() };
                syncButton();
            }
        },
        "equicord:messages-loaded"({ channelId }: { channelId: string; }) {
            handleMessageLoad(channelId);
        },
        MESSAGE_CREATE(data: Record<string, any>) {
            if (typeof data?.channel_id === "string") handleMessageLoad(data.channel_id);
        },
    },
});
