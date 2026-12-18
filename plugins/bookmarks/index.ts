import { addContextMenuItem } from "@api/ContextMenu";
import { definePluginSettings } from "@api/Settings";
import * as Storage from "@api/Storage";
import { Devs } from "@utils/constants";
import { openModal } from "@utils/modal";
import { openChannel, showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";
import { getContextMessage } from "../viewRaw/messageContext";

const STORED = "bookmarks";
const FOLDERS_KEY = "folders";
const SHOW_KEY = "show";
const LIMIT = 500;
const PREVIEW = 200;
const MAX_FOLDERS = 20;
const MAX_NAME = 24;

type Bookmark = {
    id: string;
    channel: string;
    guild: string | null;
    author: string;
    preview: string;
    saved: number;
    folder: string | null;
};

let modal: Equicord.CustomModalHandle | null = null;
let query = "";
let folder = "";
let newFolder = "";
let removeSave: (() => void) | null = null;
let removeRemove: (() => void) | null = null;

function idText(value: unknown): string | null {
    if (typeof value === "string" && value) return value;
    if (typeof value === "number" && Number.isFinite(value)) return String(value);
    return null;
}

function load(): Bookmark[] {
    const raw = Storage.get<unknown[]>(STORED, []);
    if (!Array.isArray(raw)) return [];
    const items: Bookmark[] = [];
    for (const item of raw) {
        if (!item || typeof item !== "object") continue;
        const entry = item as Record<string, unknown>;
        const id = idText(entry.id);
        const channel = idText(entry.channel);
        if (!id || !channel) continue;
        items.push({
            id,
            channel,
            guild: idText(entry.guild),
            author: typeof entry.author === "string" ? entry.author : "",
            preview: typeof entry.preview === "string" ? entry.preview : "",
            saved: typeof entry.saved === "number" ? entry.saved : 0,
            folder: typeof entry.folder === "string" && entry.folder ? entry.folder : null,
        });
    }
    return items;
}

function loadNames(): string[] {
    const raw = Storage.get<unknown>(FOLDERS_KEY, []);
    return Array.isArray(raw) ? raw.filter((name): name is string => typeof name === "string") : [];
}

function cleanName(raw: string): string | null {
    const name = Array.from(raw.trim()).slice(0, MAX_NAME).join("");
    return name || null;
}

function mergeNames(stored: string[], items: Bookmark[]): string[] {
    const names: string[] = [];
    const add = (name: string | null) => {
        if (name && !names.includes(name)) names.push(name);
    };
    for (const raw of stored) add(cleanName(raw));
    for (const item of items) add(item.folder);
    return names;
}

function folderEntries(names: string[], selected: string): { label: string; value: string; }[] {
    const entries = [{ label: "All bookmarks", value: "" }];
    for (const name of names) entries.push({ label: name, value: name });
    if (selected && !names.includes(selected)) entries.push({ label: selected, value: selected });
    return entries;
}

function matches(item: Bookmark, needle: string, folder: string): boolean {
    if (folder && item.folder !== folder) return false;
    if (!needle) return true;
    return item.author.toLowerCase().includes(needle)
        || item.preview.toLowerCase().includes(needle)
        || (item.folder?.toLowerCase().includes(needle) ?? false);
}

function visible(items: Bookmark[], query: string, folder: string): Bookmark[] {
    const needle = query.trim().toLowerCase();
    return items.filter(item => matches(item, needle, folder));
}

function previewText(content: string): string {
    const flat = content.split(/\s+/).filter(Boolean).join(" ");
    return flat ? Array.from(flat).slice(0, PREVIEW).join("") : "Attachment";
}

function date(ms: number): string {
    const value = new Date(ms);
    const month = String(value.getMonth() + 1).padStart(2, "0");
    const day = String(value.getDate()).padStart(2, "0");
    return `${value.getFullYear()}-${month}-${day}`;
}

function bookmarked(id: string | undefined): boolean {
    if (!id) return false;
    return load().some(item => item.id === id);
}

function renderBody(): Equicord.UiNode {
    const items = load();
    const names = mergeNames(loadNames(), items);
    const shown = visible(items, query, folder);
    const children: Equicord.UiNode[] = [
        { type: "input", id: "bookmarks-search", value: query, placeholder: "Search bookmarks", action: "search" },
    ];
    if (names.length > 0) {
        children.push({
            type: "select",
            id: "bookmarks-folder",
            value: folder,
            options: folderEntries(names, folder),
            action: "folder",
        });
    }
    const folderChildren: Equicord.UiNode[] = [
        { type: "input", id: "bookmarks-new-folder", value: newFolder, placeholder: "New folder name", action: "new-folder" },
        { type: "button", id: "bookmarks-create-folder", label: "Create folder", variant: "secondary", action: "create-folder" },
    ];
    if (folder) {
        folderChildren.push({ type: "button", id: "bookmarks-delete-folder", label: "Delete folder", variant: "secondary", action: "delete-folder" });
    }
    children.push({ type: "row", gap: 6, align: "center", children: folderChildren });
    const rows: Equicord.UiNode[] = shown.length === 0
        ? [{ type: "text", text: "No bookmarks match.", color: "muted" }]
        : shown.map(item => {
            const meta = item.folder ? `${date(item.saved)}  ${item.folder}` : date(item.saved);
            return {
                type: "row",
                gap: 8,
                align: "center",
                children: [
                    {
                        type: "stack",
                        gap: 2,
                        flexGrow: 1,
                        children: [
                            { type: "text", text: item.author, size: 14, weight: 700 },
                            { type: "text", text: item.preview, size: 13 },
                            { type: "text", text: meta, size: 12, color: "muted" },
                        ],
                    },
                    { type: "button", id: `bookmarks-open-${item.id}`, label: "Open", variant: "secondary", action: `open:${item.id}` },
                    {
                        type: "button",
                        id: `bookmarks-folder-${item.id}`,
                        label: item.folder !== null ? "Remove from folder" : "Add to folder",
                        variant: "secondary",
                        action: `toggle-folder:${item.id}`,
                    },
                    { type: "button", id: `bookmarks-remove-${item.id}`, label: "Remove", variant: "secondary", action: `remove:${item.id}` },
                ],
            };
        });
    children.push({ type: "scroll", maxHeight: 480, gap: 6, paddingY: 4, children: rows });
    return { type: "stack", gap: 8, children };
}

function redraw() {
    modal?.update({ body: renderBody() });
}

function openBookmark(id: string) {
    const item = load().find(entry => entry.id === id);
    if (!item) return;
    if (!openChannel?.(item.channel, item.guild, item.id)) {
        showToast?.("Could not open that bookmark.", "danger");
    }
}

function toggleFolder(id: string) {
    const items = load();
    const at = items.findIndex(entry => entry.id === id);
    if (at === -1) return;
    const item = items[at];
    if (item.folder !== null) {
        item.folder = null;
        Storage.set(STORED, items);
        showToast?.("Removed from folder.", "success");
        redraw();
        return;
    }
    if (!folder) {
        showToast?.("Pick a folder above, then add this bookmark.", "warning");
        return;
    }
    item.folder = folder;
    Storage.set(STORED, items);
    showToast?.("Added to folder.", "success");
    redraw();
}

function removeBookmark(id: string) {
    const items = load();
    const next = items.filter(entry => entry.id !== id);
    Storage.set(STORED, next);
    redraw();
    showToast?.("Bookmark removed.", "success");
}

function createFolder() {
    const name = cleanName(newFolder);
    if (!name) {
        showToast?.("Type a folder name first.", "warning");
        return;
    }
    const names = mergeNames(loadNames(), load());
    if (names.includes(name)) {
        showToast?.("That folder already exists.", "warning");
        return;
    }
    if (names.length >= MAX_FOLDERS) {
        showToast?.("You already have 20 folders.", "warning");
        return;
    }
    names.push(name);
    Storage.set(FOLDERS_KEY, names);
    newFolder = "";
    query = "";
    folder = "";
    redraw();
    showToast?.("Folder created.", "success");
}

function deleteFolder() {
    if (!folder) return;
    const names = loadNames().filter(name => name !== folder);
    const items = load();
    for (const item of items) {
        if (item.folder === folder) item.folder = null;
    }
    Storage.set(FOLDERS_KEY, names);
    Storage.set(STORED, items);
    folder = "";
    query = "";
    redraw();
    showToast?.("Folder deleted.", "success");
}

function handleAction(action: string, value: string) {
    if (action === "search") {
        query = value;
        redraw();
        return;
    }
    if (action === "new-folder") {
        newFolder = value;
        return;
    }
    if (action === "folder") {
        folder = value;
        redraw();
        return;
    }
    if (action === "create-folder") {
        createFolder();
        return;
    }
    if (action === "delete-folder") {
        deleteFolder();
        return;
    }
    if (action.startsWith("open:")) {
        openBookmark(action.slice(5));
        return;
    }
    if (action.startsWith("toggle-folder:")) {
        toggleFolder(action.slice(14));
        return;
    }
    if (action.startsWith("remove:")) {
        removeBookmark(action.slice(7));
    }
}

function show() {
    if (modal) return;
    query = "";
    folder = "";
    newFolder = "";
    modal = openModal({
        title: "Bookmarks",
        size: "lg",
        body: renderBody(),
        onAction(action, value) {
            handleAction(action, value ?? "");
        },
        onClose() {
            modal = null;
        },
    });
}

async function toggle(event: Equicord.UiClickEvent, adding: boolean) {
    const message = await getContextMessage(event);
    const id = typeof message?.id === "string" ? message.id : event.messageId;
    const channel = typeof message?.channel_id === "string" ? message.channel_id : event.channelId;
    if (!id || !channel) {
        showToast?.("Could not identify the message.", "warning");
        return;
    }
    const items = load().filter(item => item.id !== id);
    if (adding) {
        const guild = typeof message?.guild_id === "string"
            ? message.guild_id
            : (typeof event.guildId === "string" ? event.guildId : null);
        items.unshift({
            id,
            channel,
            guild,
            author: typeof message?.author?.username === "string" ? message.author.username : "",
            preview: previewText(typeof message?.content === "string" ? message.content : ""),
            saved: Date.now(),
            folder: null,
        });
        if (items.length > LIMIT) items.length = LIMIT;
    }
    Storage.set(STORED, items);
    showToast?.(adding ? "Bookmarked." : "Bookmark removed.", adding ? "success" : "info");
    if (modal) redraw();
}

const settings = definePluginSettings({
    show: {
        type: OptionType.COMPONENT,
        displayName: "Show bookmarks",
        description: "Lists the messages you saved on this device.",
        render(): Equicord.UiNode {
            return {
                type: "button",
                id: "bookmarks-show",
                label: "Show bookmarks",
                icon: "icons/Bookmark.svg",
                variant: "secondary",
                action: SHOW_KEY,
            };
        },
        onAction(action: string) {
            if (action === SHOW_KEY) show();
        },
    },
});

definePlugin({
    name: "Bookmarks",
    description: "Save messages privately, search them, and group them into folders.",
    tags: ["Utility"],
    authors: [Devs.Kittycord],
    enabledByDefault: true,
    settings,

    start() {
        removeSave = addContextMenuItem("message", {
            id: "bookmarks-save",
            label: "Bookmark",
            icon: "icons/Bookmark.svg",
            render: ({ messageId }) => messageId && !bookmarked(messageId) ? {} : null,
            onClick(event) {
                void toggle(event, true);
            },
        });
        removeRemove = addContextMenuItem("message", {
            id: "bookmarks-remove",
            label: "Remove bookmark",
            icon: "icons/Trash.svg",
            danger: true,
            render: ({ messageId }) => messageId && bookmarked(messageId) ? {} : null,
            onClick(event) {
                void toggle(event, false);
            },
        });
    },

    stop() {
        removeSave?.();
        removeSave = null;
        removeRemove?.();
        removeRemove = null;
        modal?.close();
        modal = null;
        query = "";
        folder = "";
        newFolder = "";
    },
});
