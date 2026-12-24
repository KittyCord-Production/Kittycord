import { addChatBarButton, updateChatBarButton } from "@api/ChatButtons";
import { sendBotMessage } from "@api/Commands";
import { dispatchGatewayEvent } from "@api/Gateway";
import { RestAPI } from "@api/RestAPI";
import { definePluginSettings } from "@api/Settings";
import * as Storage from "@api/Storage";
import { ChannelStore, UserStore } from "@api/Stores";
import { copyToClipboard } from "@utils/clipboard";
import { Devs, EquicordDevs } from "@utils/constants";
import { confirmAction, openModal, showAlert } from "@utils/modal";
import { showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";
import { DISCORD_EPOCH } from "../shared/snowflake";

interface ScheduledItem {
    id: string;
    channelId: string;
    content: string;
    sendAt: number;
    createdAt?: number;
    reactions?: ScheduledReaction[];
}

interface ScheduledReaction {
    emoji: { id: string | null; name: string; animated?: boolean; };
    count: number;
}

const STORAGE_KEY = "scheduledQueue";

let running = false;
let timerId: number | null = null;
let isProcessing = false;
let scheduleMode = false;
const phantomMessageMap = new Map<string, { scheduledTime: number; itemId: string; channelId: string; }>();
const pendingRecreations = new Map<string, number>();
const sentTimestamps = new Map<string, number[]>();
const inFlightIds = new Set<string>();
const cleanups: (() => void)[] = [];

function createNonce(): string {
    const ms = BigInt(Date.now()) - DISCORD_EPOCH;
    return String((ms > 0n ? ms : 0n) << 22n);
}

function loadQueue(): ScheduledItem[] {
    const raw = Storage.get<unknown>(STORAGE_KEY, []);
    if (!Array.isArray(raw)) return [];
    return raw.filter(
        (x): x is ScheduledItem =>
            Boolean(x && typeof x.id === "string" && typeof x.channelId === "string" && typeof x.content === "string" && typeof x.sendAt === "number"),
    );
}

function saveQueue(items: ScheduledItem[]): void {
    items.sort((a, b) => a.sendAt - b.sendAt);
    Storage.set(STORAGE_KEY, items as unknown as Equicord.Json);
}

function safeFormatDateTime(ms: number): string {
    const d = new Date(ms);
    if (Number.isNaN(d.getTime())) return String(ms);
    try {
        return d.toLocaleString();
    } catch {
        return d.toISOString();
    }
}

function safeFormatTime(ms: number): string {
    const d = new Date(ms);
    if (Number.isNaN(d.getTime())) return String(ms);
    try {
        return d.toLocaleTimeString();
    } catch {
        return d.toISOString().slice(11, 19);
    }
}

function formatRemaining(sendAt: number): string {
    const timeLeft = sendAt - Date.now();
    if (timeLeft <= 0) return "";
    const mins = Math.floor(timeLeft / 60_000);
    const hrs = Math.floor(mins / 60);
    const days = Math.floor(hrs / 24);
    if (days > 0) return ` (${days}d ${hrs % 24}h remaining)`;
    if (hrs > 0) return ` (${hrs}h ${mins % 60}m remaining)`;
    return ` (${mins}m remaining)`;
}

function getChannelLabel(channelId: string): string {
    const ch = ChannelStore.getChannel(channelId);
    if (!ch) return `#${channelId}`;
    if (ch.type === 1) {
        const recip = Array.isArray(ch.recipients) ? ch.recipients[0] : undefined;
        const user = typeof recip === "string" ? UserStore.getUser(recip) : recip;
        return String(user?.global_name || user?.username || "DM");
    }
    if (ch.type === 3) {
        return String(ch.name || "Group DM");
    }
    if (ch.name) return `#${ch.name}`;
    return `#${channelId}`;
}

function createPhantomMessage(item: ScheduledItem, id?: string): void {
    if (!settings.store.showPhantomMessages) return;
    const me = UserStore.getCurrentUser();
    if (!me) return;
    const message = sendBotMessage(item.channelId, {
        ...(id ? { id } : {}),
        content: item.content,
        flags: 0,
        author: { id: me.id, username: me.username, discriminator: me.discriminator || "0", avatar: me.avatar ?? null, global_name: me.global_name ?? null, bot: false },
        reactions: (item.reactions ?? []).map(r => ({
            emoji: r.emoji,
            count: r.count,
            count_details: { burst: 0, normal: r.count },
            me: true,
            me_burst: false,
            burst_count: 0,
            burst_colors: [],
            burst_me: false,
        })),
    });
    phantomMessageMap.set(String(message.id), { scheduledTime: item.sendAt, itemId: item.id, channelId: item.channelId });
}

function removePhantomMessage(itemId: string): void {
    for (const [id, data] of phantomMessageMap) {
        if (data.itemId !== itemId) continue;
        phantomMessageMap.delete(id);
        clearTimeout(pendingRecreations.get(id));
        pendingRecreations.delete(id);
        const guildId = ChannelStore.getChannel(data.channelId)?.guild_id;
        try {
            dispatchGatewayEvent("MESSAGE_DELETE", { id, channel_id: data.channelId, ...(guildId ? { guild_id: guildId } : {}) });
        } catch {}
    }
}

function cleanupAllPhantomMessages(): void {
    for (const { itemId } of [...phantomMessageMap.values()]) removePhantomMessage(itemId);
}

function recreatePhantomMessages(): void {
    cleanupAllPhantomMessages();
    if (!running) return;
    for (const item of loadQueue()) {
        if (item.sendAt > Date.now()) createPhantomMessage(item);
    }
}

function modifyReaction(messageId: string, emojiPath: string, delta: number): void {
    const phantom = phantomMessageMap.get(messageId);
    if (!phantom) return;
    const queue = loadQueue();
    const item = queue.find(m => m.id === phantom.itemId);
    if (!item) return;
    const raw = decodeURIComponent(emojiPath);
    const sep = raw.lastIndexOf(":");
    const emoji = sep > 0 ? { id: raw.slice(sep + 1), name: raw.slice(0, sep) } : { id: null, name: raw };
    const reactions = item.reactions ?? [];
    const idx = reactions.findIndex(r => r.emoji.name === emoji.name && r.emoji.id === emoji.id);
    if (delta > 0) {
        if (idx >= 0) reactions[idx].count += delta;
        else reactions.push({ emoji, count: 1 });
    } else if (idx >= 0) {
        reactions[idx].count += delta;
        if (reactions[idx].count <= 0) reactions.splice(idx, 1);
    }
    item.reactions = reactions;
    saveQueue(queue);

    clearTimeout(pendingRecreations.get(messageId));
    pendingRecreations.set(messageId, setTimeout(() => {
        pendingRecreations.delete(messageId);
        if (!phantomMessageMap.has(messageId)) return;
        const guildId = ChannelStore.getChannel(phantom.channelId)?.guild_id;
        try {
            dispatchGatewayEvent("MESSAGE_DELETE", { id: messageId, channel_id: phantom.channelId, ...(guildId ? { guild_id: guildId } : {}) });
        } catch {
            return;
        }
        setTimeout(() => {
            if (phantomMessageMap.has(messageId)) createPhantomMessage(item, messageId);
        }, 50);
    }, 300));
}

async function addReactionsToMessage(channelId: string, messageId: string, reactions: ScheduledReaction[]): Promise<void> {
    for (const reaction of reactions) {
        const emojiStr = reaction.emoji.id
            ? `${reaction.emoji.name}:${reaction.emoji.id}`
            : encodeURIComponent(reaction.emoji.name);

        for (let attempt = 0; attempt < 5; attempt++) {
            try {
                await RestAPI.put({ url: `/channels/${channelId}/messages/${messageId}/reactions/${emojiStr}/@me` });
                break;
            } catch (e) {
                const err = e as { status?: number; body?: { retry_after?: number; }; };
                if (err.status === 429 || err.body?.retry_after) {
                    await new Promise(r => setTimeout(r, (err.body?.retry_after ?? 1) * 1000 + 100));
                } else if (err.status === 404) {
                    await new Promise(r => setTimeout(r, 1000 * (attempt + 1)));
                } else {
                    break;
                }
            }
        }
        await new Promise(r => setTimeout(r, 350));
    }
}

function scheduleMessage(channelId: string, content: string, sendAt: number): { ok: boolean; error?: string; item?: ScheduledItem; } {
    const maxPerMin = Math.max(1, Number(settings.store.maxMessagesPerMinute) || 3);
    const minuteStart = Math.floor(sendAt / 60_000) * 60_000;
    const queue = loadQueue();
    const bucketCount = queue.filter(
        m => m.channelId === channelId && m.sendAt >= minuteStart && m.sendAt < minuteStart + 60_000,
    ).length;
    if (bucketCount >= maxPerMin) {
        return { ok: false, error: `Maximum of ${maxPerMin} messages per channel per minute reached.` };
    }

    const item: ScheduledItem = {
        id: `${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 6)}`,
        channelId,
        content: content.trim(),
        sendAt,
        createdAt: Date.now(),
    };
    queue.push(item);
    saveQueue(queue);
    createPhantomMessage(item);
    return { ok: true, item };
}

async function sendItem(item: ScheduledItem): Promise<boolean> {
    try {
        const { body } = await RestAPI.post({
            url: `/channels/${item.channelId}/messages`,
            body: { content: item.content, nonce: createNonce() },
        });
        removePhantomMessage(item.id);
        if (item.reactions?.length && body?.id) void addReactionsToMessage(item.channelId, String(body.id), item.reactions);
        if (settings.store.showNotifications) {
            showToast?.(
                `Scheduled message sent to ${getChannelLabel(item.channelId)}: ${item.content.slice(0, 60)}`,
                "success",
            );
        }
        return true;
    } catch {
        if (settings.store.showNotifications) {
            showToast?.(`Failed to send scheduled message to ${getChannelLabel(item.channelId)}`, "danger");
        }
        return false;
    }
}

async function checkDueMessages(): Promise<void> {
    if (!running || isProcessing) return;
    isProcessing = true;
    try {
        const now = Date.now();
        const queue = loadQueue();
        if (queue.length === 0) return;

        const maxPerMin = Math.max(1, Number(settings.store.maxMessagesPerMinute) || 3);
        const plannedPerChannel = new Map<string, number>();
        const due: ScheduledItem[] = [];

        for (const item of queue) {
            if (item.sendAt > now || inFlightIds.has(item.id)) continue;
            const recentCount = (sentTimestamps.get(item.channelId) ?? []).filter(t => now - t < 60_000).length;
            const planned = plannedPerChannel.get(item.channelId) ?? 0;
            if (recentCount + planned >= maxPerMin) continue;
            plannedPerChannel.set(item.channelId, planned + 1);
            due.push(item);
        }

        for (const item of due) {
            if (!running) break;
            if (inFlightIds.has(item.id)) continue;
            inFlightIds.add(item.id);
            let sent = false;
            try {
                sent = await sendItem(item);
            } finally {
                inFlightIds.delete(item.id);
            }
            if (sent) {
                const sentAt = Date.now();
                const recent = (sentTimestamps.get(item.channelId) ?? []).filter(t => sentAt - t < 60_000);
                recent.push(sentAt);
                sentTimestamps.set(item.channelId, recent);
                saveQueue(loadQueue().filter(m => m.id !== item.id));
            }
        }
    } finally {
        isProcessing = false;
    }
}

function restartScheduler(): void {
    if (timerId !== null) {
        clearInterval(timerId);
        timerId = null;
    }
    if (!running) return;
    const sec = Math.max(5, Number(settings.store.checkIntervalSeconds) || 10);
    timerId = setInterval(() => { void checkDueMessages(); }, sec * 1000);
}

function openViewScheduledModal(): void {
    const queue = loadQueue();
    if (!queue.length) {
        showAlert(
            "Scheduled Messages",
            "No scheduled messages pending.",
        );
        return;
    }
    const lines = queue.map(item =>
        `• [${item.id}] ${getChannelLabel(item.channelId)} @ ${safeFormatDateTime(item.sendAt)}${formatRemaining(item.sendAt)}\n  ${item.content.slice(0, 120)}`,
    );
    confirmAction({
        title: `Scheduled Messages (${queue.length})`,
        body: lines.join("\n\n"),
        confirmText: "Clear All",
        onConfirm() {
            cleanupAllPhantomMessages();
            saveQueue([]);
            showToast?.("Cleared all scheduled messages.", "info");
        },
    });
}

function updateChatButton() {
    updateChatBarButton("scheduled-messages-toggle", {
        active: scheduleMode,
        color: scheduleMode ? "brand" : "default",
        tooltip: scheduleMode
            ? "Schedule Mode ON (click to disable, right-click for list)"
            : "Schedule Mode OFF (click to enable, right-click for list)",
    });
}

function parseScheduleTime(spec: string): number | null {
    const trimmed = spec.trim();
    // Compound or single relative delay: 30s, 10m, 1h30m, 2d
    const compoundRe = /^(?:(\d+(?:\.\d+)?)d)?(?:(\d+(?:\.\d+)?)h)?(?:(\d+(?:\.\d+)?)m)?(?:(\d+(?:\.\d+)?)s)?$/i;
    const rel = trimmed.match(compoundRe);
    if (rel && (rel[1] || rel[2] || rel[3] || rel[4])) {
        const ms = (Number(rel[1] || 0) * 86_400_000)
            + (Number(rel[2] || 0) * 3_600_000)
            + (Number(rel[3] || 0) * 60_000)
            + (Number(rel[4] || 0) * 1_000);
        if (Number.isFinite(ms) && ms > 0) return Date.now() + Math.round(ms);
    }

    // Time of day HH:MM (today, or tomorrow if already passed)
    const hhmm = trimmed.match(/^(\d{1,2}):(\d{2})$/);
    if (hhmm) {
        const h = Number(hhmm[1]);
        const m = Number(hhmm[2]);
        if (h >= 0 && h <= 23 && m >= 0 && m <= 59) {
            const target = new Date();
            target.setHours(h, m, 0, 0);
            if (target.getTime() <= Date.now()) target.setDate(target.getDate() + 1);
            return target.getTime();
        }
    }

    // ISO timestamp
    const parsed = Date.parse(trimmed);
    if (Number.isFinite(parsed) && parsed > Date.now()) return parsed;

    return null;
}

function openScheduleModal(channelId: string, content: string): void {
    let type = "delay";
    let delay = "5";
    let time = "";
    let scheduled = false;
    const keepText = () => {
        if (scheduled) return;
        copyToClipboard?.(content);
        showToast?.("Not scheduled, the message was copied to your clipboard.", "info");
    };
    const buildBody = (): Equicord.UiNode => ({
        type: "stack",
        gap: 8,
        children: [
            { type: "text", text: `Scheduling for: ${getChannelLabel(channelId)}` },
            {
                type: "select",
                id: "schedule-type",
                value: type,
                options: [
                    { label: "Delay", value: "delay" },
                    { label: "Specific Time", value: "time" },
                ],
                action: "type",
            },
            type === "delay"
                ? { type: "input", id: "schedule-delay", value: delay, placeholder: "Minutes", action: "delay" }
                : { type: "input", id: "schedule-time", value: time, placeholder: "HH:MM", action: "time" },
        ],
    });
    const modal = openModal({
        title: "Schedule Message",
        size: "sm",
        body: buildBody(),
        footer: [
            { id: "schedule-cancel", label: "Cancel", variant: "secondary", action: "cancel" },
            { id: "schedule-save", label: "Schedule", variant: "primary", action: "schedule" },
        ],
        onAction(action, value) {
            if (action === "cancel") {
                modal.close();
                return;
            }
            if (action === "schedule") {
                const sendAt = parseScheduleTime(type === "delay" ? `${delay}m` : time);
                if (!sendAt) {
                    showToast?.("Enter a valid time.", "warning");
                    return;
                }
                const res = scheduleMessage(channelId, content, sendAt);
                if (!res.ok) {
                    showToast?.(res.error || "Could not schedule message.", "danger");
                    return;
                }
                scheduled = true;
                modal.close();
                if (settings.store.showNotifications) showToast?.(`Message scheduled for ${safeFormatTime(sendAt)}.`, "success");
                return;
            }
            if (action === "type") type = value ?? "delay";
            if (action === "delay") delay = value ?? "";
            if (action === "time") time = value ?? "";
            modal.update({ body: buildBody() });
        },
        onClose: keepText,
    });
    if (!modal.native) keepText();
}

const settings = definePluginSettings({
    maxMessagesPerMinute: {
        type: OptionType.SLIDER,
        description: "Max scheduled messages per channel that can fire in the same minute.",
        markers: [1, 2, 3, 4, 5],
        stickToMarkers: true,
        default: 3,
    },
    checkIntervalSeconds: {
        type: OptionType.SLIDER,
        description: "How often to check for messages to send (seconds).",
        markers: [5, 10, 15, 30, 60],
        stickToMarkers: true,
        default: 10,
        onChange: () => restartScheduler(),
    },
    showNotifications: {
        type: OptionType.BOOLEAN,
        description: "Show toast notifications when messages are sent.",
        default: true,
    },
    showPhantomMessages: {
        type: OptionType.BOOLEAN,
        description: "Show scheduled messages as phantom messages in chat.",
        default: true,
        onChange: () => recreatePhantomMessages(),
    },
});

definePlugin({
    name: "ScheduledMessages",
    description: "Schedule messages to be sent at a specific time or after a delay.",
    authors: [EquicordDevs.mmeta, Devs.prism],
    tags: ["Chat", "Utility"],
    settings,

    toolboxActions: {
        "View Scheduled Messages": openViewScheduledModal,
    },

    start() {
        running = true;
        cleanups.push(
            addChatBarButton("scheduled-messages-toggle", {
                chat: "main",
                icon: "icons/Calendar.svg",
                label: "Schedule Message",
                tooltip: scheduleMode
                    ? "Schedule Mode ON (click to disable, right-click for list)"
                    : "Schedule Mode OFF (click to enable, right-click for list)",
                active: scheduleMode,
                color: scheduleMode ? "brand" : "default",
                onClick() {
                    scheduleMode = !scheduleMode;
                    updateChatButton();
                    showToast?.(
                        scheduleMode
                            ? "Schedule Mode ON: send a message to schedule it."
                            : "Schedule Mode OFF.",
                        "info",
                    );
                },
                onContextMenu: openViewScheduledModal,
            }),
        );
        recreatePhantomMessages();
        void checkDueMessages();
        restartScheduler();
    },

    stop() {
        running = false;
        if (timerId !== null) {
            clearInterval(timerId);
            timerId = null;
        }
        scheduleMode = false;
        sentTimestamps.clear();
        inFlightIds.clear();
        cleanupAllPhantomMessages();
        while (cleanups.length) cleanups.pop()?.();
    },

    renderMessageAccessory({ messageId }) {
        const data = phantomMessageMap.get(messageId);
        if (!data) return null;
        return {
            type: "row",
            gap: 6,
            align: "center",
            children: [
                { type: "icon", icon: "icons/Timer.svg", size: 14, color: "muted" },
                { type: "text", text: `Scheduled for ${safeFormatDateTime(data.scheduledTime)}${formatRemaining(data.scheduledTime)}`, color: "muted", size: 12 },
            ],
        };
    },

    onBeforeRestRequest(req) {
        if (req.method !== "PUT" && req.method !== "DELETE") return;
        const m = req.url.match(/\/channels\/\d+\/messages\/(\d+)\/reactions\/([^/]+)\/@me/);
        if (!m || !phantomMessageMap.has(m[1])) return;
        modifyReaction(m[1], m[2], req.method === "PUT" ? 1 : -1);
        return { cancel: true };
    },

    onBeforeMessageSend(channelId, message) {
        if (!scheduleMode) return;
        const content = message.content?.trim();
        if (!content || content.startsWith("/")) return;
        scheduleMode = false;
        updateChatButton();

        openScheduleModal(channelId, content);
        return { cancel: true };
    },
});
