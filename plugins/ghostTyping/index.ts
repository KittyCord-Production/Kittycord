import { addChatBarButton, updateChatBarButton } from "@api/ChatButtons";
import { ApplicationCommandInputType, sendBotMessage } from "@api/Commands";
import { RestAPI } from "@api/RestAPI";
import { Devs } from "@utils/constants";
import { showToast } from "@utils/native";
import definePlugin from "@utils/types";

const BUTTON_ID = "ghost-typing";
const INTERVAL_MS = 8_000;

let activeChannel: string | null = null;
let timer: number | undefined;
let removeButton: (() => void) | null = null;

function buttonState() {
    const on = activeChannel !== null;
    return {
        icon: "icons/Keyboard.svg",
        tooltip: on ? "Ghost typing (on)" : "Ghost typing (off)",
        active: on,
        chat: "main" as const,
    };
}

function refresh() {
    if (removeButton) updateChatBarButton(BUTTON_ID, buttonState());
}

function stopTimer() {
    if (timer !== undefined) {
        clearInterval(timer);
        timer = undefined;
    }
}

function ping() {
    if (!activeChannel) return;
    const channel = activeChannel;
    void RestAPI.post({ url: `/channels/${channel}/typing` }).catch(() => undefined);
}

function flip(channel: string): boolean {
    const on = activeChannel !== channel;
    activeChannel = on ? channel : null;
    if (on) {
        ping();
        if (timer === undefined) timer = setInterval(ping, INTERVAL_MS);
    } else {
        stopTimer();
    }
    refresh();
    return on;
}

definePlugin({
    name: "GhostTyping",
    description: "Keeps your typing indicator showing in the channel you turn it on in, until you turn it off. It sends typing as you on a timer, so use it with care.",
    tags: ["Chat", "Utility"],
    authors: [Devs.Kittycord],

    start() {
        activeChannel = null;
        stopTimer();
        removeButton = addChatBarButton(BUTTON_ID, {
            ...buttonState(),
            onClick(event) {
                const channel = event.channelId;
                if (!channel) {
                    showToast?.("Open a channel first.");
                    return;
                }
                const on = flip(channel);
                showToast?.(on ? "Ghost typing is on here." : "Ghost typing is off.");
            },
        });
    },

    stop() {
        stopTimer();
        activeChannel = null;
        removeButton?.();
        removeButton = null;
    },

    commands: [
        {
            name: "ghosttyping",
            description: "Keep your typing indicator on in this channel",
            inputType: ApplicationCommandInputType.BUILT_IN,
            execute(_args, ctx) {
                const channel = ctx.channel.id;
                const on = flip(channel);
                sendBotMessage(channel, { content: on ? "Ghost typing is on here." : "Ghost typing is off." });
            },
        },
    ],
});
