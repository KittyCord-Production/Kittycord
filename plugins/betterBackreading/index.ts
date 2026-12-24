import { addChatBarButton, updateChatBarButton } from "@api/ChatButtons";
import * as DataStore from "@api/DataStore";
import { definePluginSettings } from "@api/Settings";
import { UserStore } from "@api/Stores";
import { registerStyle } from "@api/Styles";
import { EquicordDevs } from "@utils/constants";
import { openModal } from "@utils/modal";
import definePlugin, { OptionType } from "@utils/types";

const KEY_PREFIX = "BetterBackreading:positions:v1:";
const BUTTON_ID = "better-backreading";
const STYLE_ID = "better-backreading-style";
const TOOLTIP_CSS = `.vc-betterbackreading-tooltip {
    max-width: none;
    white-space: nowrap;
}`;

const SCROLL_MODES = [
    { label: "Saved Position > Latest Message", value: "savedLatest" },
    { label: "Saved Position > Oldest Unread > Latest Message", value: "saved" },
    { label: "Oldest Unread > Latest Message", value: "unread" },
    { label: "Latest Message", value: "bottom" },
    { label: "Discord Default", value: "default" },
] as const;

let running = false;
let removeBtn: (() => void) | undefined;
let removeStyle: (() => void) | undefined;
let clearResult: "Success" | "Failure" | null = null;
let clearBusy = false;

function validateInteger(value: string, min: number, max: number) {
    const parsed = Number(value);
    return Number.isInteger(parsed) && parsed >= min && parsed <= max || `Enter a whole number from ${min} to ${max}.`;
}

function openingPosition(): string {
    return SCROLL_MODES.find(mode => mode.value === settings.store.channelOpenScrollMode)?.label ?? "Discord Default";
}

function updateButtonState(): void {
    if (!removeBtn) return;
    const active = settings.store.channelOpenScrollMode !== "default";
    updateChatBarButton(BUTTON_ID, {
        tooltip: openingPosition(),
        active,
        color: active ? "brand" : "default",
    });
}

function syncButton(): void {
    if (!running || !settings.store.addChatbarButton) {
        removeBtn?.();
        removeBtn = undefined;
        return;
    }
    if (removeBtn) {
        updateButtonState();
        return;
    }
    const active = settings.store.channelOpenScrollMode !== "default";
    removeBtn = addChatBarButton(BUTTON_ID, {
        chat: "any",
        icon: "icons/Clock.svg",
        tooltip: openingPosition(),
        label: "Channel Opening Position",
        active,
        color: active ? "brand" : "default",
        onClick() {
            const current = settings.store.channelOpenScrollMode;
            const idx = SCROLL_MODES.findIndex(mode => mode.value === current);
            const next = SCROLL_MODES[(idx + 1) % SCROLL_MODES.length];
            settings.store.channelOpenScrollMode = next.value;
            updateButtonState();
        },
        onAuxClick() {
            openModal({ title: "BetterBackreading", size: "lg", body: { type: "plugin_settings", name: "BetterBackreading" } });
        },
    });
}

const settings = definePluginSettings({
    imageScrollMargin: {
        displayName: "Image Preload Distance",
        type: OptionType.STRING,
        description: "How far ahead to load images, in pixels (300-3000).",
        default: "1500",
        restartNeeded: true,
        isValid: value => validateInteger(value, 300, 3000),
    },
    messageLoadBuffer: {
        displayName: "Message Load Buffer",
        type: OptionType.STRING,
        description: "How far ahead to fetch more messages, in pixels (500-3000).",
        default: "1500",
        restartNeeded: true,
        isValid: value => validateInteger(value, 500, 3000),
    },
    useDiscordMessageCount: {
        displayName: "Use Discord's Dynamic Message Count",
        type: OptionType.BOOLEAN,
        description: "Let Discord choose how many messages to fetch based on your window and chat settings.",
        default: true,
    },
    messageCount: {
        displayName: "Custom Message Count",
        type: OptionType.STRING,
        description: "How many messages to fetch per history request when the dynamic count is disabled (30-100).",
        default: "50",
        isValid: value => validateInteger(value, 30, 100),
        disabled() { return this.store.useDiscordMessageCount; },
    },
    channelOpenScrollMode: {
        displayName: "Channel Opening Position",
        type: OptionType.SELECT,
        description:
            'Where in the chat history to open channels. If you leave within 5 messages of the latest, "Saved Position" is considered unset and the next fallback is used. If your last-read message is older than the maximum age below, the channel is considered abandoned and "Oldest Unread" is considered unset.',
        options: [
            { label: "Saved Position > Latest Message", value: "savedLatest" },
            { label: "Saved Position > Oldest Unread > Latest Message", value: "saved", default: true },
            { label: "Oldest Unread > Latest Message", value: "unread" },
            { label: "Latest Message", value: "bottom" },
            { label: "Discord Default", value: "default" },
        ],
        onChange: updateButtonState,
    },
    maximumLastReadAge: {
        displayName: "Maximum Last-Read Age",
        type: OptionType.STRING,
        description: 'Maximum age of your last-read message, in minutes, to use the "Oldest Unread" fallback. Set to 0 for unlimited.',
        default: "10080",
        isValid: value => validateInteger(value, 0, 5256000),
        disabled() { return this.store.channelOpenScrollMode !== "saved" && this.store.channelOpenScrollMode !== "unread"; },
    },
    showJumpToPresentSooner: {
        displayName: "Show Jump To Present Button Sooner",
        type: OptionType.BOOLEAN,
        description: "Shows the Jump To Present button when scrolled 5 or more messages above the latest.",
        default: true,
    },
    addChatbarButton: {
        displayName: "Add Chatbar Button",
        type: OptionType.BOOLEAN,
        description: "Adds a chatbar button to quickly switch channel opening position.",
        default: false,
        onChange: syncButton,
    },
    clearSavedHistory: {
        displayName: "Clear Saved History",
        type: OptionType.COMPONENT,
        description: "Clears local backreading progress which is tracked to restore scroll position after reloads.",
        render(): Equicord.UiNode {
            return { type: "button", id: "bb-clear", label: clearResult ?? "Clear", variant: "secondary", disabled: clearBusy, action: "clear" };
        },
        onAction(action: string) {
            const userId = UserStore.getCurrentUser()?.id;
            if (action !== "clear" || clearBusy) return;
            clearBusy = true;
            clearResult = null;
            void (userId ? DataStore.del(KEY_PREFIX + userId) : Promise.reject())
                .then(() => clearResult = "Success", () => clearResult = "Failure")
                .finally(() => {
                    clearBusy = false;
                    setTimeout(() => clearResult = null, 5000);
                });
        },
    },
});

definePlugin({
    name: "BetterBackreading",
    description: "Improve backreading with earlier message loading and less rubberbanding.",
    tags: ["Chat", "Utility"],
    authors: [EquicordDevs.Etorix],
    settings,

    start() {
        running = true;
        removeStyle = registerStyle(STYLE_ID, TOOLTIP_CSS);
        syncButton();
    },

    stop() {
        running = false;
        removeBtn?.();
        removeStyle?.();
        removeBtn = removeStyle = undefined;
    },
});
