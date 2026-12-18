import { addContextMenuItem } from "@api/ContextMenu";
import * as DataStore from "@api/DataStore";
import { addNicknameIcon } from "@api/NicknameIcons";
import { addServerListElement, updateServerListElement } from "@api/ServerList";
import { definePluginSettings } from "@api/Settings";
import { ChannelStore, MessageStore, UserStore } from "@api/Stores";
import { setUiExtensionHidden } from "@api/UI";
import { copyToClipboard } from "@utils/clipboard";
import { Devs, EquicordDevs } from "@utils/constants";
import { confirmAction } from "@utils/modal";
import { showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const STORE_KEY = "Ghosted_unansweredDms";

interface GhostEntry {
    lastMessageAt: number;
    authorId: string;
    lastMessageId?: string;
    hasQuestion?: boolean;
    isBot?: boolean;
}

let ghostedDms: Record<string, GhostEntry> = {};
const clearedChannels = new Map<string, string>();
let removeIndicator: (() => void) | null = null;
const menuCleanups: (() => void)[] = [];
const dmIconCleanups: (() => void)[] = [];
let started = false;

const settings = definePluginSettings({
    showIndicator: {
        type: OptionType.BOOLEAN,
        description: "Show the ghost counter at the top of the server list",
        default: true,
        restartNeeded: false,
        onChange() {
            syncIndicator();
        },
    },
    showDmIcons: {
        type: OptionType.BOOLEAN,
        description: "Show ghost icons next to individual DMs",
        default: true,
        restartNeeded: false,
        onChange() {
            syncDmIcons();
        },
    },
    ignoreGroupDms: {
        type: OptionType.BOOLEAN,
        description: "Exclude all group dms from ghosting",
        default: false,
        onChange() {
            refreshGhostedBadge();
        },
    },
    exemptedChannels: {
        type: OptionType.STRING,
        description: "Comma-separated list of channel IDs to exempt from ghosting (right-click a DM channel to copy its ID)",
        default: "",
        restartNeeded: false,
        onChange() {
            refreshGhostedBadge();
        },
    },
    ignoreBots: {
        type: OptionType.BOOLEAN,
        description: "Ignore DMs from bots",
        default: true,
        restartNeeded: false,
        onChange() {
            refreshGhostedBadge();
        },
    },
    maxInactiveTimeMs: {
        type: OptionType.SELECT,
        description: "Only ghost DMs active within this timeframe",
        options: [
            { label: "No limit", value: 0, default: true },
            { label: "1 hour", value: 60 * 60 * 1000 },
            { label: "1 day", value: 24 * 60 * 60 * 1000 },
            { label: "1 week", value: 7 * 24 * 60 * 60 * 1000 },
            { label: "1 month", value: 30 * 24 * 60 * 60 * 1000 },
        ],
        restartNeeded: false,
        onChange() {
            refreshGhostedBadge();
        },
    },
});

function isExempt(channelId: string): boolean {
    const raw = String(settings.store.exemptedChannels || "");
    if (!raw.trim()) return false;
    return raw.split(",").map(s => s.trim()).filter(Boolean).includes(channelId);
}

function getChannelDisplayName(channelId: string, authorId?: string): string {
    const ch = ChannelStore.getChannel(channelId);
    if (ch && Number(ch.type) === 3) {
        return ch.name || "Unnamed Group";
    }
    const uid = authorId || (Array.isArray(ch?.recipients) ? (typeof ch.recipients[0] === "string" ? ch.recipients[0] : ch.recipients[0]?.id) : "");
    const u = uid ? UserStore.getUser(String(uid)) : undefined;
    return u?.global_name || u?.username || String(uid || channelId);
}

function formatMessageDate(ts: number): string {
    const date = new Date(ts);
    const month = String(date.getMonth() + 1).padStart(2, "0");
    const day = String(date.getDate()).padStart(2, "0");
    const year = String(date.getFullYear()).slice(-2);
    return `${month}/${day}/${year}`;
}

function getActiveGhostedEntries(): [string, GhostEntry][] {
    const maxMs = Number(settings.store.maxInactiveTimeMs ?? 0);
    const now = Date.now();
    return Object.entries(ghostedDms)
        .filter(([cid, info]) => {
            if (isExempt(cid)) return false;
            if (settings.store.ignoreBots && (info.isBot || UserStore.getUser(info.authorId)?.bot)) return false;
            if (settings.store.ignoreGroupDms && Number(ChannelStore.getChannel(cid)?.type) === 3) return false;
            if (maxMs > 0 && now - info.lastMessageAt > maxMs) return false;
            const clearedAt = clearedChannels.get(cid);
            if (clearedAt !== undefined && (!info.lastMessageId || clearedAt === info.lastMessageId)) return false;
            return true;
        })
        .sort((a, b) => b[1].lastMessageAt - a[1].lastMessageAt);
}

function formatGhostedLines(entries: [string, GhostEntry][]): string[] {
    return entries.map(([cid, info]) => {
        const name = getChannelDisplayName(cid, info.authorId);
        const dateStr = formatMessageDate(info.lastMessageAt);
        const qMark = info.hasQuestion ? " [?]" : "";
        return `${name}${qMark} (${dateStr}) — https://discord.com/channels/@me/${cid}`;
    });
}

function clearChannelFromGhost(channelId: string): boolean {
    const entry = ghostedDms[channelId];
    if (!entry) return false;
    if (entry.lastMessageId) clearedChannels.set(channelId, entry.lastMessageId);
    delete ghostedDms[channelId];
    void DataStore.set(STORE_KEY, ghostedDms);
    refreshGhostedBadge();
    return true;
}

function findDmChannelForUser(userId: string): string | undefined {
    for (const [cid, info] of Object.entries(ghostedDms)) {
        if (info.authorId === userId && Number(ChannelStore.getChannel(cid)?.type) !== 3) return cid;
    }
    for (const ch of ChannelStore.getChannels()) {
        if (Number(ch?.type) !== 1 || !Array.isArray(ch?.recipients)) continue;
        if (ch.recipients.some((r: any) => (typeof r === "string" ? r : r?.id) === userId)) {
            return String(ch.id);
        }
    }
    return undefined;
}

function getTooltipText(entries: [string, GhostEntry][]): string {
    if (entries.length === 0) return "No Ghosted Users";
    if (entries.length <= 5) {
        return entries.map(([cid, info]) => getChannelDisplayName(cid, info.authorId)).join(", ");
    }
    return `${entries.length} Ghosted Users`;
}

function syncDmIcons(): void {
    while (dmIconCleanups.length) dmIconCleanups.pop()?.();
    if (!started || !settings.store.showDmIcons) return;
    const entries = getActiveGhostedEntries();
    const seenUsers = new Set<string>();
    for (const [cid, info] of entries) {
        if (!info.authorId || seenUsers.has(info.authorId)) continue;
        seenUsers.add(info.authorId);
        const name = getChannelDisplayName(cid, info.authorId);
        dmIconCleanups.push(
            addNicknameIcon(
                `ghosted-dm-${cid}`,
                {
                    icon: "icons/ChatMarkUnread.svg",
                    tooltip: info.hasQuestion
                        ? `Ghosted DM with ${name} (asked a question)`
                        : `Ghosted DM with ${name}`,
                    color: info.hasQuestion ? "danger" : "default",
                    iconOnly: true,
                    onClick() {
                        confirmAction({
                            title: `Ghosted — ${name}`,
                            body: `Unanswered DM from ${name} (${formatMessageDate(info.lastMessageAt)}).\nhttps://discord.com/channels/@me/${cid}`,
                            confirmText: "Unghost",
                            onConfirm() {
                                clearChannelFromGhost(cid);
                                showToast?.(`Unghosted ${name}`, "success");
                            },
                        });
                    },
                },
                info.authorId,
            ),
        );
    }
}

function scanCachedDms(): void {
    const me = UserStore.getCurrentUser();
    if (!me?.id) return;
    let changed = false;
    for (const ch of ChannelStore.getChannels()) {
        const type = Number(ch?.type);
        if (type !== 1 && type !== 3) continue;
        const cid = String(ch.id);
        const recent = MessageStore.getMessages(cid, 1);
        const last = recent[recent.length - 1];
        if (!last || !last.author?.id) continue;
        const authorId = String(last.author.id);
        if (authorId === me.id) {
            if (ghostedDms[cid]) {
                delete ghostedDms[cid];
                changed = true;
            }
            continue;
        }
        const messageId = last.id ? String(last.id) : undefined;
        const clearedAt = clearedChannels.get(cid);
        if (clearedAt !== undefined && (!messageId || clearedAt === messageId)) continue;
        if (!ghostedDms[cid] || ghostedDms[cid].lastMessageId !== messageId) {
            const ts = last.timestamp ? Date.parse(String(last.timestamp)) : NaN;
            ghostedDms[cid] = {
                lastMessageAt: Number.isFinite(ts) ? ts : Date.now(),
                authorId,
                lastMessageId: messageId,
                hasQuestion: typeof last.content === "string" && last.content.includes("?"),
                isBot: Boolean(last.author?.bot),
            };
            changed = true;
        }
    }
    if (changed) void DataStore.set(STORE_KEY, ghostedDms);
}

function refreshGhostedBadge(): void {
    syncDmIcons();
    if (!removeIndicator) return;
    const entries = getActiveGhostedEntries();
    const count = entries.length;
    updateServerListElement("ghosted-counter", {
        tooltip: getTooltipText(entries),
        badge: count,
    });
    setUiExtensionHidden("server_list", "ghosted-counter", count === 0);
}

function syncIndicator(): void {
    if (!started) return;
    if (settings.store.showIndicator) {
        if (!removeIndicator) {
            removeIndicator = addServerListElement("ghosted-counter", {
                icon: "icons/ChatMarkUnread.svg",
                label: "Ghosted DMs",
                tooltip: "No Ghosted Users",
                onClick() {
                    const entries = getActiveGhostedEntries();
                    if (!entries.length) {
                        showToast?.("Ghosted: no ghosts here!", "success");
                        return;
                    }
                    const lines = formatGhostedLines(entries);
                    copyToClipboard?.(`https://discord.com/channels/@me/${entries[0][0]}`);
                    confirmAction({
                        title: `Ghosted Users (${entries.length})`,
                        body: `${lines.join("\n")}\n\nCopied link to first unanswered DM.`,
                        confirmText: "Clear All",
                        onConfirm() {
                            for (const [cid, info] of entries) {
                                if (info.lastMessageId) clearedChannels.set(cid, info.lastMessageId);
                                delete ghostedDms[cid];
                            }
                            void DataStore.set(STORE_KEY, ghostedDms);
                            refreshGhostedBadge();
                            showToast?.("Ghosted: cleared all ghosted DMs", "success");
                        },
                    });
                },
            });
        }
        refreshGhostedBadge();
    } else if (removeIndicator) {
        removeIndicator();
        removeIndicator = null;
    }
}

definePlugin({
    name: "Ghosted",
    description: "A cute ghost will appear if you don't answer their DMs",
    tags: ["Chat", "Utility"],
    authors: [EquicordDevs.vei, Devs.sadan, EquicordDevs.justjxke, Devs.iamme],
    settings,

    async start() {
        started = true;
        const saved = await DataStore.get<Record<string, GhostEntry>>(STORE_KEY);
        if (!started) return;
        if (saved && typeof saved === "object") ghostedDms = { ...saved };
        scanCachedDms();

        const unghostHandler = (event: Equicord.UiClickEvent) => {
            const channelId = event.channelId || (event.userId ? findDmChannelForUser(event.userId) : undefined);
            if (!channelId) {
                showToast?.("Ghosted: no DM channel in context", "info");
                return;
            }
            if (clearChannelFromGhost(channelId)) {
                showToast?.(`Unghosted ${getChannelDisplayName(channelId)}`, "success");
            } else {
                showToast?.("This DM is not currently ghosted.", "info");
            }
        };

        menuCleanups.push(
            addContextMenuItem("gdm-context", {
                icon: "icons/ChatCheck.svg",
                id: "ec-ghosted-clear",
                label: "Unghost",
                onClick: unghostHandler,
            }),
            addContextMenuItem("user-context", {
                icon: "icons/ChatCheck.svg",
                id: "ec-ghosted-clear",
                label: "Unghost",
                onClick: unghostHandler,
            }),
        );
        syncIndicator();
    },

    stop() {
        started = false;
        removeIndicator?.();
        removeIndicator = null;
        while (menuCleanups.length) menuCleanups.pop()?.();
        while (dmIconCleanups.length) dmIconCleanups.pop()?.();
        clearedChannels.clear();
    },

    onBeforeMessageSend(channelId: string, message: Equicord.OutgoingMessage) {
        if (!channelId) return;
        clearedChannels.delete(channelId);
        if (ghostedDms[channelId]) {
            delete ghostedDms[channelId];
            void DataStore.set(STORE_KEY, ghostedDms);
            refreshGhostedBadge();
        }
    },

    gateway: {
        READY() {
            scanCachedDms();
            refreshGhostedBadge();
        },
        MESSAGE_CREATE(data: Record<string, any>) {
            if (!data?.channel_id || data.guild_id) return;
            const channelId = String(data.channel_id);
            const me = UserStore.getCurrentUser();
            const authorId = String(data?.author?.id ?? "");
            if (!authorId) return;

            if (me?.id && authorId === me.id) {
                clearedChannels.delete(channelId);
                if (ghostedDms[channelId]) {
                    delete ghostedDms[channelId];
                    void DataStore.set(STORE_KEY, ghostedDms);
                    refreshGhostedBadge();
                }
                return;
            }

            const messageId = data.id ? String(data.id) : undefined;
            const clearedAt = clearedChannels.get(channelId);
            if (clearedAt !== undefined && messageId && clearedAt !== messageId) {
                clearedChannels.delete(channelId);
            } else if (clearedAt !== undefined && (!messageId || clearedAt === messageId)) {
                return;
            }

            if (isExempt(channelId)) return;
            if (settings.store.ignoreBots && data?.author?.bot) return;
            const ch = ChannelStore.getChannel(channelId);
            if (settings.store.ignoreGroupDms && Number(ch?.type) === 3) return;

            const ts = data.timestamp ? Date.parse(String(data.timestamp)) : NaN;
            ghostedDms[channelId] = {
                lastMessageAt: Number.isFinite(ts) ? ts : Date.now(),
                authorId,
                lastMessageId: messageId,
                hasQuestion: typeof data.content === "string" && data.content.includes("?"),
                isBot: Boolean(data?.author?.bot),
            };
            void DataStore.set(STORE_KEY, ghostedDms);
            refreshGhostedBadge();
        },
    },
});
