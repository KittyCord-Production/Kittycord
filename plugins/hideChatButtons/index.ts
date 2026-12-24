import { addChatBarButton, updateChatBarButton } from "@api/ChatButtons";
import { definePluginSettings, migratePluginSetting } from "@api/Settings";
import { Devs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

const BUTTON_ID = "hide-chat-buttons";

const settings = definePluginSettings({
    color: {
        type: OptionType.BOOLEAN,
        description: "Color it red on open",
        default: false,
        onChange() {
            refreshButton();
        },
    },
    open: {
        type: OptionType.BOOLEAN,
        description: "opened by default",
        default: false,
        onChange(value) {
            buttonsVisible = value;
            refreshButton();
        },
    },
});

let removeBtn: (() => void) | undefined;
let buttonsVisible = false;

function buttonState() {
    return {
        chatBarButtonWrapper: { open: buttonsVisible, hideWhenDisabled: true },
        icon: buttonsVisible ? "icons/EyeSlash.svg" : "icons/Eye.svg",
        tooltip: buttonsVisible ? "Close" : "Open",
        color: buttonsVisible && settings.store.color ? "danger" : "default",
    };
}

function refreshButton() {
    if (removeBtn) updateChatBarButton(BUTTON_ID, buttonState());
}

migratePluginSetting("HideChatButtons", "open", "Open");
migratePluginSetting("HideChatButtons", "color", "Color");
definePlugin({
    name: "HideChatButtons",
    description: "Able to hide the chat buttons",
    tags: ["Chat", "Utility"],
    authors: [Devs.iamme],
    settings,

    start() {
        buttonsVisible = settings.store.open;
        removeBtn = addChatBarButton(BUTTON_ID, {
            ...buttonState(),
            onClick() {
                buttonsVisible = !buttonsVisible;
                refreshButton();
            },
        });
    },

    stop() {
        removeBtn?.();
        removeBtn = undefined;
    },
});
