import { addChatBarButton, updateChatBarButton } from "@api/ChatButtons";
import { definePluginSettings } from "@api/Settings";
import { EquicordDevs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

const settings = definePluginSettings({
    showIcon: {
        type: OptionType.BOOLEAN,
        default: true,
        description: "Show a button to toggle the Ingtoninator plugin",
        restartNeeded: true,
        onChange: syncButton,
    },
    isEnabled: {
        type: OptionType.BOOLEAN,
        description: "Enable or disable the Ingtoninator",
        default: true,
        onChange: refreshButton,
    },
});

let removeButton: (() => void) | undefined;
let running = false;

function buttonState() {
    const active = settings.store.isEnabled;
    return { icon: "icons/PencilSparkle.svg", active, color: active ? "default" : "danger", tooltip: active ? "Ingtoninator Enabled" : "Ingtoninator Disabled" };
}

function refreshButton() {
    if (running && removeButton) updateChatBarButton("ingtoninator", buttonState());
}

function syncButton() {
    if (!running) return;
    if (settings.store.showIcon && !removeButton) {
        removeButton = addChatBarButton("ingtoninator", {
            chat: "main",
            ...buttonState(),
            onClick() {
                settings.store.isEnabled = !settings.store.isEnabled;
                refreshButton();
            },
        });
    } else if (!settings.store.showIcon && removeButton) {
        removeButton();
        removeButton = undefined;
    }
}


definePlugin({
    name: "Ingtoninator",
    description: "Suffixes 'ington' to a random word in your message",
    authors: [EquicordDevs.zyqunix, EquicordDevs.BioTomateDE],
    tags: ["Fun"],
    settings,
    start() {
        running = true;
        syncButton();
    },
    stop() {
        running = false;
        removeButton?.();
        removeButton = undefined;
    },
    onBeforeMessageSend(_, message) {
        if (message.content.trim().startsWith("/")) return;
        const text = message.content;
        if (!settings.store.isEnabled || !text.trim()) return;

        const links = new Set<number>();
        for (const link of text.matchAll(/https?:\/\/[^\s]+\.[^\s]+/g)) {
            for (let i = link.index; i < link.index + link[0].length; i++) links.add(i);
        }
        const words = Array.from(text.matchAll(/[\p{L}]+/gu))
            .filter(match => !links.has(match.index) && match[0] !== "i" && match[0] !== "I" && !"aeouy".includes(match[0].slice(-1).toLowerCase()));
        if (!words.length) return;

        const { 0: word, index } = words[Math.floor(Math.random() * words.length)];
        const upper = word.toUpperCase();
        const suffix = "INGTON".slice(["INGTON", "INGTO", "INGT", "ING", "IN", "I"].find(end => upper.endsWith(end))?.length ?? 0);
        const end = index + word.length;
        message.content = text.slice(0, end) + (word === upper ? suffix : suffix.toLowerCase()) + text.slice(end);
    },
});
