import { addChatBarButton, updateChatBarButton } from "@api/ChatButtons";
import { definePluginSettings } from "@api/Settings";
import { Devs, EquicordDevs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

const SUPPRESS_NOTIFICATIONS = 1 << 12; // 4096
const IS_VOICE_MESSAGE = 1 << 13; // 8192
const SEND_MESSAGE_URL_RE = /\/channels\/(\d+)\/messages(?:\?|$)/;

const settings = definePluginSettings({
    silent: {
        type: OptionType.BOOLEAN,
        description: "Send messages as silent messages",
        default: false,
        hidden: true,
        onChange(value: boolean) {
            refreshButton(value);
        },
    },
    persistState: {
        type: OptionType.SELECT,
        description: "How to persist the silent message toggle state",
        options: [
            { label: "Don't persist (reset on channel change)", value: "none", default: true },
            { label: "Persist between channels", value: "channels" },
            { label: "Persist between channels and restarts", value: "restarts" },
        ],
        onChange(newValue: string) {
            if (newValue === "none") reset();
        },
    },
    autoDisable: {
        type: OptionType.BOOLEAN,
        description: "Automatically disable the silent message toggle again after sending one",
        default: true,
    },
});

let removeBtn: (() => void) | null = null;
let armedChannel: string | undefined;

function buttonState(silentOverride?: boolean) {
    const active = silentOverride ?? settings.store.silent;
    return {
        icon: active ? "icons/BellSlash.svg" : "icons/Bell.svg",
        active,
        color: active ? "brand" : "default",
        tooltip: active ? "Disable Silent Message" : "Enable Silent Message",
    };
}

function reset() {
    armedChannel = undefined;
    settings.store.silent = false;
    refreshButton(false);
}

function refreshButton(silentOverride?: boolean) {
    if (removeBtn) updateChatBarButton("silent-message", buttonState(silentOverride));
}

function consumeSilentFlag(channelId: string): number {
    if (!settings.store.silent) return 0;
    if (settings.store.persistState === "none" && armedChannel && channelId !== armedChannel) {
        reset();
        return 0;
    }
    if (settings.store.autoDisable) reset();
    return SUPPRESS_NOTIFICATIONS;
}

definePlugin({
    name: "SilentMessageToggle",
    description: "Adds a button to the chat bar to toggle sending a silent message.",
    authors: [Devs.Nuckyz, Devs.CatNoir, EquicordDevs.Z1xus],
    isVencord: true,
    isModified: true,
    tags: ["Chat", "Utility"],
    settings,
    start() {
        if (settings.store.persistState !== "restarts") settings.store.silent = false;
        removeBtn = addChatBarButton("silent-message", {
            chat: "main",
            ...buttonState(),
            onClick({ channelId }) {
                const sameChannel = !armedChannel || armedChannel === channelId;
                const activeHere = settings.store.silent && (settings.store.persistState !== "none" || sameChannel);
                armedChannel = channelId;
                const next = !activeHere;
                settings.store.silent = next;
                refreshButton(next);
            },
        });
    },
    stop() {
        removeBtn?.();
        removeBtn = null;
        armedChannel = undefined;
    },
    onBeforeMessageSend(channelId, msg) {
        const flag = consumeSilentFlag(channelId);
        if (flag) msg.flags |= flag;
    },
    onBeforeRestRequest(req) {
        if (req.method !== "POST" || !req.body || typeof req.body !== "object") return;
        const match = SEND_MESSAGE_URL_RE.exec(req.url);
        if (!match) return;
        const flags = Number(req.body.flags ?? 0);
        if ((flags & IS_VOICE_MESSAGE) === 0 || (flags & SUPPRESS_NOTIFICATIONS) !== 0) return;
        const flag = consumeSilentFlag(match[1]);
        if (flag) req.body.flags = flags | flag;
    },
});
