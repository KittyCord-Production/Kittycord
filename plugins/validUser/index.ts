import { updateMessage } from "@api/MessageUpdater";
import { RestAPI } from "@api/RestAPI";
import { MessageStore, UserStore } from "@api/Stores";
import { getCachedUser } from "@api/Users";
import { Devs } from "@utils/constants";
import definePlugin from "@utils/types";

const MENTION_RE = /<@!?(\d{17,20})>/g;
const userCache = new Map<string, Record<string, any>>();
const missingUsers = new Set<string>();
const inFlight = new Set<string>();
const retryPending = new Set<string>();
const retryCounts = new Map<string, number>();
const waiters = new Map<string, Array<{ channelId: string; messageId: string }>>();
const retryTimers = new Set<number>();
const MAX_RETRIES = 3;
let running = false;

function cacheUser(user: Record<string, any>): void {
    if (!user || typeof user.id !== "string") return;
    missingUsers.delete(user.id);
    if (userCache.size >= 1000) {
        const oldest = userCache.keys().next().value;
        if (oldest !== undefined) userCache.delete(oldest);
    }
    userCache.set(user.id, user);
}

function resolveCachedUser(id: string): Record<string, any> | undefined {
    const cached = userCache.get(id);
    if (cached) return cached;
    const fromStore = UserStore.getUser(id);
    if (fromStore) return fromStore;
    const nativeUser = getCachedUser(id);
    if (nativeUser) {
        return {
            id: nativeUser.id,
            username: nativeUser.username,
            global_name: nativeUser.globalName,
            avatar: nativeUser.avatar,
        };
    }
    return undefined;
}

function addWaiter(userId: string, channelId?: string, messageId?: string): void {
    if (!channelId || !messageId) return;
    const list = waiters.get(userId) ?? [];
    if (!list.some(w => w.channelId === channelId && w.messageId === messageId)) {
        list.push({ channelId, messageId });
        waiters.set(userId, list);
    }
}

function fetchUser(id: string, channelId?: string, messageId?: string): void {
    if (!RestAPI || userCache.has(id) || missingUsers.has(id)) return;
    addWaiter(id, channelId, messageId);
    if (inFlight.has(id) || retryPending.has(id)) return;
    inFlight.add(id);
    RestAPI.get<Record<string, any>>({ url: `/users/${id}` })
        .then(res => {
            if (!running) return;
            retryCounts.delete(id);
            if (res.body && typeof res.body.id === "string") {
                cacheUser(res.body);
                const pending = waiters.get(id);
                if (pending) {
                    for (const w of pending) {
                        const existingMsg = MessageStore.getMessage(w.channelId, w.messageId);
                        const existingMentions = Array.isArray(existingMsg?.mentions) ? [...existingMsg.mentions] : [];
                        if (!existingMentions.some((u: any) => u?.id === id)) {
                            existingMentions.push(res.body);
                            updateMessage(w.channelId, w.messageId, { mentions: existingMentions });
                        }
                    }
                }
            }
            waiters.delete(id);
        })
        .catch((err: any) => {
            if (!running) return;
            if (err?.status === 429) {
                const attempts = (retryCounts.get(id) ?? 0) + 1;
                if (attempts <= MAX_RETRIES) {
                    retryCounts.set(id, attempts);
                    retryPending.add(id);
                    const delayMs = Math.max(300, Math.round(Number(err?.body?.retry_after ?? 1) * 1000));
                    const timer = setTimeout(() => {
                        retryTimers.delete(timer);
                        retryPending.delete(id);
                        if (running) fetchUser(id);
                    }, delayMs);
                    retryTimers.add(timer);
                    return;
                }
            }
            if (err?.status === 404) {
                if (missingUsers.size >= 500) {
                    const oldest = missingUsers.values().next().value;
                    if (oldest !== undefined) missingUsers.delete(oldest);
                }
                missingUsers.add(id);
            }
            retryCounts.delete(id);
            waiters.delete(id);
        })
        .finally(() => inFlight.delete(id));
}

function hydrateMentions(msg: Record<string, any>): boolean {
    if (typeof msg?.content !== "string" || !msg.content.includes("<@")) return false;
    const existing = new Set<string>();
    if (Array.isArray(msg.mentions)) {
        for (const u of msg.mentions) {
            if (typeof u?.id === "string") {
                existing.add(u.id);
                cacheUser(u);
            }
        }
    }
    let changed = false;
    MENTION_RE.lastIndex = 0;
    let m: RegExpExecArray | null;
    while ((m = MENTION_RE.exec(msg.content)) !== null) {
        const id = m[1];
        if (existing.has(id)) continue;
        const cached = resolveCachedUser(id);
        if (cached) {
            if (!Array.isArray(msg.mentions)) msg.mentions = [];
            msg.mentions.push(cached);
            existing.add(id);
            changed = true;
        } else {
            fetchUser(id, typeof msg.channel_id === "string" ? msg.channel_id : undefined, typeof msg.id === "string" ? msg.id : undefined);
        }
    }
    return changed;
}

definePlugin({
    name: "ValidUser",
    description: "Fix mentions for unknown users showing up as '@unknown-user' (hover over a mention to fix it)",
    authors: [Devs.Ven, Devs.Dolfies],
    isVencord: true,
    tags: ["Chat", "Utility"],

    start() {
        running = true;
    },

    stop() {
        running = false;
        for (const t of retryTimers) clearTimeout(t);
        retryTimers.clear();
        userCache.clear();
        missingUsers.clear();
        inFlight.clear();
        retryPending.clear();
        retryCounts.clear();
        waiters.clear();
    },

    gateway: {
        USER_UPDATE(u: Record<string, any>) {
            if (u && typeof u.id === "string") cacheUser(u);
        },
    },

    gatewayBefore: {
        MESSAGE_CREATE(msg: Record<string, any>) {
            if (msg?.author?.id) cacheUser(msg.author);
            if (hydrateMentions(msg)) return msg;
        },
        MESSAGE_UPDATE(msg: Record<string, any>) {
            if (hydrateMentions(msg)) return msg;
        },
    },
});
