import { addChatBarButton, updateChatBarButton } from "@api/ChatButtons";
import { definePluginSettings } from "@api/Settings";
import * as Storage from "@api/Storage";
import { Devs } from "@utils/constants";
import { showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const BUTTON_ID = "spoiler-mode";
const STORAGE_KEY = "enabled";
const LIMIT = 2000;
const SEND_URL_RE = /^\/channels\/\d+\/messages(?:\?|$)/;
const encoder = new TextEncoder();

let spoilerOn = false;
let removeButton: (() => void) | null = null;

const settings = definePluginSettings({
    spoilerMode: {
        type: OptionType.BOOLEAN,
        displayName: "Spoiler mode",
        description: "Wrap outgoing messages and attachments in spoilers automatically.",
        default: false,
        onChange(value: boolean) {
            setState(value);
        },
    },
});

function buttonState() {
    return {
        icon: spoilerOn ? "icons/Eye.svg" : "icons/EyeSlash.svg",
        tooltip: spoilerOn ? "Spoiler mode (on)" : "Spoiler mode (off)",
        active: spoilerOn,
        chat: "main" as const,
    };
}

function refreshButton() {
    if (removeButton) updateChatBarButton(BUTTON_ID, buttonState());
}

function setState(on: boolean) {
    spoilerOn = on;
    Storage.set(STORAGE_KEY, on ? "true" : "false");
    refreshButton();
}

function wrapText(text: string): string | null {
    if (text.trim().length === 0 || text.includes("||")) return null;
    if (encoder.encode(text).length + 4 > LIMIT) {
        showToast?.("Message too long to wrap in spoilers.", "warning");
        return null;
    }
    return `||${text}||`;
}

function spoilerizeRequest(request: Equicord.OutgoingRestRequest) {
    if (!spoilerOn || request.method !== "POST" || !SEND_URL_RE.test(request.url)) return;
    const attachments = request.body?.attachments;
    if (!Array.isArray(attachments)) return;
    for (const attachment of attachments) {
        const filename = attachment?.filename;
        if (typeof filename === "string" && !filename.startsWith("SPOILER_")) {
            attachment.filename = `SPOILER_${filename}`;
        }
    }
}

definePlugin({
    name: "SpoilerMode",
    description: "Adds a toggle that spoilers everything you send.",
    tags: ["Chat", "Privacy", "Utility"],
    authors: [Devs.Kittycord],
    settings,

    start() {
        const saved = Storage.get<unknown>(STORAGE_KEY) === "true";
        spoilerOn = Boolean(settings.store.spoilerMode) || saved;
        removeButton = addChatBarButton(BUTTON_ID, {
            ...buttonState(),
            onClick() {
                setState(!spoilerOn);
            },
        });
    },

    stop() {
        removeButton?.();
        removeButton = null;
        spoilerOn = false;
    },

    onBeforeMessageSend(_channelId, message) {
        if (!spoilerOn || typeof message.content !== "string") return;
        const wrapped = wrapText(message.content);
        if (wrapped !== null) message.content = wrapped;
    },

    onBeforeRestRequest(request) {
        spoilerizeRequest(request);
    },
});
