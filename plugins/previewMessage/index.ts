import { addChatBarButton } from "@api/ChatButtons";
import { sendBotMessage } from "@api/Commands";
import { DraftStore, DraftType, SelectedChannelStore, UserStore } from "@api/Stores";
import { Devs } from "@utils/constants";
import definePlugin from "@utils/types";

let removeBtn: (() => void) | undefined;

function preview(channelId?: string) {
    const content = channelId && DraftStore.getDraft(channelId, DraftType.ChannelMessage);
    if (!content) return;
    sendBotMessage(channelId, { content, author: UserStore.getCurrentUser() });
}

function setVisible(visible: boolean) {
    if (visible === !!removeBtn) return;
    if (!visible) {
        removeBtn?.();
        removeBtn = undefined;
        return;
    }
    removeBtn = addChatBarButton("preview-message", {
        chat: "any",
        icon: "icons/Eye.svg",
        tooltip: "Preview Message",
        color: "default",
        onClick: event => preview(event.channelId),
    });
}

definePlugin({
    name: "PreviewMessage",
    description: "Lets you preview your message before sending it.",
    tags: ["Chat", "Utility"],
    authors: [Devs.Aria],
    isVencord: true,

    start() {
        const channelId = SelectedChannelStore.getChannelId();
        setVisible(!!channelId && DraftStore.getDraft(channelId, DraftType.ChannelMessage).length > 0);
    },

    stop() {
        setVisible(false);
    },

    gateway: {
        "equicord:draft-change"({ draft }: { draft: string; }) {
            setVisible(draft.length > 0);
        },
    },
});
