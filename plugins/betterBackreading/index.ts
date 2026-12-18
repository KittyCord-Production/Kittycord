import { addChatBarButton, updateChatBarButton } from "@api/ChatButtons";
import { definePluginSettings } from "@api/Settings";
import * as Storage from "@api/Storage";
import { UserStore } from "@api/Stores";
import { registerStyle } from "@api/Styles";
import { EquicordDevs } from "@utils/constants";
import { showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const HISTORY_KEY = "savedPositions";
const BUTTON_ID = "better-backreading";
const STYLE_ID = "better-backreading-style";
const TOOLTIP_CSS = `.vc-betterbackreading-tooltip {
    max-width: none;
    white-space: nowrap;
}`;
const MAX_AGE_MS = 90 * 24 * 60 * 60 * 1000;

interface SavedEntry {
    messageId: string;
    updatedAt: number;
}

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

function isValidSnowflake(value: unknown): value is string {
    return typeof value === "string" && /^[1-9]\d{0,19}$/.test(value) && BigInt(value) <= 18446744073709551615n;
}

function historyStorageKey(): string {
    const uid = UserStore.getCurrentUser()?.id;
    return isValidSnowflake(uid) ? `${HISTORY_KEY}:${uid}` : HISTORY_KEY;
}

function readHistory(): Record<string, SavedEntry> {
    const key = historyStorageKey();
    const raw = Storage.get<Record<string, string | SavedEntry>>(key)
        ?? (key !== HISTORY_KEY ? Storage.get<Record<string, string | SavedEntry>>(HISTORY_KEY, {}) : {});
    const now = Date.now();
    const out: Record<string, SavedEntry> = {};
    for (const [cid, val] of Object.entries(raw ?? {})) {
        if (!isValidSnowflake(cid)) continue;
        if (typeof val === "string" && isValidSnowflake(val)) {
            out[cid] = { messageId: val, updatedAt: now };
        } else if (val && typeof val === "object" && isValidSnowflake(val.messageId) && typeof val.updatedAt === "number" && val.updatedAt >= now - MAX_AGE_MS) {
            out[cid] = { messageId: val.messageId, updatedAt: Math.min(now, val.updatedAt) };
        }
    }
    return out;
}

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
            showToast?.(`Channel opening position: ${next.label}`, "info");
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
        type: OptionType.BOOLEAN,
        description: "Adds a chatbar button to quickly switch channel opening position.",
        default: false,
        onChange: syncButton,
    },
    clearSavedHistory: {
        type: OptionType.COMPONENT,
        description: "Clears local backreading progress which is tracked to restore scroll position after reloads.",
        render(): Equicord.UiNode {
            const count = Object.keys(readHistory()).length;
            return {
                type: "row",
                justify: "between",
                children: [
                    { type: "text", text: `Saved channel positions: ${count}`, size: 12, color: "muted" },
                    { type: "button", id: "bb-clear", label: "Clear", variant: "danger_secondary", action: "clear" },
                ],
            };
        },
        onAction(action: string) {
            if (action === "clear") {
                Storage.set(historyStorageKey(), {});
                if (historyStorageKey() !== HISTORY_KEY) Storage.delete(HISTORY_KEY);
                showToast?.("Cleared saved backreading history.", "success");
            }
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
