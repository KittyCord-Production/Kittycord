import { addContextMenuItem, updateContextMenuItem } from "@api/ContextMenu";
import { updateMessage } from "@api/MessageUpdater";
import { definePluginSettings } from "@api/Settings";
import * as Storage from "@api/Storage";
import { UserStore } from "@api/Stores";
import { copyToClipboard } from "@utils/clipboard";
import { Devs } from "@utils/constants";
import { openModal } from "@utils/modal";
import { showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";
import { getContextMessage } from "../viewRaw/messageContext";

const STORED = "tagged";
const TAGS_KEY = "tags";
const SHOW_KEY = "show";
const DEFAULT_TAGS = "TODO, Important, Question, Funny";
const LIMIT = 2000;
const MAX_TAGS = 12;
const MAX_NAME = 24;
const PREVIEW = 200;
const MENU_ID = "message-tags-menu";
const REMOVE_ID = "message-tags-remove";

type Tagged = {
    id: string;
    channel: string;
    guild: string | null;
    author: string;
    preview: string;
    tags: string[];
};

let items: Tagged[] = [];
let removeMenu: (() => void) | null = null;
let modalHandle: Equicord.CustomModalHandle | null = null;

function names(raw: string): string[] {
    const tags: string[] = [];
    for (const part of raw.split(",")) {
        const name = Array.from(part.trim()).slice(0, MAX_NAME).join("");
        if (name && !tags.includes(name)) tags.push(name);
    }
    return tags.slice(0, MAX_TAGS);
}

function configured(): string[] {
    const raw = settings.store.tags;
    return names(typeof raw === "string" ? raw : DEFAULT_TAGS);
}

function load(): Tagged[] {
    const raw = Storage.get<Tagged[]>(STORED, []);
    return Array.isArray(raw) ? raw.filter(item => item && typeof item === "object" && typeof item.id === "string") : [];
}

function previewText(content: string): string {
    const flat = content.split(/\s+/).filter(Boolean).join(" ");
    return flat ? Array.from(flat).slice(0, PREVIEW).join("") : "Attachment";
}

function link(guild: string | null, channel: string, id: string): string {
    return `https://discord.com/channels/${guild ?? "@me"}/${channel}/${id}`;
}

function renderBody(): Equicord.UiNode {
    const rows: Equicord.UiNode[] = items.length === 0
        ? [{ type: "text", text: "No tagged messages yet.", color: "muted" }]
        : items.map(item => ({
            type: "row",
            gap: 8,
            align: "center",
            children: [
                {
                    type: "stack",
                    gap: 2,
                    flexGrow: 1,
                    children: [
                        { type: "text", text: `${item.author}  ${item.tags.join(", ")}`, size: 14, weight: 700 },
                        { type: "text", text: item.preview, size: 13 },
                    ],
                },
                {
                    type: "button",
                    id: `message-tags-copy-${item.id}`,
                    label: "Copy link",
                    variant: "secondary",
                    action: `copy:${item.id}`,
                },
                {
                    type: "button",
                    id: `message-tags-remove-${item.id}`,
                    label: "Remove tags",
                    variant: "secondary",
                    action: `remove:${item.id}`,
                },
            ],
        }));
    return { type: "scroll", maxHeight: 480, gap: 6, paddingY: 4, children: rows };
}

function redraw() {
    modalHandle?.update({ body: renderBody() });
}

function commit(next: Tagged[], id: string, channel: string): boolean {
    Storage.set(STORED, next);
    items = next;
    updateMessage(channel, id);
    redraw();
    return true;
}

function buildTagChildren(): Equicord.ContextMenuChildItem[] {
    const children: Equicord.ContextMenuChildItem[] = configured().map((name, index) => ({
        id: `message-tags-tag-${index}`,
        label: name,
        onClick(event) {
            void tagMessage(event, name);
        },
    }));
    children.push({
        id: REMOVE_ID,
        label: "Remove tags",
        danger: true,
        onClick(event) {
            void tagMessage(event, undefined);
        },
    });
    return children;
}

async function tagMessage(event: Equicord.UiClickEvent, name: string | undefined) {
    const message = await getContextMessage(event);
    const id = typeof message?.id === "string" ? message.id : event.messageId;
    const channel = typeof message?.channel_id === "string" ? message.channel_id : event.channelId;
    if (!id || !channel) {
        showToast?.("Could not identify the message.", "warning");
        return;
    }
    const existing = items.findIndex(item => item.id === id);
    if (name === undefined) {
        if (existing === -1) return;
        const next = items.slice();
        next.splice(existing, 1);
        if (commit(next, id, channel)) showToast?.("Tags removed.", "success");
        return;
    }
    const entry: Tagged = existing === -1
        ? {
            id,
            channel,
            guild: typeof message?.guild_id === "string"
                ? message.guild_id
                : (typeof event.guildId === "string" ? event.guildId : null),
            author: typeof message?.author?.username === "string"
                ? message.author.username
                : (event.userId ? UserStore.getUser(event.userId)?.username ?? "" : ""),
            preview: previewText(typeof message?.content === "string" ? message.content : ""),
            tags: [],
        }
        : { ...items[existing], tags: [...items[existing].tags] };
    const next = items.slice();
    if (existing !== -1) next.splice(existing, 1);
    const at = entry.tags.indexOf(name);
    const added = at === -1;
    if (added) entry.tags.push(name);
    else entry.tags.splice(at, 1);
    if (entry.tags.length > 0) {
        next.unshift(entry);
        if (next.length > LIMIT) next.length = LIMIT;
    }
    if (commit(next, id, channel)) {
        showToast?.(added ? `Tagged ${name}.` : `Removed ${name}.`, added ? "success" : "info");
    }
}

function showTagged() {
    const modal = openModal({
        title: "Tagged messages",
        size: "lg",
        body: renderBody(),
        onAction(action) {
            if (action.startsWith("copy:")) {
                const id = action.slice(5);
                const item = items.find(entry => entry.id === id);
                if (!item) return;
                copyToClipboard?.(link(item.guild, item.channel, item.id));
                showToast?.("Link copied.", "success");
                return;
            }
            if (action.startsWith("remove:")) {
                const id = action.slice(7);
                const at = items.findIndex(entry => entry.id === id);
                if (at === -1) return;
                const next = items.slice();
                const [removed] = next.splice(at, 1);
                if (commit(next, removed.id, removed.channel)) showToast?.("Tags removed.", "success");
            }
        },
        onClose() {
            modalHandle = null;
        },
    });
    modalHandle = modal;
}

const settings = definePluginSettings({
    tags: {
        type: OptionType.STRING,
        displayName: "Tags",
        description: "The tag names, separated by commas.",
        default: DEFAULT_TAGS,
        onChange() {
            updateContextMenuItem("message", MENU_ID, { children: buildTagChildren() });
        },
    },
    show: {
        type: OptionType.COMPONENT,
        displayName: "Show tagged messages",
        description: "Lists the messages you tagged on this device.",
        render(): Equicord.UiNode {
            return {
                type: "button",
                id: "message-tags-show",
                label: "Show tagged messages",
                icon: "icons/Tag.svg",
                variant: "secondary",
                action: SHOW_KEY,
            };
        },
        onAction(action: string) {
            if (action === SHOW_KEY) showTagged();
        },
    },
});

definePlugin({
    name: "MessageTags",
    description: "Labels messages privately so you can find them again.",
    tags: ["Utility", "Organisation"],
    authors: [Devs.Kittycord],
    enabledByDefault: true,
    settings,

    start() {
        items = load();
        removeMenu = addContextMenuItem("message", {
            id: MENU_ID,
            label: "Tag",
            icon: "icons/Tag.svg",
            children: buildTagChildren(),
        });
    },

    stop() {
        removeMenu?.();
        removeMenu = null;
        modalHandle?.close();
        modalHandle = null;
        items = [];
    },

    renderMessageDecoration({ message }) {
        const item = items.find(entry => entry.id === message.id);
        if (!item) return null;
        return item.tags.map(name => ({ type: "text" as const, text: `${name}  ` }));
    },
});
