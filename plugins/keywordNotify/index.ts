import { showNotification } from "@api/Notifications";
import { definePluginSettings } from "@api/Settings";
import * as Storage from "@api/Storage";
import { ChannelStore, MessageStore, UserStore } from "@api/Stores";
import { EquicordDevs } from "@utils/constants";
import { openExternal } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

type ListType = "BlackList" | "Whitelist";

interface KeywordEntry {
    id: string;
    regex: string;
    ignoreCase: boolean;
    ignoreBots: boolean;
    whitelist: string[];
    blacklist: string[];
    listPriority: ListType;
}

interface LoggedMessage {
    id: string;
    author: string;
    content: string;
    channelId: string;
    guildId?: string;
    timestamp: string;
}

const ENTRIES_KEY = "keywordEntries";
const LOG_KEY = "keywordLog";

const PRIORITY_OPTIONS = [
    { label: "Blacklist Priority", value: "BlackList" },
    { label: "Whitelist Priority", value: "Whitelist" },
] as const;

let selfId: string | null = null;
const channelGuilds = new Map<string, string>();
const expanded = new Set<string>();
let nextId = 1;

function getSelfId(): string | null {
    return selfId ?? (UserStore.getCurrentUser()?.id ? String(UserStore.getCurrentUser()!.id) : null);
}

function resolveGuildId(msg: Record<string, any>): string | undefined {
    if (typeof msg.guild_id === "string" && msg.guild_id) return msg.guild_id;
    const channelId = typeof msg.channel_id === "string" ? msg.channel_id : "";
    if (!channelId) return undefined;
    const mapped = channelGuilds.get(channelId);
    if (mapped) return mapped;
    const ch = ChannelStore.getChannel(channelId);
    if (typeof ch?.guild_id === "string" && ch.guild_id) {
        channelGuilds.set(channelId, ch.guild_id);
        return ch.guild_id;
    }
    return undefined;
}

function makeId(): string {
    return `kw-${Date.now().toString(36)}-${nextId++}`;
}

function loadEntries(): KeywordEntry[] {
    const raw = Storage.get<unknown>(ENTRIES_KEY, []);
    if (!Array.isArray(raw)) return [];
    let migrated = false;
    const entries = raw
        .filter((e): e is Record<string, any> => Boolean(e && typeof e === "object"))
        .map((e, i) => {
            let whitelist = Array.isArray(e.whitelist) ? e.whitelist.map(String) : [];
            let blacklist = Array.isArray(e.blacklist) ? e.blacklist.map(String) : [];
            if (Array.isArray(e.listIds) && typeof e.listType === "string") {
                if (e.listType === "Whitelist") whitelist = e.listIds.map(String);
                else blacklist = e.listIds.map(String);
                migrated = true;
            }
            return {
                id: typeof e.id === "string" && e.id ? e.id : `kw-${i}`,
                regex: typeof e.regex === "string" ? e.regex : "",
                ignoreCase: Boolean(e.ignoreCase),
                ignoreBots: e.ignoreBots !== undefined ? Boolean(e.ignoreBots) : Boolean(settings.store.ignoreBots),
                whitelist,
                blacklist,
                listPriority: (e.listPriority === "Whitelist" ? "Whitelist" : "BlackList") as ListType,
            };
        });
    if (migrated) saveEntries(entries);
    return entries;
}

function saveEntries(entries: KeywordEntry[]): void {
    Storage.set(ENTRIES_KEY, entries as unknown as Equicord.Json);
}

function loadLog(): LoggedMessage[] {
    const raw = Storage.get<unknown>(LOG_KEY, []);
    return Array.isArray(raw) ? (raw as LoggedMessage[]) : [];
}

function saveLog(entries: LoggedMessage[]): void {
    Storage.set(LOG_KEY, entries as unknown as Equicord.Json);
}

function safeMatchesRegex(str: unknown, regex: string, flags: string): boolean {
    if (typeof str !== "string" || !regex) return false;
    try {
        return new RegExp(regex, flags).test(str);
    } catch {
        return false;
    }
}

function validateRegex(regex: string): string | null {
    if (!regex) return null;
    try {
        new RegExp(regex);
        return null;
    } catch (err: unknown) {
        return err instanceof Error ? err.message : String(err);
    }
}

function matchesEntries(msg: Record<string, any>): boolean {
    const entries = loadEntries();
    if (entries.length === 0) return false;

    const guildId = resolveGuildId(msg);
    const channelId: string = msg.channel_id ?? "";
    const cached = (!msg.author && channelId && msg.id) ? MessageStore.getMessage(channelId, String(msg.id)) : undefined;
    const author = msg.author ?? cached?.author;
    const authorId: string = author?.id ? String(author.id) : "";
    const isBot = Boolean(author?.bot);

    for (const entry of entries) {
        if (!entry.regex) continue;

        const wl = entry.whitelist.map(s => s.trim()).filter(Boolean);
        const bl = entry.blacklist.map(s => s.trim()).filter(Boolean);
        const inWhitelist = wl.some(id => id === channelId || id === authorId || (guildId && id === guildId));
        const inBlacklist = bl.some(id => id === channelId || id === authorId || (guildId && id === guildId));

        if (inWhitelist && inBlacklist) {
            if (entry.listPriority !== "Whitelist") continue;
        } else {
            if (wl.length > 0 && !inWhitelist) continue;
            if (inBlacklist) continue;
        }

        if (isBot && entry.ignoreBots && (wl.length === 0 || !wl.includes(authorId))) {
            continue;
        }

        const flags = entry.ignoreCase ? "i" : "";
        if (safeMatchesRegex(msg.content, entry.regex, flags)) return true;

        if (Array.isArray(msg.embeds)) {
            for (const embed of msg.embeds) {
                if (!embed) continue;
                if (safeMatchesRegex(embed.description, entry.regex, flags) || safeMatchesRegex(embed.title, entry.regex, flags)) {
                    return true;
                }
                if (Array.isArray(embed.fields)) {
                    for (const field of embed.fields) {
                        if (safeMatchesRegex(field?.value, entry.regex, flags) || safeMatchesRegex(field?.name, entry.regex, flags)) {
                            return true;
                        }
                    }
                }
            }
        }
    }

    return false;
}

function processIncomingMessage(data: Record<string, any>) {
    if (!data || !matchesEntries(data)) return;
    const currentUserId = getSelfId();
    if (currentUserId) {
        if (!Array.isArray(data.mentions)) data.mentions = [];
        if (!data.mentions.some((u: any) => String(u?.id) === currentUserId)) {
            data.mentions.push({ id: currentUserId });
        }
    }
    const cached = (!data.author && data.channel_id && data.id)
        ? MessageStore.getMessage(String(data.channel_id), String(data.id))
        : undefined;
    const authorObj = data.author ?? cached?.author;
    const authorId = authorObj?.id ? String(authorObj.id) : "";
    if (!currentUserId || authorId !== currentUserId) {
        const author = authorObj?.global_name || authorObj?.username || "Unknown";
        const content = typeof data.content === "string" ? data.content : (typeof cached?.content === "string" ? cached.content : "");
        const limit = Math.max(1, Number(settings.store.amountToKeep) || 50);
        const logs = loadLog();
        const msgId = String(data.id ?? Date.now());
        if (!logs.some(l => l.id === msgId)) {
            logs.unshift({
                id: msgId,
                author,
                content,
                channelId: String(data.channel_id ?? ""),
                guildId: resolveGuildId(data),
                timestamp: String(data.timestamp ?? new Date().toISOString()),
            });
            if (logs.length > limit) logs.length = limit;
            saveLog(logs);
            showNotification({
                title: `Keyword match from ${author}`,
                body: content.slice(0, 180) || "(embed match)",
            });
        }
    }
    return data;
}

function renderKeywordsUi(): Equicord.UiNode {
    const entries = loadEntries();
    const logs = loadLog();
    const children: Equicord.UiNode[] = [
        { type: "heading", title: "Keyword Entries", description: "Configure regex/keyword filters and channel/user/server allowlists or blocklists." },
    ];

    entries.forEach((entry, index) => {
        const isOpen = expanded.has(entry.id);
        const title = entry.regex ? `Keyword ${index + 1}: ${entry.regex}` : `Keyword Entry ${index + 1}`;
        const cardChildren: Equicord.UiNode[] = [
            {
                type: "row",
                gap: 8,
                justify: "between",
                children: [
                    { type: "text", text: title, size: 14, weight: 600, color: "text" },
                    {
                        type: "button",
                        id: `kw-toggle-${entry.id}`,
                        label: isOpen ? "Hide" : "Edit",
                        variant: isOpen ? "primary" : "secondary",
                        size: "small",
                        action: `toggle:${entry.id}`,
                    },
                ],
            },
        ];

        if (isOpen) {
            cardChildren.push(
                {
                    type: "row",
                    gap: 12,
                    children: [
                        { type: "text", text: "Keyword / Regex", size: 13, weight: 600, color: "muted", width: 136 },
                        {
                            type: "input",
                            id: `kw-regex-${entry.id}`,
                            value: entry.regex,
                            placeholder: "example|regex",
                            action: `regex:${index}`,
                        },
                    ],
                },
                {
                    type: "row",
                    gap: 12,
                    children: [
                        { type: "text", text: "Whitelist IDs", size: 13, weight: 600, color: "muted", width: 136 },
                        {
                            type: "input",
                            id: `kw-wl-${entry.id}`,
                            value: entry.whitelist.join(", "),
                            placeholder: "Comma-separated channel, server, or user IDs",
                            action: `whitelist:${index}`,
                        },
                    ],
                },
                {
                    type: "row",
                    gap: 12,
                    children: [
                        { type: "text", text: "Blacklist IDs", size: 13, weight: 600, color: "muted", width: 136 },
                        {
                            type: "input",
                            id: `kw-bl-${entry.id}`,
                            value: entry.blacklist.join(", "),
                            placeholder: "Comma-separated channel, server, or user IDs",
                            action: `blacklist:${index}`,
                        },
                    ],
                },
                {
                    type: "row",
                    gap: 12,
                    children: [
                        { type: "text", text: "List Priority", size: 13, weight: 600, color: "muted", width: 136 },
                        {
                            type: "select",
                            id: `kw-prio-${entry.id}`,
                            value: entry.listPriority,
                            options: PRIORITY_OPTIONS,
                            grow: true,
                            action: `priority:${index}`,
                        },
                    ],
                },
                {
                    type: "switch",
                    id: `kw-case-${entry.id}`,
                    label: "Ignore Case",
                    description: "Match case-insensitively",
                    value: entry.ignoreCase,
                    action: `ignoreCase:${index}`,
                },
                {
                    type: "switch",
                    id: `kw-bots-${entry.id}`,
                    label: "Ignore Bots",
                    description: "Skip messages sent by bot accounts",
                    value: entry.ignoreBots,
                    action: `ignoreBots:${index}`,
                },
            );

            const err = validateRegex(entry.regex);
            if (err) {
                cardChildren.push({ type: "notice", color: "danger", text: err });
            }

            cardChildren.push({
                type: "row",
                gap: 8,
                justify: "end",
                children: [
                    {
                        type: "button",
                        id: `kw-del-${entry.id}`,
                        label: "Delete Entry",
                        icon: "icons/Trash.svg",
                        variant: "danger",
                        size: "small",
                        action: `delete:${index}`,
                    },
                ],
            });
        }

        children.push({ type: "card", gap: 8, padding: 10, bordered: true, children: cardChildren });
    });

    children.push({
        type: "row",
        gap: 8,
        children: [
            {
                type: "button",
                id: "kw-add",
                label: "Add Keyword Entry",
                icon: "icons/PlusLarge.svg",
                variant: "primary",
                size: "small",
                action: "add",
            },
            {
                type: "button",
                id: "kw-clear-log",
                label: `Clear Log (${logs.length})`,
                icon: "icons/Trash.svg",
                variant: "danger_secondary",
                size: "small",
                disabled: logs.length === 0,
                action: "clearLog",
            },
        ],
    });

    if (logs.length > 0) {
        children.push({ type: "divider" });
        children.push({ type: "heading", title: `Recent Matches (${logs.length})` });
        for (const item of logs.slice(0, 10)) {
            children.push({
                type: "card",
                gap: 4,
                padding: 8,
                bordered: true,
                children: [
                    {
                        type: "row",
                        gap: 8,
                        justify: "between",
                        children: [
                            { type: "text", text: item.author, size: 12, weight: 700, color: "text" },
                            {
                                type: "row",
                                gap: 4,
                                children: [
                                    ...(item.channelId
                                        ? [{
                                            type: "button" as const,
                                            id: `kw-jump-${item.id}`,
                                            label: "Jump",
                                            icon: "icons/ArrowAngleRightUp.svg",
                                            variant: "secondary" as const,
                                            size: "small" as const,
                                            action: `jumpLog:${item.id}`,
                                        }]
                                        : []),
                                    {
                                        type: "button",
                                        id: `kw-rmlog-${item.id}`,
                                        label: "Dismiss",
                                        icon: "icons/Trash.svg",
                                        variant: "danger_secondary",
                                        size: "small",
                                        action: `deleteLog:${item.id}`,
                                    },
                                ],
                            },
                        ],
                    },
                    { type: "text", text: item.content.slice(0, 180) || "(embed match)", size: 12, color: "muted" },
                ],
            });
        }
    }

    return { type: "stack", gap: 10, children };
}

function handleAction(action: string, value?: string): void {
    if (action === "clearLog") {
        saveLog([]);
        return;
    }
    if (action.startsWith("deleteLog:")) {
        const id = action.slice("deleteLog:".length);
        saveLog(loadLog().filter(l => l.id !== id));
        return;
    }
    if (action.startsWith("jumpLog:")) {
        const id = action.slice("jumpLog:".length);
        const item = loadLog().find(l => l.id === id);
        if (item?.channelId) {
            const guild = item.guildId || ChannelStore.getChannel(item.channelId)?.guild_id || "@me";
            openExternal?.(`discord://-/channels/${guild}/${item.channelId}/${item.id}`);
        }
        return;
    }
    const entries = loadEntries();
    if (action === "add") {
        const entry: KeywordEntry = {
            id: makeId(),
            regex: "",
            ignoreCase: false,
            ignoreBots: settings.store.ignoreBots,
            whitelist: [],
            blacklist: [],
            listPriority: "BlackList",
        };
        entries.push(entry);
        expanded.add(entry.id);
        saveEntries(entries);
        return;
    }
    if (action.startsWith("toggle:")) {
        const id = action.slice("toggle:".length);
        if (expanded.has(id)) expanded.delete(id);
        else expanded.add(id);
        return;
    }
    const [op, idxRaw] = action.split(":");
    const idx = Number(idxRaw);
    if (!Number.isInteger(idx) || idx < 0 || idx >= entries.length) return;
    const entry = entries[idx];

    if (op === "delete") {
        expanded.delete(entry.id);
        entries.splice(idx, 1);
    } else if (op === "regex") {
        entry.regex = value ?? "";
    } else if (op === "whitelist") {
        entry.whitelist = (value ?? "").split(",").map(s => s.trim()).filter(Boolean);
    } else if (op === "blacklist") {
        entry.blacklist = (value ?? "").split(",").map(s => s.trim()).filter(Boolean);
    } else if (op === "priority") {
        entry.listPriority = value === "Whitelist" ? "Whitelist" : "BlackList";
    } else if (op === "ignoreCase") {
        entry.ignoreCase = value === "true";
    } else if (op === "ignoreBots") {
        entry.ignoreBots = value === "true";
    }
    saveEntries(entries);
}

const settings = definePluginSettings({
    ignoreBots: {
        type: OptionType.BOOLEAN,
        description: "Ignore messages from bots",
        default: true,
        hidden: true,
    },
    amountToKeep: {
        type: OptionType.NUMBER,
        description: "Amount of messages to keep in the log",
        default: 50,
        onChange(value) {
            const limit = Math.max(1, Number(value) || 50);
            const logs = loadLog();
            if (logs.length > limit) {
                logs.length = limit;
                saveLog(logs);
            }
        },
    },
    keywords: {
        type: OptionType.COMPONENT,
        description: "Manage keywords",
        render: () => renderKeywordsUi(),
        onAction: (action, value) => handleAction(action, value),
    },
});

definePlugin({
    name: "KeywordNotify",
    description: "Sends a notification if a given message matches certain keywords or regexes",
    authors: [EquicordDevs.camila314, EquicordDevs.x3rt, EquicordDevs.benjas333],
    tags: ["Chat", "Notifications"],
    settings,

    start() {
        const me = UserStore.getCurrentUser();
        if (me?.id) selfId = String(me.id);
        for (const ch of ChannelStore.getChannels()) {
            if (typeof ch?.id === "string" && typeof ch?.guild_id === "string") {
                channelGuilds.set(ch.id, ch.guild_id);
            }
        }
    },

    stop() {
        selfId = null;
        channelGuilds.clear();
        expanded.clear();
    },

    gateway: {
        READY(data: { user?: { id?: string; }; guilds?: { id?: string; channels?: { id?: string; }[]; }[]; }) {
            if (typeof data?.user?.id === "string") selfId = data.user.id;
            if (Array.isArray(data?.guilds)) {
                for (const g of data.guilds) {
                    if (typeof g?.id !== "string" || !Array.isArray(g.channels)) continue;
                    for (const ch of g.channels) {
                        if (typeof ch?.id === "string") channelGuilds.set(ch.id, g.id);
                    }
                }
            }
        },
        GUILD_CREATE(data: { id?: string; channels?: { id?: string; }[]; }) {
            if (typeof data?.id !== "string" || !Array.isArray(data.channels)) return;
            for (const ch of data.channels) {
                if (typeof ch?.id === "string") channelGuilds.set(ch.id, data.id);
            }
        },
        CHANNEL_CREATE(ch: { id?: string; guild_id?: string; }) {
            if (typeof ch?.id === "string" && typeof ch.guild_id === "string") {
                channelGuilds.set(ch.id, ch.guild_id);
            }
        },
        CHANNEL_DELETE(ch: { id?: string; }) {
            if (typeof ch?.id === "string") channelGuilds.delete(ch.id);
        },
    },

    gatewayBefore: {
        MESSAGE_CREATE(data: Record<string, any>) {
            return processIncomingMessage(data);
        },
        MESSAGE_UPDATE(data: Record<string, any>) {
            return processIncomingMessage(data);
        },
    },
});
