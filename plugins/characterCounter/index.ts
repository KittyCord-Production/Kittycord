import { addChatBarButton, removeChatBarButton } from "@api/ChatButtons";
import { definePluginSettings } from "@api/Settings";
import { DraftStore, DraftType, SelectedChannelStore, UserStore } from "@api/Stores";
import { Devs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

const BUTTON_ID = "vc-charCounter-counter";

const settings = definePluginSettings({
    colorEffects: {
        type: OptionType.BOOLEAN,
        description: "Enable yellow/red colouring as you get closer to the character limit",
        default: true,
    },
});

function syncCounter(channelId = SelectedChannelStore.getChannelId()) {
    const text = channelId ? DraftStore.getDraft(channelId, DraftType.ChannelMessage) : "";
    if (!text) {
        removeChatBarButton(BUTTON_ID);
        return;
    }
    const charMax = UserStore.getCurrentUser()?.premium_type === 2 ? 4000 : 2000;
    const percentage = text.length / charMax * 100;
    const color = !settings.store.colorEffects || percentage < 50 ? "muted" : percentage < 75 ? "warn" : percentage < 90 ? "#f57731" : "danger";
    addChatBarButton(BUTTON_ID, {
        chat: "main",
        node: { type: "text", text: `${text.length}/${charMax}`, size: 12, color },
    });
}

definePlugin({
    name: "CharacterCounter",
    description: "Adds a character counter to the chat input",
    tags: ["Utility"],
    authors: [Devs.thororen, Devs.creations],
    isVencord: true,
    settings,

    start() {
        syncCounter();
    },

    stop() {
        removeChatBarButton(BUTTON_ID);
    },

    gateway: {
        "equicord:draft-change"({ channelId }: { channelId: string; }) {
            if (channelId === SelectedChannelStore.getChannelId()) syncCounter(channelId);
        },
        "equicord:channel-select"({ channelId }: { channelId: string; }) {
            syncCounter(channelId);
        },
    },
});
