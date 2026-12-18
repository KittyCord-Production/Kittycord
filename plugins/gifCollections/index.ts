import { addContextMenuItem } from "@api/ContextMenu";
import * as DataStore from "@api/DataStore";
import { pickJson, saveJson } from "@api/Files";
import { RestAPI } from "@api/RestAPI";
import { definePluginSettings } from "@api/Settings";
import { MessageStore } from "@api/Stores";
import { copyToClipboard } from "@utils/clipboard";
import { Devs } from "@utils/constants";
import { confirmAction } from "@utils/modal";
import { showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const DATA_COLLECTION_NAME = "gif-collections-collections";

const SortingOptions = {
    NAME: 1,
    CREATION_DATE: 2,
    MODIFIED_DATE: 3,
} as const;

const VIDEO_EXTENSIONS = new Set(["mp4", "ogg", "webm", "avi", "wmv", "flv", "mov", "mkv", "m4v"]);
const AUDIO_EXTENSIONS = new Set(["mp3", "wav", "ogg", "aac", "m4a", "wma", "flac"]);

interface GifEntry {
    id: string;
    src: string;
    url: string;
    width: number;
    height: number;
    addedAt?: number;
    channelId?: string;
    messageId?: string;
    attachmentId?: string;
}

interface GifCollection {
    type: "Category";
    name: string;
    src: string;
    format: 1 | 2;
    gifs: GifEntry[];
    createdAt?: number;
    lastUpdated?: number;
}

let collections: GifCollection[] = [];
const menuCleanups: (() => void)[] = [];
let started = false;

function getUrlExtension(url: string): string {
    try {
        const pathname = new URL(url).pathname;
        const dot = pathname.lastIndexOf(".");
        return dot !== -1 ? pathname.slice(dot + 1).toLowerCase() : "";
    } catch {
        return "";
    }
}

function isAudioUrl(url: string): boolean {
    const ext = getUrlExtension(url);
    return Boolean(ext && AUDIO_EXTENSIONS.has(ext));
}

function makeId(prefix: string): string {
    const rand = Math.random().toString(16).slice(2, 10);
    return `${prefix}${Date.now().toString(16)}-${rand}`;
}

function getFormat(url: string): 1 | 2 {
    try {
        const pathname = new URL(url).pathname;
        const dot = pathname.lastIndexOf(".");
        const ext = dot !== -1 ? pathname.slice(dot + 1).toLowerCase() : "";
        return VIDEO_EXTENSIONS.has(ext) ? 2 : 1;
    } catch {
        return 1;
    }
}

function stripPrefix(name: string): string {
    const prefix = settings.store.collectionPrefix || "gc:";
    return name.startsWith(prefix) ? name.slice(prefix.length) : name;
}

function withPrefix(name: string): string {
    const prefix = settings.store.collectionPrefix || "gc:";
    return name.startsWith(prefix) ? name : `${prefix}${name}`;
}

function normalizeGif(raw: any): GifEntry | null {
    if (typeof raw === "string" && raw.trim()) {
        const u = raw.trim();
        return { id: makeId(settings.store.itemPrefix || "gc-item:"), src: u, url: u, width: 256, height: 256, addedAt: Date.now() };
    }
    if (raw && typeof raw === "object" && (typeof raw.url === "string" || typeof raw.src === "string")) {
        const url = String(raw.url || raw.src);
        const src = String(raw.src || raw.url);
        return {
            id: typeof raw.id === "string" && raw.id ? raw.id : makeId(settings.store.itemPrefix || "gc-item:"),
            src,
            url,
            width: typeof raw.width === "number" ? raw.width : 256,
            height: typeof raw.height === "number" ? raw.height : 256,
            addedAt: typeof raw.addedAt === "number" ? raw.addedAt : undefined,
            channelId: typeof raw.channelId === "string" ? raw.channelId : undefined,
            messageId: typeof raw.messageId === "string" ? raw.messageId : undefined,
            attachmentId: typeof raw.attachmentId === "string" ? raw.attachmentId : undefined,
        };
    }
    return null;
}

function normalizeCollections(raw: unknown): GifCollection[] {
    if (!Array.isArray(raw)) return [];
    const out: GifCollection[] = [];
    for (const item of raw) {
        if (!item || typeof item !== "object" || typeof (item as any).name !== "string") continue;
        const c = item as any;
        const gifs = Array.isArray(c.gifs) ? c.gifs.map(normalizeGif).filter((g: GifEntry | null): g is GifEntry => g !== null) : [];
        const latestSrc = gifs.length ? gifs[gifs.length - 1].src : (c.src || settings.store.defaultEmptyCollectionImage);
        out.push({
            type: "Category",
            name: c.name,
            src: latestSrc,
            format: getFormat(latestSrc),
            gifs,
            createdAt: typeof c.createdAt === "number" ? c.createdAt : Date.now(),
            lastUpdated: typeof c.lastUpdated === "number" ? c.lastUpdated : Date.now(),
        });
    }
    return out;
}

function sortedCollections(): GifCollection[] {
    const sortType = Number(settings.store.collectionsSortType || SortingOptions.NAME);
    const sortOrder = settings.store.collectionsSortOrder === "desc" ? -1 : 1;
    return [...collections].sort((a, b) => {
        switch (sortType) {
            case SortingOptions.CREATION_DATE:
                return ((a.createdAt ?? 0) - (b.createdAt ?? 0)) * sortOrder;
            case SortingOptions.MODIFIED_DATE:
                return ((a.lastUpdated ?? 0) - (b.lastUpdated ?? 0)) * sortOrder;
            case SortingOptions.NAME:
            default:
                return stripPrefix(a.name).localeCompare(stripPrefix(b.name)) * sortOrder;
        }
    });
}

function saveCollections(): void {
    void DataStore.set(DATA_COLLECTION_NAME, collections);
}

function isCdnUrlExpired(url: string): boolean {
    if (
        !url?.startsWith("https://cdn.discordapp.com")
        && !url?.startsWith("https://media.discordapp.net")
        && !url?.startsWith("https://images-ext-1.discordapp.net")
        && !url?.startsWith("https://images-ext-2.discordapp.net")
    ) return false;
    try {
        const ex = new URL(url).searchParams.get("ex");
        if (!ex) return false;
        return parseInt(ex, 16) * 1000 < Date.now();
    } catch {
        return false;
    }
}

async function refreshExpiredUrls(): Promise<number> {
    const expired = new Set<string>();
    for (const col of collections) {
        for (const gif of col.gifs) {
            if (isCdnUrlExpired(gif.src)) expired.add(gif.src);
            if (isCdnUrlExpired(gif.url)) expired.add(gif.url);
        }
    }
    const urls = [...expired];
    if (!urls.length) return 0;

    const refreshedMap: Record<string, string> = {};
    for (let i = 0; i < urls.length; i += 50) {
        const res = await RestAPI.post<{ refreshed_urls?: Array<{ original: string; refreshed: string }> }>({
            url: "/attachments/refresh-urls",
            body: { attachment_urls: urls.slice(i, i + 50) },
        }).catch(() => undefined);
        if (res?.ok && Array.isArray(res.body?.refreshed_urls)) {
            for (const entry of res.body.refreshed_urls) {
                refreshedMap[entry.original] = entry.refreshed;
            }
        }
    }

    let updated = 0;
    for (const col of collections) {
        let colDirty = false;
        for (const gif of col.gifs) {
            const newSrc = refreshedMap[gif.src] ?? gif.src;
            const newUrl = refreshedMap[gif.url] ?? gif.url;
            if (newSrc !== gif.src || newUrl !== gif.url) {
                gif.src = newSrc;
                gif.url = newUrl;
                updated++;
                colDirty = true;
            }
        }
        if (colDirty) {
            const latest = col.gifs[col.gifs.length - 1]?.src ?? settings.store.defaultEmptyCollectionImage;
            col.src = latest;
            col.format = getFormat(latest);
            col.lastUpdated = Date.now();
        }
    }
    if (updated > 0) saveCollections();
    return updated;
}

async function extractGifFromEvent(event: Equicord.UiClickEvent): Promise<GifEntry | null> {
    const msg = event.channelId && event.messageId
        ? (MessageStore.getMessage(event.channelId, event.messageId) ?? await RestAPI.get<Record<string, any>[]>({
            url: `/channels/${event.channelId}/messages`,
            query: { around: event.messageId, limit: 1 },
        }).then(res => res.body?.find(m => m.id === event.messageId)).catch(() => undefined))
        : undefined;
    if (Array.isArray(msg?.embeds)) {
        for (const e of msg.embeds) {
            if (e?.image?.url || e?.image?.proxy_url) {
                const url = e.image.url || e.image.proxy_url;
                if (isAudioUrl(url)) continue;
                return {
                    id: makeId(settings.store.itemPrefix || "gc-item:"),
                    src: e.image.proxy_url || e.image.url,
                    url,
                    width: e.image.width || 256,
                    height: e.image.height || 256,
                    addedAt: Date.now(),
                };
            }
            if (e?.video?.proxy_url || e?.video?.url) {
                const provider = String(e?.provider?.name || "").toLowerCase();
                const url = (provider === "tenor" || provider === "klipy") && e.url ? e.url : (e.video.url || e.video.proxy_url);
                if (isAudioUrl(url)) continue;
                return {
                    id: makeId(settings.store.itemPrefix || "gc-item:"),
                    src: e.video.proxy_url || e.video.url,
                    url,
                    width: e.video.width || 256,
                    height: e.video.height || 256,
                    addedAt: Date.now(),
                };
            }
            if (e?.thumbnail?.proxy_url || e?.thumbnail?.url) {
                const url = e.thumbnail.url || e.thumbnail.proxy_url;
                if (isAudioUrl(url)) continue;
                return {
                    id: makeId(settings.store.itemPrefix || "gc-item:"),
                    src: e.thumbnail.proxy_url || e.thumbnail.url,
                    url,
                    width: e.thumbnail.width || 256,
                    height: e.thumbnail.height || 256,
                    addedAt: Date.now(),
                };
            }
        }
    }
    if (Array.isArray(msg?.attachments)) {
        for (const a of msg.attachments) {
            const ct = String(a?.content_type || "");
            const url = a?.url || a?.proxy_url;
            if (ct.startsWith("audio/") || (typeof url === "string" && isAudioUrl(url))) continue;
            if (typeof url === "string" && url) {
                return {
                    id: makeId(settings.store.itemPrefix || "gc-item:"),
                    src: a.proxy_url || a.url,
                    url: a.url || a.proxy_url,
                    width: a.width || 50,
                    height: a.height || 50,
                    addedAt: Date.now(),
                    channelId: event.channelId,
                    messageId: event.messageId,
                    attachmentId: a.id ? String(a.id) : undefined,
                };
            }
        }
    }
    if (event.value && /^https?:\/\/\S+$/i.test(event.value) && !isAudioUrl(event.value)) {
        return {
            id: makeId(settings.store.itemPrefix || "gc-item:"),
            src: event.value,
            url: event.value,
            width: 256,
            height: 256,
            addedAt: Date.now(),
        };
    }
    return null;
}

function addGifToTargetCollection(target: GifCollection, gif: GifEntry): boolean {
    if (settings.store.preventDuplicates && target.gifs.some(g => g.url === gif.url)) {
        showToast?.("This GIF is already in the collection", "danger");
        return false;
    }
    target.gifs.push(gif);
    target.src = gif.src;
    target.format = getFormat(gif.src);
    target.lastUpdated = Date.now();
    saveCollections();
    showToast?.(`Added GIF to "${stripPrefix(target.name)}"`, "success");
    return true;
}

function doImportCollections(): void {
    void pickJson().then(raw => {
        if (!raw) return;
        try {
            const parsed = JSON.parse(raw);
            const list = Array.isArray(parsed) ? parsed : Array.isArray(parsed?.collections) ? parsed.collections : null;
            if (!list) {
                showToast?.("Failed to import collections: Invalid collections format", "danger");
                return;
            }
            collections = normalizeCollections(list);
            saveCollections();
            syncContextMenus();
            showToast?.("Collections imported successfully.", "success");
        } catch (err) {
            showToast?.(`Failed to import collections: ${String(err)}`, "danger");
        }
    });
}

function syncContextMenus(): void {
    while (menuCleanups.length) menuCleanups.pop()?.();
    if (!started) return;

    const addDefaultHandler = async (event: Equicord.UiClickEvent) => {
        const gif = await extractGifFromEvent(event);
        if (!gif) {
            showToast?.("GifCollections: no GIF or image found on this message", "info");
            return;
        }
        const sorted = sortedCollections();
        let createdNew = false;
        const target = sorted[0] ?? (() => {
            createdNew = true;
            const created: GifCollection = {
                type: "Category",
                name: withPrefix("Favorites"),
                src: gif.src,
                format: getFormat(gif.src),
                gifs: [],
                createdAt: Date.now(),
                lastUpdated: Date.now(),
            };
            collections.push(created);
            return created;
        })();
        addGifToTargetCollection(target, gif);
        if (createdNew) syncContextMenus();
    };

    const copyLinkHandler = async (event: Equicord.UiClickEvent) => {
        const gif = await extractGifFromEvent(event);
        if (!gif) {
            showToast?.("GifCollections: no image link on this message", "info");
            return;
        }
        copyToClipboard?.(gif.url);
        showToast?.("Image link copied to clipboard", "success");
    };

    if (settings.store.showCopyImageLink) {
        menuCleanups.push(
            addContextMenuItem("message", {
                icon: "icons/Link.svg",
                id: "copy-image-link",
                label: "Copy Image Link",
                onClick(event) {
                    void copyLinkHandler(event);
                },
            }),
            addContextMenuItem("gif-picker", {
                icon: "icons/Link.svg",
                id: "copy-image-link",
                label: "Copy Image Link",
                onClick(event) {
                    void copyLinkHandler(event);
                },
            }),
        );
    }

    menuCleanups.push(
        addContextMenuItem("message", {
            icon: "icons/FolderPlus.svg",
            id: "add-to-collection",
            label: "Add To Collection",
            onClick(event) {
                void addDefaultHandler(event);
            },
        }),
        addContextMenuItem("gif-picker", {
            icon: "icons/FolderPlus.svg",
            id: "add-to-collection",
            label: "Add To Collection",
            onClick(event) {
                void addDefaultHandler(event);
            },
        }),
    );

    for (const col of sortedCollections().slice(0, 12)) {
        const displayName = stripPrefix(col.name);
        const colName = col.name;
        const addSpecificHandler = async (event: Equicord.UiClickEvent) => {
            const gif = await extractGifFromEvent(event);
            if (!gif) {
                showToast?.("GifCollections: no GIF or image found", "info");
                return;
            }
            const target = collections.find(c => c.name === colName);
            if (!target) return;
            addGifToTargetCollection(target, gif);
        };
        menuCleanups.push(
            addContextMenuItem("message", {
                icon: "icons/Folder.svg",
                id: `add-to-col-${displayName}`,
                label: `Add to ${displayName}`,
                onClick(event) {
                    void addSpecificHandler(event);
                },
            }),
            addContextMenuItem("gif-picker", {
                icon: "icons/Folder.svg",
                id: `add-to-col-${displayName}`,
                label: `Add to ${displayName}`,
                onClick(event) {
                    void addSpecificHandler(event);
                },
            }),
        );
    }
}

const settings = definePluginSettings({
    itemPrefix: {
        description: "The prefix for gif items.",
        type: OptionType.STRING,
        default: "gc-item:",
        restartNeeded: true,
    },
    collectionPrefix: {
        description: "The prefix for collections.",
        type: OptionType.STRING,
        default: "gc:",
        restartNeeded: true,
    },
    onlyShowCollections: {
        description: "Only show collections in the GIF picker.",
        type: OptionType.BOOLEAN,
        default: false,
        restartNeeded: true,
    },
    stopWarnings: {
        description: "Skip deletion confirmation dialogs.",
        type: OptionType.BOOLEAN,
        default: false,
    },
    showCopyImageLink: {
        description: "Show copy image link option in context menus.",
        type: OptionType.BOOLEAN,
        default: false,
        onChange() {
            syncContextMenus();
        },
    },
    preventDuplicates: {
        description: "Prevent adding the same GIF to a collection multiple times.",
        type: OptionType.BOOLEAN,
        default: false,
    },
    defaultEmptyCollectionImage: {
        description: "The image shown when a collection has no images.",
        type: OptionType.STRING,
        default: "https://c.tenor.com/YEG33HsLEaIAAAAC/parksandrec-oops.gif",
    },
    collectionsSortType: {
        description: "The type of sorting for collections.",
        type: OptionType.NUMBER,
        default: SortingOptions.NAME,
        hidden: true,
    },
    collectionsSortOrder: {
        description: "The order of sorting for collections.",
        type: OptionType.STRING,
        default: "asc",
        hidden: true,
    },
    collectionsSort: {
        type: OptionType.COMPONENT,
        description: "Decide how to sort collections.",
        render(): Equicord.UiNode {
            return {
                type: "card",
                gap: 8,
                bordered: true,
                children: [
                    { type: "heading", title: "Sort Collections", description: `Choose a sorting criteria for your ${collections.length} collection(s)` },
                    {
                        type: "row",
                        gap: 8,
                        children: [
                            {
                                type: "select",
                                id: "gifcol-sort-type",
                                value: String(settings.store.collectionsSortType || SortingOptions.NAME),
                                grow: true,
                                options: [
                                    { label: "Sort By: Name", value: String(SortingOptions.NAME) },
                                    { label: "Sort By: Creation Date", value: String(SortingOptions.CREATION_DATE) },
                                    { label: "Sort By: Modified Date", value: String(SortingOptions.MODIFIED_DATE) },
                                ],
                                action: "sort-type",
                            },
                            {
                                type: "select",
                                id: "gifcol-sort-order",
                                value: settings.store.collectionsSortOrder || "asc",
                                grow: true,
                                options: [
                                    { label: "Ascending", value: "asc" },
                                    { label: "Descending", value: "desc" },
                                ],
                                action: "sort-order",
                            },
                        ],
                    },
                ],
            };
        },
        onAction(action: string, value?: string) {
            if (action === "sort-type" && value) {
                const parsed = Number(value);
                if (parsed === SortingOptions.NAME || parsed === SortingOptions.CREATION_DATE || parsed === SortingOptions.MODIFIED_DATE) {
                    settings.store.collectionsSortType = parsed;
                }
            } else if (action === "sort-order" && (value === "asc" || value === "desc")) {
                settings.store.collectionsSortOrder = value;
            }
        },
    },
    importGifs: {
        type: OptionType.COMPONENT,
        description: "Import collections.",
        render(): Equicord.UiNode {
            return {
                type: "button",
                id: "import-gifs",
                label: "Import Collections",
                icon: "icons/Upload.svg",
                variant: "secondary",
                action: "import",
            };
        },
        onAction(action: string) {
            if (action !== "import") return;
            if (collections.length > 0) {
                confirmAction({
                    title: "Are you sure?",
                    body: "Importing collections will overwrite your current collections.",
                    confirmText: "Import",
                    onConfirm: doImportCollections,
                });
            } else {
                doImportCollections();
            }
        },
    },
    exportGifs: {
        type: OptionType.COMPONENT,
        description: "Export collections.",
        render(): Equicord.UiNode {
            return {
                type: "button",
                id: "export-gifs",
                label: "Export Collections",
                icon: "icons/Download.svg",
                variant: "secondary",
                action: "export",
            };
        },
        onAction(action: string) {
            if (action === "export") {
                void saveJson("gif-collections.json", JSON.stringify({ collections }, null, 4));
            }
        },
    },
    resetCollections: {
        type: OptionType.COMPONENT,
        description: "Reset collections.",
        render(): Equicord.UiNode {
            return {
                type: "button",
                id: "reset-gifs",
                label: "Reset Collections",
                icon: "icons/Trash.svg",
                variant: "danger",
                action: "reset",
            };
        },
        onAction(action: string) {
            if (action !== "reset") return;
            confirmAction({
                title: "Are you sure?",
                body: "Resetting collections will remove all your collections.",
                confirmText: "Reset",
                onConfirm() {
                    collections = [];
                    saveCollections();
                    syncContextMenus();
                    showToast?.("GifCollections: reset all collections", "success");
                },
            });
        },
    },
});

definePlugin({
    name: "GifCollections",
    description: "Allows you to create collections of gifs.",
    tags: ["Chat", "Emotes"],
    authors: [Devs.creations],
    settings,

    async start() {
        started = true;
        const saved = await DataStore.get<unknown>(DATA_COLLECTION_NAME);
        if (!started) return;
        collections = normalizeCollections(saved);
        syncContextMenus();
        void refreshExpiredUrls();
    },

    stop() {
        started = false;
        while (menuCleanups.length) menuCleanups.pop()?.();
    },
});
