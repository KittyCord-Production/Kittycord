import { findGroupChildrenByChildId, NavContextMenuPatchCallback } from "@api/ContextMenu";
import * as DataStore from "@api/DataStore";
import { refreshMemberListDecorators } from "@api/MemberListDecorators";
import { addServerListElement, updateServerListElement } from "@api/ServerList";
import { definePluginSettings } from "@api/Settings";
import { ChannelStore, MessageStore, UserStore } from "@api/Stores";
import { setUiExtensionHidden } from "@api/UI";
import { Devs, EquicordDevs } from "@utils/constants";
import { openModal } from "@utils/modal";
import { openChannel } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const STORE_KEY = "Ghosted_unansweredDms";

interface GhostEntry {
    lastMessageAt: number;
    authorId: string;
    lastMessageId?: string;
    hasQuestion?: boolean;
    isBot?: boolean;
    group?: boolean;
}

let ghostedDms: Record<string, GhostEntry> = {};
const clearedChannels = new Map<string, string>();
let removeIndicator: (() => void) | null = null;
const ghost = "equicord/ghost.svg";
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
            refreshMemberListDecorators();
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
    return u?.username || u?.global_name || String(uid || channelId);
}

function formatMessageDate(ts: number): string {
    const date = new Date(ts);
    const month = String(date.getMonth() + 1).padStart(2, "0");
    const day = String(date.getDate()).padStart(2, "0");
    const year = String(date.getFullYear()).slice(-2);
    return `${month}/${day}/${year}`;
}

function isActive(id: string, info: GhostEntry): boolean {
    if (isExempt(id)) return false;
    if (settings.store.ignoreBots && (info.isBot || UserStore.getUser(info.authorId)?.bot)) return false;
    if (settings.store.ignoreGroupDms && (info.group || Number(ChannelStore.getChannel(id)?.type) === 3)) return false;
    const maxAge = Number(settings.store.maxInactiveTimeMs);
    return !maxAge || Date.now() - info.lastMessageAt <= maxAge;
}

function getActiveGhostedEntries(): [string, GhostEntry][] {
    return Object.entries(ghostedDms)
        .filter(([id, info]) => isActive(id, info))
        .sort((a, b) => b[1].lastMessageAt - a[1].lastMessageAt);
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

function makeContextItem(channelId: string | undefined): Equicord.ContextMenuRow {
    return {
        id: "ec-ghosted-clear",
        label: "unghost",
        onClick: () => {
            if (channelId) clearChannelFromGhost(channelId);
        },
    };
}

const patchDmContextMenu: NavContextMenuPatchCallback = (children, { channelId, userId }) => {
    const group = findGroupChildrenByChildId("close-dm", children);
    group?.push(makeContextItem(channelId || (userId ? findDmChannelForUser(userId) : undefined)));
};

function getTooltipText(entries: [string, GhostEntry][]): string {
    if (entries.length === 0) return "No Ghosted Users";
    if (entries.length <= 5) {
        return entries.map(([cid, info]) => getChannelDisplayName(cid, info.authorId)).join(", ");
    }
    return `${entries.length} Ghosted Users`;
}

function openGhosts() {
    const snapshot = getActiveGhostedEntries();
    function contents() {
        const entries = snapshot.filter(([id, entry]) => ghostedDms[id] === entry);
        const children = entries.map(([id, info]): Equicord.UiNode => {
            const name = getChannelDisplayName(id, info.authorId);
            const group = info.group || Number(ChannelStore.getChannel(id)?.type) === 3;
            return {
                type: "row", align: "center", gap: 10, children: [
                    {
                        type: "row", action: `open:${id}`, align: "center", gap: 12, flexGrow: 1, padding: 8,
                        children: [
                            group ? { type: "icon", icon: "icons/Group.svg", size: 32 }
                                : { type: "avatar", userId: info.authorId, name, size: 40 },
                            { type: "stack", gap: 3, children: [
                                { type: "text", text: name, size: 15, weight: 600 },
                                { type: "text", text: formatMessageDate(info.lastMessageAt), size: 12, color: "muted" },
                            ] },
                        ],
                    },
                    { type: "button", id, action: `clear:${id}`, label: "Clear", size: "small", variant: "secondary" },
                ],
            };
        });
        if (!entries.length) children.push({ type: "text", text: "No ghosts here!" });
        return {
            title: `Ghosted Users (${entries.length})`,
            body: { type: "scroll" as const, maxHeight: 420, gap: 6, children },
            footer: entries.length ? [{ label: "Clear All", action: "all", variant: "primary" as const }] : [],
        };
    }
    const modal = openModal({
        ...contents(), size: "md",
        onAction(action) {
            const [kind, channel] = action.split(":");
            if (kind === "open") {
                if (openChannel?.(channel)) modal.close();
                return;
            }
            if (kind !== "clear" && kind !== "all") return;
            for (const [id, entry] of snapshot) {
                if (ghostedDms[id] !== entry || (kind === "clear" && channel !== id)) continue;
                if (entry.lastMessageId) clearedChannels.set(id, entry.lastMessageId);
                delete ghostedDms[id];
            }
            void DataStore.set(STORE_KEY, ghostedDms);
            refreshGhostedBadge();
            modal.update(contents());
        },
    });
}

function ghostIcon(info: GhostEntry): Equicord.UiNode {
    return { type: "icon", icon: ghost, size: 18, color: info.hasQuestion ? "#ff8000" : "default" };
}

function scanCachedDms(): void {
    const me = UserStore.getCurrentUser();
    if (!me?.id) return;
    let changed = false;
    for (const { channel_id: id, id: messageId, ...entry } of equicord.stores.cachedDmSummaries()) {
        if (BigInt(ghostedDms[id]?.lastMessageId ?? "0") > BigInt(messageId)) continue;
        if (entry.authorId === me.id || clearedChannels.get(id) === messageId) {
            delete ghostedDms[id];
        } else {
            ghostedDms[id] = {
                ...entry,
                lastMessageId: messageId,
                lastMessageAt: Number(BigInt(messageId) >> 22n) + 1420070400000,
            };
        }
        changed = true;
    }
    for (const ch of ChannelStore.getChannels()) {
        const type = Number(ch?.type);
        if (type !== 1 && type !== 3) continue;
        const cid = String(ch.id);
        const recent = MessageStore.getMessages(cid, 1);
        const last = recent[recent.length - 1];
        if (!last || !last.author?.id) continue;
        if (last.id && ghostedDms[cid]?.lastMessageId && BigInt(last.id) < BigInt(ghostedDms[cid].lastMessageId!)) continue;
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
    refreshMemberListDecorators();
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
                icon: ghost,
                label: "Ghosted DMs",
                tooltip: "No Ghosted Users",
                onClick: openGhosts,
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
    contextMenus: {
        "gdm-context": (children, { channelId }) => {
            const group = findGroupChildrenByChildId("leave", children, true);
            group?.unshift(makeContextItem(channelId));
        },
        "user-context": patchDmContextMenu,
        "channel-context": patchDmContextMenu,
    },

    renderMemberListDecorator({ channel, type }) {
        if (type !== "dm" || !settings.store.showDmIcons || !channel?.id) return null;
        const id = String(channel.id);
        const info = ghostedDms[id];
        if (!info || !isActive(id, info)) return null;
        return {
            icon: ghost, size: 18, color: info.hasQuestion ? "#ff8000" : "default",
            tooltip: `Ghosted DM with ${getChannelDisplayName(id, info.authorId)}${info.hasQuestion ? " (asked a question)" : ""}`,
            onClick: openGhosts,
        };
    },

    renderNicknameIcon({ userId }) {
        if (!settings.store.showDmIcons) return null;
        const entry = getActiveGhostedEntries().find(([, info]) => info.authorId === userId);
        return entry && ghostIcon(entry[1]);
    },

    async start() {
        started = true;
        const saved = await DataStore.get<Record<string, GhostEntry>>(STORE_KEY);
        if (!started) return;
        if (saved && typeof saved === "object") ghostedDms = { ...saved };
        scanCachedDms();

        syncIndicator();
        refreshMemberListDecorators();
    },

    stop() {
        started = false;
        removeIndicator?.();
        removeIndicator = null;
        ghostedDms = {};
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
