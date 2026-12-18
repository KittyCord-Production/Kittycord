import { addContextMenuItem, updateContextMenuItem } from "@api/ContextMenu";
import { pickJson, saveJson } from "@api/Files";
import { addHeaderBarButton } from "@api/HeaderBar";
import { updateMessage } from "@api/MessageUpdater";
import { showNotification } from "@api/Notifications";
import { RestAPI } from "@api/RestAPI";
import { definePluginSettings } from "@api/Settings";
import * as Storage from "@api/Storage";
import { ChannelStore, GuildStore, MessageStore, SelectedChannelStore, UserStore } from "@api/Stores";
import { copyToClipboard } from "@utils/clipboard";
import { Devs, EquicordDevs } from "@utils/constants";
import { confirmAction, openModal } from "@utils/modal";
import { showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const LOGS_KEY = "loggedMessages";
const EPHEMERAL = 64;

const BLOCKED_EXTS = new Set([
    "com", "exe", "dll", "ocx", "ps1", "ps1xml", "ps2", "ps2xml", "psc1", "psc2",
    "msh", "msh1", "msh2", "mshxml", "msh1xml", "msh2xml", "js", "jse", "vbs", "vb",
    "vbe", "cmd", "bat", "hta", "inf", "reg", "pif", "scr", "cpl", "scf", "msc", "pol",
    "hlp", "chm", "ws", "wsf", "wsc", "wsh", "jar", "z", "bz2", "cab", "tar", "ace",
    "msi", "msp", "mst", "msu", "ppkg", "bak", "tmp", "ost", "pst", "pkg", "iso", "img",
    "vhd", "vhdx", "application", "lock", "lck", "sln", "cs", "csproj", "resx", "config",
    "resources", "pdb", "manifest", "doc", "dot", "wbk", "xls", "xlt", "xlm", "xla",
    "ppt", "pot", "pps", "ade", "adp", "mdb", "cdb", "mda", "mdn", "mdt", "mdf", "mde",
    "ldb", "wps", "xlsb", "xlam", "xll", "xlw", "ppam",
]);

type LoggedAttachment = {
    filename: string;
    url?: string;
    contentType?: string;
    size?: number;
};

type LoggedEntry = {
    id: string;
    channelId: string;
    guildId?: string;
    authorId?: string;
    author: string;
    content: string;
    kind: "deleted" | "edited";
    ghostPing?: boolean;
    attachments?: LoggedAttachment[];
    hasEmbeds?: boolean;
    at: number;
};

interface CachedMsg {
    channelId: string;
    guildId?: string;
    authorId?: string;
    author: string;
    bot: boolean;
    webhookId?: string;
    flags: number;
    content: string;
    mentionsMe: boolean;
    attachments: LoggedAttachment[];
    hasEmbeds: boolean;
}

const recentCache = new Map<string, CachedMsg>();
const loggedDeletedIds = new Set<string>();
const cleanups: (() => void)[] = [];
let running = false;
let didClearOnStartup = false;
let currentChannelId: string | null = null;

function getActiveChannelId(): string | null {
    return SelectedChannelStore.getChannelId() || currentChannelId;
}

function parseIdSet(raw: string): Set<string> {
    const out = new Set<string>();
    for (const part of String(raw || "").split(",")) {
        const s = part.trim();
        if (s) out.add(s);
    }
    return out;
}

function toggleListId(listType: "blacklistedIds" | "whitelistedIds", id: string): "added" | "removed" {
    const opposite = listType === "blacklistedIds" ? "whitelistedIds" : "blacklistedIds";
    const items = [...parseIdSet(settings.store[listType])];
    const oppItems = [...parseIdSet(settings.store[opposite])];

    const idx = items.indexOf(id);
    if (idx !== -1) {
        items.splice(idx, 1);
        settings.store[listType] = items.join(",");
        return "removed";
    }

    const oppIdx = oppItems.indexOf(id);
    if (oppIdx !== -1) {
        oppItems.splice(oppIdx, 1);
        settings.store[opposite] = oppItems.join(",");
    }
    items.push(id);
    settings.store[listType] = items.join(",");
    return "added";
}

function listLabel(listType: "blacklistedIds" | "whitelistedIds", idType: "User" | "Server" | "Channel", id: string | undefined): string {
    const list = listType === "blacklistedIds" ? "Blacklist" : "Whitelist";
    if (!id) return `${list} ${idType}`;
    if (parseIdSet(settings.store[listType === "blacklistedIds" ? "whitelistedIds" : "blacklistedIds"]).has(id)) return `Move ${idType} to ${list}`;
    return parseIdSet(settings.store[listType]).has(id) ? `Remove ${idType} From ${list}` : `${list} ${idType}`;
}

function getLogs(): LoggedEntry[] {
    const arr = Storage.get<LoggedEntry[]>(LOGS_KEY, []);
    return Array.isArray(arr) ? arr : [];
}

function saveLogs(logs: LoggedEntry[]): void {
    const limit = Number(settings.store.messageLimit) || 0;
    let next = logs;

    const cleanupMins = Number(settings.store.timeBasedCleanupMinutes) || 0;
    if (cleanupMins > 0) {
        const cutoff = Date.now() - cleanupMins * 60_000;
        const activeCh = getActiveChannelId();
        next = next.filter(e =>
            !e.guildId
            || (settings.store.preserveCurrentChannel && activeCh && e.channelId === activeCh)
            || e.at >= cutoff,
        );
    }

    if (limit > 0 && next.length > limit) {
        next = next.slice(-limit);
    }
    Storage.set(LOGS_KEY, next as unknown as Equicord.Json);
}

function filterAllowedAttachments(attachments: LoggedAttachment[]): LoggedAttachment[] {
    if (!settings.store.saveImages || !attachments.length) return [];
    const maxBytes = Math.max(0, Number(settings.store.attachmentSizeLimitInMegabytes) || 0) * 1024 * 1024;
    const allowedExts = new Set(
        String(settings.store.attachmentFileExtensions || "")
            .split(",")
            .map(s => s.trim().toLowerCase())
            .filter(ext => ext && !BLOCKED_EXTS.has(ext)),
    );
    return attachments.filter(att => {
        if (maxBytes > 0 && typeof att.size === "number" && att.size > maxBytes) return false;
        const dot = att.filename.lastIndexOf(".");
        const ext = dot >= 0 ? att.filename.slice(dot + 1).toLowerCase() : "";
        return ext !== "" && allowedExts.has(ext);
    });
}

function extractCachedFromRaw(data: Record<string, any>): CachedMsg {
    const rawAttachments: Record<string, any>[] = Array.isArray(data.attachments) ? data.attachments : [];
    const attachments: LoggedAttachment[] = rawAttachments.map(a => ({
        filename: String(a?.filename ?? ""),
        url: typeof a?.url === "string" ? a.url : undefined,
        contentType: typeof a?.content_type === "string" ? a.content_type : undefined,
        size: typeof a?.size === "number" ? a.size : undefined,
    }));
    return {
        channelId: String(data.channel_id ?? ""),
        guildId: typeof data.guild_id === "string" ? data.guild_id : undefined,
        authorId: typeof data.author?.id === "string" ? data.author.id : undefined,
        author: String(data.author?.username ?? data.author?.id ?? "unknown"),
        bot: Boolean(data.author?.bot),
        webhookId: typeof data.webhook_id === "string" ? data.webhook_id : undefined,
        flags: Number(data.flags) || 0,
        content: String(data.content ?? ""),
        mentionsMe: doesMentionMe(data),
        attachments,
        hasEmbeds: Array.isArray(data.embeds) && data.embeds.length > 0,
    };
}

function removePermanentLog(messageId: string): number {
    const logs = getLogs();
    const next = logs.filter(e => e.id !== messageId);
    const removed = logs.length - next.length;
    if (removed > 0) saveLogs(next);
    recentCache.delete(messageId);
    return removed;
}

function appendLog(entry: LoggedEntry): void {
    if (!settings.store.saveMessages) return;
    const logs = getLogs();
    logs.push(entry);
    saveLogs(logs);
}

function doesMentionMe(data: Record<string, any>): boolean {
    const myId = UserStore.getCurrentUser()?.id;
    if (!myId) return false;
    if (data?.author?.id === myId) return false;
    if (data?.mention_everyone) return true;
    if (Array.isArray(data?.mentions) && data.mentions.some((u: any) => String(u?.id ?? u) === myId)) {
        return true;
    }
    const content = typeof data?.content === "string" ? data.content : "";
    return content.includes(`<@${myId}>`) || content.includes(`<@!${myId}>`);
}

function shouldIgnore(msg: CachedMsg, isGhostPing: boolean): boolean {
    if ((msg.flags & EPHEMERAL) === EPHEMERAL) return true;

    const myId = UserStore.getCurrentUser()?.id;
    if (settings.store.ignoreSelf && myId && msg.authorId === myId) return true;

    const ch = ChannelStore.getChannel(msg.channelId);
    const guildId = msg.guildId ?? (typeof ch?.guild_id === "string" ? ch.guild_id : undefined);
    const isDM = ch?.type === 1 || ch?.type === 3 || guildId === undefined;
    if (settings.store.alwaysLogDirectMessages && isDM && !parseIdSet(settings.store.blacklistedIds).has(msg.authorId ?? "")) {
        return false;
    }

    const whitelisted = parseIdSet(settings.store.whitelistedIds);
    const blacklisted = parseIdSet(settings.store.blacklistedIds);

    const isAuthorW = Boolean(msg.authorId && whitelisted.has(msg.authorId));
    const isAuthorB = Boolean(msg.authorId && blacklisted.has(msg.authorId));
    const isChannelW = whitelisted.has(msg.channelId);
    const isChannelB = blacklisted.has(msg.channelId);
    const isGuildW = Boolean(guildId && whitelisted.has(guildId));
    const isGuildB = Boolean(guildId && blacklisted.has(guildId));

    if (settings.store.ignoreBots && msg.bot && !isAuthorW) return true;
    if (settings.store.ignoreWebhooks && msg.webhookId && !isAuthorW) return true;
    if (isGhostPing) return false;

    if (isAuthorW) return false;
    if (isAuthorB) return true;
    if (isChannelW) return false;
    if (isChannelB) return true;
    const activeCh = getActiveChannelId();
    if (settings.store.alwaysLogCurrentChannel && activeCh && msg.channelId === activeCh) {
        return false;
    }
    if (isGuildW) return false;
    if (isGuildB) return true;

    if (!settings.store.cacheMessagesFromServers && guildId != null && !isGuildW) {
        return true;
    }

    return false;
}

const VALID_QUERY_KEYS = new Set([
    "server", "guild", "channel", "in", "user", "from", "message", "has",
    "before", "after", "around", "near", "during", "status",
]);
const LINK_RE = /[-a-zA-Z0-9@:%._+~#=]{1,256}\.[a-zA-Z0-9()]{1,6}\b([-a-zA-Z0-9()@:%_+.~#?&//=]*)/;

function matchesQueryToken(key: string, value: string, entry: LoggedEntry): boolean {
    const lowerVal = value.toLowerCase();
    switch (key) {
        case "in":
        case "channel": {
            const ch = entry.channelId ? ChannelStore.getChannel(entry.channelId) : undefined;
            return entry.channelId === value || Boolean(ch?.name?.toLowerCase().includes(lowerVal));
        }
        case "message":
            return entry.id === value;
        case "from":
        case "user":
            return entry.authorId === value || entry.author.toLowerCase().includes(lowerVal);
        case "guild":
        case "server": {
            const guildId = entry.guildId ?? (entry.channelId ? ChannelStore.getChannel(entry.channelId)?.guild_id : undefined);
            if (!guildId) return false;
            const guild = GuildStore.getGuild(guildId);
            return guildId === value || Boolean(guild?.name?.toLowerCase().includes(lowerVal));
        }
        case "status":
            if (lowerVal === "ghost" || lowerVal === "ghostping") return Boolean(entry.ghostPing);
            return entry.kind === lowerVal;
        case "before": {
            const ts = Date.parse(value);
            return Number.isFinite(ts) && entry.at < ts;
        }
        case "after": {
            const ts = Date.parse(value);
            return Number.isFinite(ts) && entry.at > ts;
        }
        case "around":
        case "near":
        case "during": {
            const ts = Date.parse(value);
            return Number.isFinite(ts) && Math.abs(entry.at - ts) < 86_400_000;
        }
        case "has": {
            const atts = entry.attachments ?? [];
            switch (lowerVal) {
                case "attachment": return atts.length > 0;
                case "image": return atts.some(a => a.contentType?.startsWith("image"));
                case "video": return atts.some(a => a.contentType?.startsWith("video"));
                case "embed": return Boolean(entry.hasEmbeds);
                case "link": return LINK_RE.test(entry.content);
                default: return false;
            }
        }
        default:
            return false;
    }
}

function filterLogsByQuery(logs: LoggedEntry[], rawQuery: string): LoggedEntry[] {
    const trimmed = rawQuery.trim();
    if (!trimmed) return logs;
    const queries: { key: string; value: string; negate: boolean }[] = [];
    const freeTerms: string[] = [];

    for (const part of trimmed.split(/\s+/)) {
        if (!part) continue;
        const negate = part.startsWith("!");
        const clean = negate ? part.slice(1) : part;
        const colon = clean.indexOf(":");
        if (colon > 0 && colon < clean.length - 1) {
            const key = clean.slice(0, colon).toLowerCase();
            const value = clean.slice(colon + 1);
            if (VALID_QUERY_KEYS.has(key)) {
                queries.push({ key, value, negate });
                continue;
            }
        }
        freeTerms.push(part.toLowerCase());
    }

    const freeText = freeTerms.join(" ");
    return logs.filter(entry => {
        for (const q of queries) {
            const matched = matchesQueryToken(q.key, q.value, entry);
            if (q.negate ? matched : !matched) return false;
        }
        if (freeText && !entry.content.toLowerCase().includes(freeText) && !entry.author.toLowerCase().includes(freeText)) {
            return false;
        }
        return true;
    });
}

type LogTab = "Deleted" | "Edited" | "Ghost Pinged";

function formatTimestamp(ms: number): string {
    const d = new Date(ms);
    if (!Number.isFinite(d.getTime())) return "";
    const hh = String(d.getHours()).padStart(2, "0");
    const mm = String(d.getMinutes()).padStart(2, "0");
    const now = new Date();
    const sameDay = d.getFullYear() === now.getFullYear()
        && d.getMonth() === now.getMonth()
        && d.getDate() === now.getDate();
    if (sameDay) return `${hh}:${mm}`;
    const mo = String(d.getMonth() + 1).padStart(2, "0");
    const dy = String(d.getDate()).padStart(2, "0");
    return `${mo}/${dy}/${d.getFullYear()} ${hh}:${mm}`;
}

function formatWhereFrom(entry: LoggedEntry): string {
    const ch = entry.channelId ? ChannelStore.getChannel(entry.channelId) : undefined;
    const guildId = entry.guildId ?? (typeof ch?.guild_id === "string" ? ch.guild_id : undefined);
    const guild = guildId ? GuildStore.getGuild(guildId) : undefined;
    if (ch?.type === 1) return `From ${entry.author}'s DMs`;
    if (ch?.type === 3 && ch?.name) return `From ${ch.name} Group DM`;
    if (ch?.name && guild?.name) return `From ${ch.name} in ${guild.name}`;
    if (ch?.name) return `From #${ch.name}`;
    if (guild?.name) return `From ${guild.name}`;
    return entry.channelId ? `From <#${entry.channelId}>` : "";
}

function isGroupStart(curr: LoggedEntry, prev: LoggedEntry | undefined): boolean {
    if (!prev) return true;
    if (curr.id === prev.id) return true;
    if ((curr.authorId || curr.author) !== (prev.authorId || prev.author)) return true;
    return Math.abs(curr.at - prev.at) >= 5 * 60_000;
}

function openLogsModal(filterOrQuery?: string | { channelId?: string; userId?: string; guildId?: string }): void {
    let initialQuery = "";
    if (typeof filterOrQuery === "string") {
        initialQuery = filterOrQuery;
    } else if (filterOrQuery) {
        const parts: string[] = [];
        if (filterOrQuery.guildId) parts.push(`server:${filterOrQuery.guildId}`);
        if (filterOrQuery.channelId) parts.push(`channel:${filterOrQuery.channelId}`);
        if (filterOrQuery.userId) parts.push(`user:${filterOrQuery.userId}`);
        initialQuery = parts.join(" ");
    }

    let currentTab: LogTab = "Deleted";
    let query = initialQuery;
    let sortNewest = Boolean(settings.store.sortNewest);
    let numDisplayed = Math.max(Number(settings.store.messagesToDisplayAtOnceInLogs) || 100, 1);

    const getVisibleForState = () => {
        const all = getLogs();
        const queried = filterLogsByQuery(all, query);
        const tabFiltered = queried.filter(e => {
            if (currentTab === "Ghost Pinged") return Boolean(e.ghostPing);
            if (currentTab === "Edited") return e.kind === "edited";
            return e.kind === "deleted" && !e.ghostPing;
        });
        const ordered = sortNewest ? [...tabFiltered].reverse() : tabFiltered;
        return {
            allCount: all.length,
            totalMatching: queried.length,
            statusTotal: ordered.length,
            visible: ordered.slice(0, numDisplayed),
        };
    };

    const buildView = () => {
        const { allCount, totalMatching, statusTotal, visible } = getVisibleForState();
        const listChildren: Equicord.UiNode[] = [];

        if (allCount === 0 || (totalMatching === 0 && !query.trim())) {
            listChildren.push({
                type: "stack",
                gap: 10,
                align: "center",
                paddingY: 40,
                children: [
                    { type: "text", text: "Empty eh", size: 16, weight: 600, color: "text" },
                    { type: "button", id: "mle-empty-import", label: "Import Logs", variant: "primary", action: "import-logs" },
                ],
            });
        } else if (visible.length === 0) {
            const suggestions: Record<LogTab, [string, string]> = {
                "Deleted": ["Edited", "Ghost Pinged"],
                "Edited": ["Ghost Pinged", "Deleted"],
                "Ghost Pinged": ["Deleted", "Edited"],
            };
            const [nextTab, lastTab] = suggestions[currentTab];
            listChildren.push({
                type: "stack",
                gap: 6,
                align: "center",
                paddingY: 40,
                children: [
                    { type: "text", text: `No results in ${currentTab}.`, size: 15, weight: 600, color: "text" },
                    { type: "text", text: `Maybe try ${nextTab} or ${lastTab}`, size: 14, color: "muted" },
                ],
            });
        } else {
            for (let i = 0; i < visible.length; i++) {
                const entry = visible[i];
                const groupStart = isGroupStart(entry, visible[i - 1]);
                const where = settings.store.ShowWhereMessageIsFrom ? formatWhereFrom(entry) : "";
                const isDeleted = entry.kind === "deleted" || Boolean(entry.ghostPing);
                const contentNodes: Equicord.UiNode[] = [];

                if (entry.kind === "edited" && entry.content.includes(" -> ")) {
                    const idx = entry.content.indexOf(" -> ");
                    const before = entry.content.slice(0, idx);
                    const after = entry.content.slice(idx + 4);
                    if (before) {
                        contentNodes.push({ type: "text", text: before, size: 13, color: "muted" });
                    }
                    contentNodes.push({ type: "text", text: after || "(empty)", size: 14, color: "text" });
                } else {
                    contentNodes.push({
                        type: "text",
                        text: entry.content || (entry.attachments?.length ? `[${entry.attachments.length} attachment(s)]` : "(empty)"),
                        size: 14,
                        color: isDeleted ? "danger" : "text",
                    });
                }

                if (where) {
                    contentNodes.push({
                        type: "text",
                        text: where,
                        size: 13,
                        color: "text",
                    });
                }

                if (groupStart) {
                    listChildren.push({
                        type: "row",
                        align: "start",
                        gap: 12,
                        paddingX: 8,
                        paddingY: 6,
                        radius: 6,
                        hover: true,
                        children: [
                            { type: "avatar", userId: entry.authorId, name: entry.author, size: 40 },
                            {
                                type: "stack",
                                gap: 3,
                                flexGrow: 1,
                                children: [
                                    {
                                        type: "row",
                                        gap: 8,
                                        align: "center",
                                        children: [
                                            { type: "text", text: entry.author, size: 15, weight: 600, color: isDeleted ? "#f26c6c" : "text" },
                                            { type: "text", text: formatTimestamp(entry.at), size: 12, color: "muted" },
                                        ],
                                    },
                                    ...contentNodes,
                                ],
                            },
                        ],
                    });
                } else {
                    listChildren.push({
                        type: "row",
                        align: "start",
                        gap: 12,
                        paddingX: 8,
                        paddingY: 2,
                        radius: 6,
                        hover: true,
                        children: [
                            { type: "stack", width: 40, flexShrink: 0, children: [] },
                            {
                                type: "stack",
                                gap: 3,
                                flexGrow: 1,
                                children: contentNodes,
                            },
                        ],
                    });
                }
            }

            if (visible.length < statusTotal) {
                listChildren.push({
                    type: "row",
                    justify: "center",
                    paddingY: 8,
                    children: [
                        { type: "button", id: "mle-load-more", label: "Load More", variant: "secondary", size: "small", action: "load-more" },
                    ],
                });
            }
        }

        const body: Equicord.UiNode = {
            type: "stack",
            gap: 12,
            children: [
                {
                    type: "tabs",
                    active: currentTab,
                    action: "tab",
                    items: [
                        { id: "Deleted", label: "Deleted" },
                        { id: "Edited", label: "Edited" },
                        { id: "Ghost Pinged", label: "Ghost Pinged" },
                    ],
                },
                {
                    type: "input",
                    id: "mle-filter-input",
                    value: query,
                    placeholder: "Filter Messages",
                    action: "filter",
                },
                {
                    type: "scroll",
                    id: "mle-messages-scroll",
                    height: 340,
                    gap: 4,
                    paddingY: 4,
                    children: listChildren,
                },
            ],
        };

        const footer: Equicord.CustomModalFooterButton[] = [
            {
                id: "mle-sort",
                label: `Sort ${sortNewest ? "Oldest First" : "Newest First"}`,
                variant: "secondary",
                action: "toggle-sort",
            },
            {
                id: "mle-clear-visible",
                label: "Clear Visible Logs",
                variant: "danger_secondary",
                disabled: visible.length === 0,
                action: "clear-visible",
            },
            {
                id: "mle-clear-all",
                label: "Clear All Logs",
                variant: "danger",
                disabled: allCount === 0,
                action: "clear-all",
            },
        ];

        return { body, footer };
    };

    const initial = buildView();
    const modal = openModal({
        title: "",
        size: "lg",
        body: initial.body,
        footer: initial.footer,
        onAction(action, value) {
            if (action.startsWith("tab:")) {
                const next = action.slice(4) as LogTab;
                if (next === "Deleted" || next === "Edited" || next === "Ghost Pinged") {
                    currentTab = next;
                    numDisplayed = Math.max(Number(settings.store.messagesToDisplayAtOnceInLogs) || 100, 1);
                    modal.update(buildView());
                }
                return;
            }
            if (action === "filter") {
                query = String(value ?? "");
                modal.update(buildView());
                return;
            }
            if (action === "toggle-sort") {
                sortNewest = !sortNewest;
                settings.store.sortNewest = sortNewest;
                modal.update(buildView());
                return;
            }
            if (action === "load-more") {
                numDisplayed += Math.max(Number(settings.store.messagesToDisplayAtOnceInLogs) || 100, 1);
                modal.update(buildView());
                return;
            }
            if (action === "import-logs") {
                void handleImportLogs().then(() => modal.update(buildView()));
                return;
            }
            if (action === "clear-visible") {
                const { visible } = getVisibleForState();
                if (!visible.length) return;
                const ids = new Set(visible.map(e => `${e.id}:${e.kind}:${e.at}`));
                const next = getLogs().filter(e => !ids.has(`${e.id}:${e.kind}:${e.at}`));
                saveLogs(next);
                showToast?.(`Cleared ${visible.length} visible log(s).`, "success");
                modal.update(buildView());
                return;
            }
            if (action === "clear-all") {
                Storage.set(LOGS_KEY, []);
                recentCache.clear();
                loggedDeletedIds.clear();
                showToast?.("Cleared all message logs.", "success");
                modal.update(buildView());
            }
        },
    });
}

async function handleImportLogs(): Promise<void> {
    try {
        const raw = await pickJson();
        if (!raw) return;
        const parsed = JSON.parse(raw);
        const incoming: any[] = Array.isArray(parsed)
            ? parsed
            : Array.isArray(parsed?.messages)
                ? parsed.messages
                : [];
        if (!incoming.length) {
            showToast?.("No log entries found in selected JSON file.", "warning");
            return;
        }
        const existing = getLogs();
        const existingKeys = new Set(existing.map(e => `${e.id}:${e.kind}:${e.at}`));
        let imported = 0;
        for (const item of incoming) {
            const msg = item?.message ?? item;
            const id = String(msg?.id ?? item?.message_id ?? "");
            if (!id) continue;
            const entry: LoggedEntry = {
                id,
                channelId: String(msg?.channelId ?? msg?.channel_id ?? ""),
                guildId: msg?.guildId ?? msg?.guild_id,
                authorId: msg?.authorId ?? msg?.author?.id,
                author: typeof msg?.author === "string" ? msg.author : String(msg?.author?.username ?? "unknown"),
                content: String(msg?.content ?? ""),
                kind: msg?.kind === "edited" || item?.status === "EDITED" ? "edited" : "deleted",
                at: typeof msg?.at === "number" ? msg.at : Date.now(),
            };
            const key = `${entry.id}:${entry.kind}:${entry.at}`;
            if (!existingKeys.has(key)) {
                existing.push(entry);
                existingKeys.add(key);
                imported++;
            }
        }
        saveLogs(existing);
        showToast?.(`Imported ${imported} message log(s).`, "success");
    } catch {
        showToast?.("Failed to import logs: invalid JSON file.", "danger");
    }
}

async function handleExportLogs(): Promise<void> {
    const logs = getLogs();
    const payload = JSON.stringify(logs, null, 2);
    try {
        const saved = await saveJson("message-logger-logs.json", payload);
        if (saved) {
            showToast?.(`Exported ${logs.length} log(s) to JSON file.`, "success");
            return;
        }
    } catch {
        // Fallback to clipboard below
    }
    copyToClipboard?.(payload);
    showToast?.(`Copied ${logs.length} log(s) to clipboard.`, "info");
}

const settings = definePluginSettings({
    saveMessages: {
        default: true,
        type: OptionType.BOOLEAN,
        description: "Whether to save the deleted and edited messages.",
    },
    saveImages: {
        type: OptionType.BOOLEAN,
        description: "Save deleted attachments.",
        default: false,
    },
    sortNewest: {
        default: true,
        type: OptionType.BOOLEAN,
        description: "Sort logs by newest.",
    },
    cacheMessagesFromServers: {
        default: false,
        type: OptionType.BOOLEAN,
        description:
            "Usually message logger only logs from whitelisted ids and dms, enabling this would mean it would log messages from all servers as well. Note that this may cause the cache to exceed its limit, resulting in some messages being missed. If you are in a lot of servers, this may significantly increase the chances of messages being logged, which can result in a large message record and the inclusion of irrelevant messages.",
    },
    ignoreBots: {
        type: OptionType.BOOLEAN,
        description: "Whether to ignore messages by bots",
        default: false,
    },
    ignoreWebhooks: {
        type: OptionType.BOOLEAN,
        description: "Whether to ignore messages by webhooks",
        default: false,
    },
    ignoreSelf: {
        type: OptionType.BOOLEAN,
        description: "Whether to ignore messages by yourself",
        default: false,
    },
    ignoreMutedGuilds: {
        default: false,
        type: OptionType.BOOLEAN,
        description: "Messages in muted guilds will not be logged. Whitelisted users/channels in muted guilds will still be logged.",
    },
    ignoreMutedCategories: {
        default: false,
        type: OptionType.BOOLEAN,
        description: "Messages in channels belonging to muted categories will not be logged. Whitelisted users/channels in muted guilds will still be logged.",
    },
    ignoreMutedChannels: {
        default: false,
        type: OptionType.BOOLEAN,
        description: "Messages in muted channels will not be logged. Whitelisted users/channels in muted guilds will still be logged.",
    },
    alwaysLogDirectMessages: {
        default: true,
        type: OptionType.BOOLEAN,
        description: "Always log DMs",
    },
    alwaysLogCurrentChannel: {
        default: true,
        type: OptionType.BOOLEAN,
        description: "Always log current selected channel. Blacklisted channels/users will still be ignored.",
    },
    permanentlyRemoveLogByDefault: {
        default: false,
        type: OptionType.BOOLEAN,
        description: "Kittycord's base MessageLogger remove log button wiil delete logs permanently",
    },
    hideMessageFromMessageLoggers: {
        default: false,
        type: OptionType.BOOLEAN,
        description: "When enabled, a context menu button will be added to messages to allow you to delete messages without them being logged by other loggers. Might not be safe, use at your own risk.",
        onChange() {
            if (!running) return;
            updateContextMenuItem("message", "message-logger", {
                children: buildSubmenu(["user", "channel"], true),
            });
        },
    },
    ShowLogsButton: {
        default: true,
        type: OptionType.BOOLEAN,
        description: "Toggle to whenever show the toolbox or not",
        restartNeeded: true,
    },
    ShowWhereMessageIsFrom: {
        default: false,
        type: OptionType.BOOLEAN,
        description: "Show message channel/author name and server name",
    },
    messagesToDisplayAtOnceInLogs: {
        default: 100,
        type: OptionType.NUMBER,
        description: "Number of messages to display at once in logs & number of messages to load when loading more messages in logs.",
    },
    hideMessageFromMessageLoggersDeletedMessage: {
        default: "redacted eh",
        type: OptionType.STRING,
        description: "The message content to replace the message with when using the hide message from message loggers feature.",
    },
    messageLimit: {
        default: 200,
        type: OptionType.NUMBER,
        description: "Maximum number of messages to save. Older messages are deleted when the limit is reached. 0 means there is no limit",
    },
    attachmentSizeLimitInMegabytes: {
        default: 12,
        type: OptionType.NUMBER,
        description: "Maximum size of an attachment in megabytes to save. Attachments larger than this size will not be saved.",
    },
    attachmentFileExtensions: {
        default: "png,jpg,jpeg,gif,webp,mp4,webm,mp3,ogg,wav",
        type: OptionType.STRING,
        description: "Comma separated list of file extensions to save. Attachments with file extensions not in this list will not be saved.",
        onChange(value: string) {
            if (!value) return;
            const exts = value.split(",").map(ext => ext.trim().toLowerCase()).filter(Boolean);
            const invalid = exts.filter(ext => BLOCKED_EXTS.has(ext));
            if (invalid.length > 0) {
                const cleaned = exts.filter(ext => !BLOCKED_EXTS.has(ext)).join(",");
                settings.store.attachmentFileExtensions = cleaned;
                showToast?.(`Rejected blocked extensions: ${invalid.join(", ")}`, "warning");
            }
        },
    },
    cacheLimit: {
        default: 1000,
        type: OptionType.NUMBER,
        description: "Maximum number of messages to store in the cache. Older messages are deleted when the limit is reached. This helps reduce memory usage and improve performance. 0 means there is no limit",
    },
    timeBasedCleanupMinutes: {
        default: 0,
        type: OptionType.NUMBER,
        description: "Automatically remove messages from servers that are older than this many minutes. Set to 0 to disable time-based cleanup.",
    },
    preserveCurrentChannel: {
        default: true,
        type: OptionType.BOOLEAN,
        description: "When enabled, messages in your currently selected channel are not affected by time-based cleanup.",
    },
    whitelistedIds: {
        default: "",
        type: OptionType.STRING,
        description: "Server, channel, or user IDs to always show in message log.",
    },
    blacklistedIds: {
        default: "",
        type: OptionType.STRING,
        description: "Server, channel, or user IDs to never show in message log.",
    },
    imageCacheDir: {
        type: OptionType.COMPONENT,
        description: "Select saved images directory",
        render(): Equicord.UiNode {
            return { type: "text", text: "Image cache stored in Kittycord data directory.", size: 12, color: "muted" };
        },
    },
    logsDir: {
        type: OptionType.COMPONENT,
        description: "Select logs directory",
        render(): Equicord.UiNode {
            return { type: "text", text: "Message logs stored in Kittycord plugin storage.", size: 12, color: "muted" };
        },
    },
    importLogs: {
        type: OptionType.COMPONENT,
        description: "Import Logs From File",
        render(): Equicord.UiNode {
            return { type: "button", id: "mle-import", label: "Import Logs", icon: "icons/Upload.svg", variant: "secondary", action: "import" };
        },
        onAction(action: string) {
            if (action === "import") void handleImportLogs();
        },
    },
    exportLogs: {
        type: OptionType.COMPONENT,
        description: "Export Logs From IndexedDB",
        render(): Equicord.UiNode {
            return { type: "button", id: "mle-export", label: "Export Logs", icon: "icons/Download.svg", variant: "secondary", action: "export" };
        },
        onAction(action: string) {
            if (action === "export") void handleExportLogs();
        },
    },
    clearLogsOnRestart: {
        type: OptionType.BOOLEAN,
        description: "Clear logs when Discord restarts.",
        default: false,
        restartNeeded: true,
    },
    openLogs: {
        type: OptionType.COMPONENT,
        description: "Open Logs",
        render(): Equicord.UiNode {
            return { type: "button", id: "mle-open", label: `Open Logs (${getLogs().length})`, icon: "icons/PaperClock.svg", variant: "primary", action: "open" };
        },
        onAction(action: string) {
            if (action === "open") openLogsModal();
        },
    },
    openImageCacheFolder: {
        type: OptionType.COMPONENT,
        description: "Opens the image cache directory",
        render(): Equicord.UiNode {
            return { type: "button", id: "mle-img-dir", label: "Open Image Cache Folder", icon: "icons/Folder.svg", variant: "secondary", action: "open-img-dir" };
        },
        onAction(action: string) {
            if (action === "open-img-dir") showToast?.("Image cache is managed in the Kittycord data directory.", "info");
        },
    },
    clearLogs: {
        type: OptionType.COMPONENT,
        description: "Clear Logs",
        render(): Equicord.UiNode {
            return { type: "button", id: "mle-clear", label: "Clear Logs", icon: "icons/Trash.svg", variant: "danger", action: "clear" };
        },
        onAction(action: string) {
            if (action === "clear") {
                confirmAction({
                    title: "Clear Message Logs",
                    body: `Are you sure you want to permanently clear all ${getLogs().length} logged message(s)?`,
                    confirmText: "Clear Logs",
                    onConfirm() {
                        Storage.set(LOGS_KEY, []);
                        recentCache.clear();
                        loggedDeletedIds.clear();
                        showToast?.("Cleared MessageLoggerEnhanced logs.", "success");
                    },
                });
            }
        },
    },
});

function handleDeleteId(id: string, channelId?: string): void {
    if (loggedDeletedIds.has(id)) return;
    let prev = recentCache.get(id);
    if (!prev && channelId) {
        const fromStore = MessageStore.getMessage(channelId, id);
        if (fromStore) prev = extractCachedFromRaw(fromStore);
    }
    if (!prev) return;
    if (shouldIgnore(prev, prev.mentionsMe)) return;
    loggedDeletedIds.add(id);
    if (loggedDeletedIds.size > 4000) {
        const oldest = loggedDeletedIds.values().next().value;
        if (oldest !== undefined) loggedDeletedIds.delete(oldest);
    }

    const savedAttachments = filterAllowedAttachments(prev.attachments);
    appendLog({
        id,
        channelId: prev.channelId,
        guildId: prev.guildId,
        authorId: prev.authorId,
        author: prev.author,
        content: prev.content,
        kind: "deleted",
        ...(prev.mentionsMe ? { ghostPing: true } : {}),
        ...(savedAttachments.length ? { attachments: savedAttachments } : {}),
        ...(prev.hasEmbeds ? { hasEmbeds: true } : {}),
        at: Date.now(),
    });

    if (prev.mentionsMe) {
        showNotification({
            title: "Ghost Ping Detected",
            body: `${prev.author} deleted a message mentioning you: ${prev.content || "(empty)"}`,
        });
    }
}

function buildSubmenu(scopes: readonly ("server" | "channel" | "user")[], includeMessageActions = false, context?: Equicord.ContextMenuContext): Equicord.ContextMenuChildItem[] {
    const items: Equicord.ContextMenuChildItem[] = [
        {
            id: "mle-open-logs",
            label: "Open Logs",
            onClick() {
                openLogsModal("");
            },
        },
    ];
    if (scopes.includes("user")) {
        items.push({
            id: "mle-open-user-logs",
            label: "Open Logs For User",
            requires: "user",
            onClick(event) {
                openLogsModal(event.userId ? `user:${event.userId}` : "");
            },
        });
    }
    if (scopes.includes("server")) {
        items.push({
            id: "mle-open-server-logs",
            label: "Open Logs For Server",
            requires: "guild",
            onClick(event) {
                openLogsModal(event.guildId ? `server:${event.guildId}` : "");
            },
        });
    }
    if (scopes.includes("channel")) {
        items.push({
            id: "mle-open-channel-logs",
            label: "Open Logs For Channel",
            requires: "channel",
            onClick(event) {
                openLogsModal(event.channelId ? `channel:${event.channelId}` : "");
            },
        });
    }

    items.push({ type: "separator" });

    if (scopes.includes("user")) {
        items.push(
            {
                id: "mle-blacklist-user",
                label: listLabel("blacklistedIds", "User", context?.userId),
                requires: "user",
                onClick(event) {
                    if (!event.userId) return;
                    const res = toggleListId("blacklistedIds", event.userId);
                    showToast?.(`User ${res === "added" ? "added to" : "removed from"} MessageLogger blacklist.`, "info");
                },
            },
            {
                id: "mle-whitelist-user",
                label: listLabel("whitelistedIds", "User", context?.userId),
                requires: "user",
                onClick(event) {
                    if (!event.userId) return;
                    const res = toggleListId("whitelistedIds", event.userId);
                    showToast?.(`User ${res === "added" ? "added to" : "removed from"} MessageLogger whitelist.`, "info");
                },
            },
        );
    }
    if (scopes.includes("server")) {
        items.push(
            {
                id: "mle-blacklist-server",
                label: listLabel("blacklistedIds", "Server", context?.guildId),
                requires: "guild",
                onClick(event) {
                    if (!event.guildId) return;
                    const res = toggleListId("blacklistedIds", event.guildId);
                    showToast?.(`Server ${res === "added" ? "added to" : "removed from"} MessageLogger blacklist.`, "info");
                },
            },
            {
                id: "mle-whitelist-server",
                label: listLabel("whitelistedIds", "Server", context?.guildId),
                requires: "guild",
                onClick(event) {
                    if (!event.guildId) return;
                    const res = toggleListId("whitelistedIds", event.guildId);
                    showToast?.(`Server ${res === "added" ? "added to" : "removed from"} MessageLogger whitelist.`, "info");
                },
            },
        );
    }
    if (scopes.includes("channel")) {
        items.push(
            {
                id: "mle-blacklist-channel",
                label: listLabel("blacklistedIds", "Channel", context?.channelId),
                requires: "channel",
                onClick(event) {
                    if (!event.channelId) return;
                    const res = toggleListId("blacklistedIds", event.channelId);
                    showToast?.(`Channel ${res === "added" ? "added to" : "removed from"} MessageLogger blacklist.`, "info");
                },
            },
            {
                id: "mle-whitelist-channel",
                label: listLabel("whitelistedIds", "Channel", context?.channelId),
                requires: "channel",
                onClick(event) {
                    if (!event.channelId) return;
                    const res = toggleListId("whitelistedIds", event.channelId);
                    showToast?.(`Channel ${res === "added" ? "added to" : "removed from"} MessageLogger whitelist.`, "info");
                },
            },
        );
    }

    if (includeMessageActions) {
        items.push(
            { type: "separator" },
            {
                id: "mle-remove-message",
                label: "Remove Message (Permanent)",
                danger: true,
                requires: "message-deleted",
                onClick(event) {
                    if (!event.messageId) return;
                    const mid = String(event.messageId);
                    const loggedEntry = getLogs().find(e => e.id === mid);
                    const cid = event.channelId ? String(event.channelId) : loggedEntry?.channelId;
                    const removed = removePermanentLog(mid);
                    loggedDeletedIds.delete(mid);
                    if (cid) {
                        updateMessage(cid, mid, {
                            __equicordHidden: true,
                            __equicordClearMessageLogger: true,
                        });
                    }
                    showToast?.(
                        removed > 0 ? `Permanently removed ${removed} log entry(ies).` : "Removed message from chat.",
                        removed > 0 ? "success" : "info",
                    );
                },
            },
        );
        const msg = context?.channelId && context.messageId ? MessageStore.getMessage(context.channelId, context.messageId) : undefined;
        const ownLiveMessage = !context?.messageId || (!loggedDeletedIds.has(context.messageId) && (!msg || msg.author?.id === UserStore.getCurrentUser()?.id));
        if (settings.store.hideMessageFromMessageLoggers && ownLiveMessage) {
            items.push({
                id: "mle-hide-from-loggers",
                label: "Delete Message (Hide From Message Loggers)",
                danger: true,
                requires: "message",
                async onClick(event) {
                    if (!event.channelId || !event.messageId) return;
                    const myId = UserStore.getCurrentUser()?.id;
                    const existing = MessageStore.getMessage(event.channelId, event.messageId);
                    if (myId && existing?.author?.id && existing.author.id !== myId) {
                        showToast?.("You can only hide your own messages from message loggers.", "warning");
                        return;
                    }
                    try {
                        await RestAPI.del({ url: `/channels/${event.channelId}/messages/${event.messageId}` });
                        await RestAPI.post({
                            url: `/channels/${event.channelId}/messages`,
                            body: {
                                content: settings.store.hideMessageFromMessageLoggersDeletedMessage || "redacted eh",
                                tts: false,
                                nonce: event.messageId,
                            },
                        });
                        showToast?.("Deleted and replaced message via nonce.", "success");
                    } catch {
                        showToast?.("Failed to hide message from message loggers.", "danger");
                    }
                },
            });
        }
    }
    return items;
}

definePlugin({
    name: "MessageLoggerEnhanced",
    description: "Improves MessageLogger with edited message history, ghost ping detection and more",
    tags: ["Chat", "Servers"],
    authors: [Devs.Aria, EquicordDevs.keircn],
    settings,

    start() {
        running = true;
        if (settings.store.clearLogsOnRestart && !didClearOnStartup) {
            Storage.set(LOGS_KEY, []);
            didClearOnStartup = true;
        }

        if (settings.store.ShowLogsButton) {
            cleanups.push(
                addHeaderBarButton("mle-logs", {
                    icon: "icons/PaperClock.svg",
                    label: "Message Logs",
                    tooltip: "Open Message Logs",
                    onClick(event) {
                        const logs = getLogs();
                        const hasChannelLogs = Boolean(event.channelId && logs.some(e => e.channelId === event.channelId));
                        openLogsModal(hasChannelLogs && event.channelId ? { channelId: event.channelId } : undefined);
                    },
                }),
            );
        }

        cleanups.push(
            addContextMenuItem("channel-context", {
                id: "message-logger",
                label: "Message Logger",
                separatorBefore: true,
                children: buildSubmenu(["server", "channel"]),
                render: context => ({ children: buildSubmenu(["server", "channel"], false, context) }),
            }),
            addContextMenuItem("guild-context", {
                id: "message-logger",
                label: "Message Logger",
                separatorBefore: true,
                children: buildSubmenu(["server"]),
                render: context => ({ children: buildSubmenu(["server"], false, context) }),
            }),
            addContextMenuItem("user-context", {
                id: "message-logger",
                label: "Message Logger",
                separatorBefore: true,
                children: buildSubmenu(["user"]),
                render: context => ({ children: buildSubmenu(["user"], false, context) }),
            }),
            addContextMenuItem("gdm-context", {
                id: "message-logger",
                label: "Message Logger",
                separatorBefore: true,
                children: buildSubmenu(["channel"]),
                render: context => ({ children: buildSubmenu(["channel"], false, context) }),
            }),
            addContextMenuItem("message", {
                id: "message-logger",
                label: "Message Logger",
                separatorBefore: true,
                children: buildSubmenu(["user", "channel"], true),
                render: context => ({ children: buildSubmenu(["user", "channel"], true, context) }),
            }),
        );
    },

    stop() {
        running = false;
        while (cleanups.length) cleanups.pop()?.();
        recentCache.clear();
        loggedDeletedIds.clear();
        currentChannelId = null;
    },

    onBeforeRestRequest(req) {
        if (req.method !== "GET") return;
        const m = req.url.match(/^\/channels\/(\d+)\/messages(?:\?|$)/);
        if (m && !/[?&]limit=1(?:&|$)/.test(req.url)) currentChannelId = m[1];
    },

    gatewayBefore: {
        MESSAGE_UPDATE(data: Record<string, any>) {
            const id = data?.id ? String(data.id) : "";
            if (!id || recentCache.has(id) || typeof data?.channel_id !== "string") return;
            const fromStore = MessageStore.getMessage(data.channel_id, id);
            if (fromStore) {
                recentCache.set(id, extractCachedFromRaw(fromStore));
                const maxCache = Number(settings.store.cacheLimit) || 0;
                if (maxCache > 0 && recentCache.size > maxCache) {
                    const firstKey = recentCache.keys().next().value;
                    if (firstKey) recentCache.delete(firstKey);
                }
            }
        },
        MESSAGE_DELETE(data: Record<string, any>) {
            const id = data?.id ? String(data.id) : "";
            const channelId = typeof data?.channel_id === "string" ? data.channel_id : undefined;
            if (id) handleDeleteId(id, channelId);
            // Never drop here; base MessageLogger owns drop vs pass.
        },
        "equicord:local-message-delete"(data: { id?: string; channelId?: string }) {
            if (typeof data?.id === "string") {
                handleDeleteId(data.id, data.channelId);
            }
        },
        MESSAGE_DELETE_BULK(data: { ids?: string[]; channel_id?: string }) {
            if (!Array.isArray(data?.ids)) return;
            for (const id of data.ids) {
                if (typeof id === "string") handleDeleteId(id, data.channel_id);
            }
        },
    },

    gateway: {
        MESSAGE_CREATE(data: Record<string, any>) {
            const id = data?.id ? String(data.id) : "";
            if (!id) return;

            const guildId = typeof data.guild_id === "string" ? data.guild_id : undefined;
            const channelId = String(data.channel_id ?? "");
            const authorId = typeof data.author?.id === "string" ? data.author.id : undefined;
            const whitelisted = parseIdSet(settings.store.whitelistedIds);
            const isAuthorWhitelisted = Boolean(authorId && whitelisted.has(authorId));

            if (!settings.store.cacheMessagesFromServers && guildId != null) {
                const isWhitelisted = whitelisted.has(channelId)
                    || isAuthorWhitelisted
                    || whitelisted.has(guildId);
                const activeCh = getActiveChannelId();
                const isCurrent = Boolean(settings.store.alwaysLogCurrentChannel && activeCh && activeCh === channelId);
                if (!isWhitelisted && !isCurrent && !doesMentionMe(data)) return;
            }

            if (settings.store.ignoreBots && data?.author?.bot && !isAuthorWhitelisted) return;
            if (settings.store.ignoreWebhooks && data?.webhook_id && !isAuthorWhitelisted) return;

            recentCache.set(id, extractCachedFromRaw(data));

            const maxCache = Number(settings.store.cacheLimit) || 0;
            if (maxCache > 0 && recentCache.size > maxCache) {
                const firstKey = recentCache.keys().next().value;
                if (firstKey) recentCache.delete(firstKey);
            }
        },
        MESSAGE_UPDATE(data: Record<string, any>) {
            const id = data?.id ? String(data.id) : "";
            let prev = id ? recentCache.get(id) : undefined;
            if (!prev && id && typeof data?.channel_id === "string") {
                const fromStore = MessageStore.getMessage(data.channel_id, id);
                if (fromStore) {
                    prev = extractCachedFromRaw(fromStore);
                    recentCache.set(id, prev);
                }
            }
            if (!prev || typeof data?.content !== "string" || data.content === prev.content) return;
            if (shouldIgnore(prev, prev.mentionsMe)) return;

            // Strip inline diff prefix appended by base MessageLogger so edit logs store clean before/after text.
            const cleanNew = data.content
                .split("\n")
                .filter((line: string) => !(line.startsWith("-# ") && line.endsWith(" (edited)")))
                .join("\n") || data.content;
            if (cleanNew === prev.content) return;

            appendLog({
                id,
                channelId: prev.channelId,
                guildId: prev.guildId,
                authorId: prev.authorId,
                author: prev.author,
                content: `${prev.content} -> ${cleanNew}`,
                kind: "edited",
                ...(prev.hasEmbeds ? { hasEmbeds: true } : {}),
                at: Date.now(),
            });
            prev.content = cleanNew;
        },
        MESSAGE_DELETE(data: Record<string, any>) {
            const id = data?.id ? String(data.id) : "";
            const channelId = typeof data?.channel_id === "string" ? data.channel_id : undefined;
            if (id) handleDeleteId(id, channelId);
        },
        MESSAGE_DELETE_BULK(data: { ids?: string[]; channel_id?: string }) {
            if (!Array.isArray(data?.ids)) return;
            for (const id of data.ids) {
                if (typeof id === "string") handleDeleteId(id, data.channel_id);
            }
        },
    },
});
