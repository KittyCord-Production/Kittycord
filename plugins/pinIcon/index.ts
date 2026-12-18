import { addMessageDecoration } from "@api/MessageDecorations";
import { ChannelStore, MessageStore } from "@api/Stores";
import { Devs } from "@utils/constants";
import { showToast } from "@utils/native";
import definePlugin from "@utils/types";
import { getContextMessage } from "../viewRaw/messageContext";

const MAX_TRACKED_PINS = 200;
const pinDecorations = new Map<string, () => void>();
let active = false;

function removePinDecoration(messageId: string): void {
    const dispose = pinDecorations.get(messageId);
    if (dispose) {
        pinDecorations.delete(messageId);
        dispose();
    }
}

function syncPinDecoration(message: Record<string, any> | undefined): void {
    if (!active || !message || typeof message.id !== "string" || !message.id) return;
    const id = message.id;
    if (message.pinned === true) {
        if (pinDecorations.has(id)) return;
        if (pinDecorations.size >= MAX_TRACKED_PINS) {
            const oldest = pinDecorations.keys().next().value;
            if (oldest) removePinDecoration(oldest);
        }
        const dispose = addMessageDecoration(`pin-icon-${id}`, {
            target: id,
            messageId: id,
            channelId: typeof message.channel_id === "string" ? message.channel_id : undefined,
            icon: "icons/Pin.svg",
            iconOnly: true,
            tooltip: "Pinned message",
            label: "Pinned",
            async onClick(event) {
                const live = await getContextMessage(event);
                showToast?.(
                    live?.pinned === false ? "This message is no longer pinned." : "This message is pinned.",
                    "info",
                );
            },
        });
        pinDecorations.set(id, dispose);
    } else if (message.pinned === false) {
        removePinDecoration(id);
    }
}

function seedCachedPins(): void {
    for (const ch of ChannelStore.getChannels()) {
        if (!ch?.id) continue;
        for (const msg of MessageStore.getMessages(String(ch.id), 50)) {
            if (msg?.pinned === true) syncPinDecoration(msg);
        }
    }
}

definePlugin({
    name: "PinIcon",
    description: "Adds a pin icon to pinned messages",
    tags: ["Appearance", "Chat"],
    authors: [Devs.iamme],

    start() {
        active = true;
        seedCachedPins();
    },

    stop() {
        active = false;
        for (const dispose of pinDecorations.values()) dispose();
        pinDecorations.clear();
    },

    gateway: {
        MESSAGE_CREATE(data: Record<string, any>) {
            syncPinDecoration(data);
        },
        MESSAGE_UPDATE(data: Record<string, any>) {
            syncPinDecoration(data);
        },
        MESSAGE_DELETE(data: { id?: string }) {
            if (typeof data?.id === "string") removePinDecoration(data.id);
        },
        MESSAGE_DELETE_BULK(data: { ids?: string[] }) {
            if (Array.isArray(data?.ids)) {
                for (const id of data.ids) removePinDecoration(String(id));
            }
        },
    },
});
