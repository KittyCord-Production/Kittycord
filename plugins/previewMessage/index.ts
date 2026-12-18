import { addChatBarButton } from "@api/ChatButtons";
import { sendBotMessage } from "@api/Commands";
import { UserStore } from "@api/Stores";
import { readClipboard } from "@utils/clipboard";
import { Devs } from "@utils/constants";
import definePlugin from "@utils/types";

let removeBtn: (() => void) | undefined;

function preview(content?: string, channelId?: string) {
    if (!content || !channelId) return;
    sendBotMessage(channelId, { content, author: UserStore.getCurrentUser() });
}

definePlugin({
    name: "PreviewMessage",
    description: "Lets you preview your message before sending it.",
    tags: ["Chat", "Utility"],
    authors: [Devs.Aria],
    isVencord: true,

    start() {
        removeBtn = addChatBarButton("preview-message", {
            chat: "any",
            icon: "icons/Eye.svg",
            tooltip: "Preview Message",
            color: "default",
            onClick: event => preview(readClipboard?.(), event.channelId),
        });
    },

    stop() {
        removeBtn?.();
        removeBtn = undefined;
    },
});
