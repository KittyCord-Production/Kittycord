import { addChatBarButton, listChatBarButtons, updateChatBarButton } from "@api/ChatButtons";
import { definePluginSettings, migratePluginSetting } from "@api/Settings";
import { setUiExtensionHidden } from "@api/UI";
import { Devs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

const BUTTON_ID = "hide-chat-buttons";

const settings = definePluginSettings({
    color: {
        type: OptionType.BOOLEAN,
        description: "Color it red on open",
        default: false,
        onChange() {
            if (active) refreshButton();
        },
    },
    open: {
        type: OptionType.BOOLEAN,
        description: "opened by default",
        default: false,
        onChange(value) {
            buttonsVisible = value;
            if (active) applyVisibility();
        },
    },
});

let active = false;
let removeBtn: (() => void) | undefined;
let buttonsVisible = false;
let syncTimer: number | undefined;
const hiddenByPlugin = new Map<string, { slot: string; id: string; owner: string; }>();

function buttonState() {
    return {
        icon: buttonsVisible ? "icons/EyeSlash.svg" : "icons/Eye.svg",
        tooltip: buttonsVisible ? "Close" : "Open",
        active: buttonsVisible,
        color: buttonsVisible && settings.store.color ? "danger" : "default",
    };
}

function refreshButton() {
    if (removeBtn) updateChatBarButton(BUTTON_ID, buttonState());
}

function restoreButtons() {
    for (const entry of hiddenByPlugin.values()) {
        setUiExtensionHidden(entry.slot, entry.id, false, entry.owner);
    }
    hiddenByPlugin.clear();
}

function applyVisibility() {
    if (buttonsVisible) {
        restoreButtons();
    } else {
        for (const entry of listChatBarButtons() as (Equicord.UiExtensionEntry & { hidden?: boolean; })[]) {
            if (entry.id === BUTTON_ID || entry.hidden) continue;
            if (setUiExtensionHidden(entry.slot, entry.id, true, entry.owner)) {
                hiddenByPlugin.set(`${entry.owner}:${entry.id}`, entry);
            }
        }
    }
    refreshButton();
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
        active = true;
        buttonsVisible = settings.store.open;
        removeBtn = addChatBarButton(BUTTON_ID, {
            ...buttonState(),
            onClick() {
                buttonsVisible = !buttonsVisible;
                applyVisibility();
            },
        });
        applyVisibility();
        syncTimer = setInterval(() => {
            if (active && !buttonsVisible) applyVisibility();
        }, 2000);
    },

    stop() {
        active = false;
        clearInterval(syncTimer);
        syncTimer = undefined;
        restoreButtons();
        removeBtn?.();
        removeBtn = undefined;
    },
});
