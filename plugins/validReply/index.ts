import { updateMessage } from "@api/MessageUpdater";
import { RestAPI } from "@api/RestAPI";
import { MessageStore } from "@api/Stores";
import { Devs } from "@utils/constants";
import definePlugin from "@utils/types";

const msgCache = new Map<string, Record<string, any>>();
const deletedReplies = new Set<string>();
const inFlight = new Set<string>();
const waiters = new Map<string, Array<{ channelId: string; messageId: string }>>();
let running = false;

function rememberMessage(msg: Record<string, any>): void {
    if (typeof msg?.channel_id !== "string" || typeof msg?.id !== "string") return;
    const key = `${msg.channel_id}:${msg.id}`;
    deletedReplies.delete(key);
    if (msgCache.size >= 1500) {
        const oldest = msgCache.keys().next().value;
        if (oldest !== undefined) msgCache.delete(oldest);
    }
    msgCache.set(key, msg);
}

function addWaiter(key: string, channelId?: string, messageId?: string): void {
    if (!channelId || !messageId) return;
    const list = waiters.get(key) ?? [];
    if (!list.some(w => w.channelId === channelId && w.messageId === messageId)) {
        list.push({ channelId, messageId });
        waiters.set(key, list);
    }
}

function prefetchReply(channelId: string, messageId: string, parentChannelId?: string, parentMessageId?: string): void {
    const key = `${channelId}:${messageId}`;
    if (msgCache.has(key) || deletedReplies.has(key)) return;
    addWaiter(key, parentChannelId, parentMessageId);
    if (inFlight.has(key)) return;
    inFlight.add(key);
    RestAPI.get<any>({ url: `/channels/${channelId}/messages?limit=1&around=${messageId}` })
        .then(res => {
            if (!running) return;
            const list = Array.isArray(res.body) ? res.body : [];
            const found = list.find((m: any) => m?.id === messageId);
            if (found) {
                rememberMessage(found);
                const pending = waiters.get(key);
                if (pending) {
                    for (const w of pending) {
                        updateMessage(w.channelId, w.messageId, { referenced_message: found });
                    }
                }
            } else {
                if (deletedReplies.size >= 500) {
                    const oldest = deletedReplies.values().next().value;
                    if (oldest !== undefined) deletedReplies.delete(oldest);
                }
                deletedReplies.add(key);
            }
        })
        .catch(() => {})
        .finally(() => {
            inFlight.delete(key);
            waiters.delete(key);
        });
}

function hydrateReply(msg: Record<string, any>): boolean {
    if (!msg?.message_reference?.message_id || msg.referenced_message) return false;
    if (msg.message_reference.type === 1) return false;
    const chId = String(msg.message_reference.channel_id ?? msg.channel_id ?? "");
    const refId = String(msg.message_reference.message_id);
    if (!chId || !refId) return false;
    const key = `${chId}:${refId}`;
    const cached = msgCache.get(key) ?? MessageStore.getMessage(chId, refId);
    if (cached) {
        msg.referenced_message = cached;
        return true;
    }
    prefetchReply(chId, refId, typeof msg.channel_id === "string" ? msg.channel_id : undefined, typeof msg.id === "string" ? msg.id : undefined);
    return false;
}

definePlugin({
    name: "ValidReply",
    description: 'Fixes "Message could not be loaded" upon hovering over the reply',
    authors: [Devs.newwares],
    isVencord: true,
    tags: ["Chat", "Utility"],

    start() {
        running = true;
    },

    stop() {
        running = false;
        msgCache.clear();
        deletedReplies.clear();
        inFlight.clear();
        waiters.clear();
    },

    gateway: {
        MESSAGE_DELETE(data: { channel_id?: string; id?: string }) {
            if (typeof data?.channel_id === "string" && typeof data?.id === "string") {
                const key = `${data.channel_id}:${data.id}`;
                msgCache.delete(key);
                deletedReplies.add(key);
            }
        },
        MESSAGE_DELETE_BULK(data: { channel_id?: string; ids?: string[] }) {
            if (typeof data?.channel_id === "string" && Array.isArray(data?.ids)) {
                for (const id of data.ids) {
                    if (typeof id === "string") {
                        const key = `${data.channel_id}:${id}`;
                        msgCache.delete(key);
                        deletedReplies.add(key);
                    }
                }
            }
        },
    },

    gatewayBefore: {
        MESSAGE_CREATE(msg: Record<string, any>) {
            rememberMessage(msg);
            if (hydrateReply(msg)) return msg;
        },
        MESSAGE_UPDATE(msg: Record<string, any>) {
            if (typeof msg?.channel_id === "string" && typeof msg?.id === "string") {
                const key = `${msg.channel_id}:${msg.id}`;
                const prev = msgCache.get(key);
                if (prev) msgCache.set(key, { ...prev, ...msg });
            }
            if (hydrateReply(msg)) return msg;
        },
    },
});
