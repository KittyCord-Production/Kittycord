import { addChatBarButton, updateChatBarButton } from "@api/ChatButtons";
import { EquicordDevs } from "@utils/constants";
import definePlugin from "@utils/types";

const BUTTON_ID = "talk-in-reverse-toggle";
let enabled = true;
let removeChatButton: (() => void) | null = null;

function buttonMeta(): Omit<Equicord.UiSlotMeta, "onClick"> {
    return {
        label: "Reverse",
        icon: "icons/Refresh.svg",
        tooltip: enabled ? "Disable Reverse Message" : "Enable Reverse Message",
        active: enabled,
        color: enabled ? "positive" : "default",
    };
}

definePlugin({
    name: "TalkInReverse",
    description: "Reverses the message content before sending it.",
    authors: [EquicordDevs.Tolgchu],
    tags: ["Chat", "Fun"],

    start() {
        enabled = true;
        removeChatButton = addChatBarButton(BUTTON_ID, {
            chat: "main",
            ...buttonMeta(),
            onClick() {
                enabled = !enabled;
                updateChatBarButton(BUTTON_ID, buttonMeta());
            },
        });
    },

    stop() {
        removeChatButton?.();
        removeChatButton = null;
        enabled = true;
    },

    onBeforeMessageSend(_, message) {
        if (message.content.trim().startsWith("/")) return;
        if (enabled && message.content) {
            message.content = [...message.content].reverse().join("");
        }
    },
});
