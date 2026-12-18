import { pickJson, saveJson } from "@api/Files";
import { definePluginSettings } from "@api/Settings";
import * as Storage from "@api/Storage";
import { Devs, EquicordDevs } from "@utils/constants";
import { showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

type PackKind = "sticker" | "emoji";

type Pack = {
    id: string;
    kind?: PackKind;
    name: string;
    author?: string;
    stickers: string[];
};

type RecentSticker = {
    packId: string;
    packName: string;
    index: number;
    url: string;
};

const packsKey = "lineStickerPacks";
const recentKey = "MoreStickers:RecentStickers";
let packInput = "";
let htmlInput = "";
let selectedPack = "";
let busy = false;
let running = false;

function packs(): Pack[] {
    const raw = Storage.get<Pack[]>(packsKey, []);
    return Array.isArray(raw) ? raw : [];
}

function recentStickers(): RecentSticker[] {
    const raw = Storage.get<RecentSticker[]>(recentKey, []);
    return Array.isArray(raw) ? raw : [];
}

function removeRecentByPack(packId: string): void {
    Storage.set(recentKey, recentStickers().filter(r => r.packId !== packId));
}

function parsePackSource(value: string): { id: string; kind: PackKind } | null {
    const trimmed = value.trim();
    const stickerUrl = /^https:\/\/store\.line\.me\/stickershop\/product\/([a-z0-9]+)(?:\/[^?#]*)?(?:[?#].*)?$/i.exec(trimmed);
    if (stickerUrl) return { id: stickerUrl[1], kind: "sticker" };

    const emojiUrl = /^https:\/\/store\.line\.me\/emojishop\/product\/([a-z0-9]+)(?:\/[^?#]*)?(?:[?#].*)?$/i.exec(trimmed);
    if (emojiUrl) return { id: emojiUrl[1], kind: "emoji" };

    if (/^\d{1,18}$/.test(trimmed)) return { id: trimmed, kind: "sticker" };
    if (/^[a-f0-9]{16,32}$/i.test(trimmed)) return { id: trimmed, kind: "emoji" };
    return null;
}

function decodeHtml(text: string): string {
    return text.replace(/&(?:quot|amp|lt|gt|apos|#39|#34);/g, token => ({
        "&quot;": '"',
        "&amp;": "&",
        "&lt;": "<",
        "&gt;": ">",
        "&apos;": "'",
        "&#39;": "'",
        "&#34;": '"',
    })[token] ?? token);
}

function extractLineAssets(html: string, kind: PackKind): { name: string; author?: string; stickers: string[] } {
    const titleRe = kind === "emoji"
        ? /data-test=["']emoji-name-title["'][^>]*>([^<]+)/
        : /data-test=["']sticker-name-title["'][^>]*>([^<]+)/;
    const authorRe = kind === "emoji"
        ? /data-test=["']emoji-author["'][^>]*>([^<]+)/
        : /data-test=["']sticker-author["'][^>]*>([^<]+)/;

    const name = decodeHtml(titleRe.exec(html)?.[1]?.trim() || "");
    const author = decodeHtml(authorRe.exec(html)?.[1]?.trim() || "") || undefined;
    const assets = new Set<string>();

    for (const tag of html.matchAll(/<li\b[^>]+>/g)) {
        const raw = tag[0];
        const isItem = kind === "emoji"
            ? raw.includes("FnStickerPreviewItem") || /data-test=["']emoji-item["']/.test(raw)
            : /data-test=["']sticker-item["']/.test(raw) || raw.includes("FnStickerPreviewItem");
        if (!isItem) continue;
        const data = /\bdata-preview=(["'])(.*?)\1/.exec(raw)?.[2];
        if (!data) continue;
        try {
            const item = JSON.parse(decodeHtml(data));
            for (const candidate of [item.animationUrl, item.staticUrl, item.fallbackStaticUrl]) {
                if (typeof candidate === "string" && /^https:\/\/stickershop\.line-scdn\.net\//.test(candidate)) {
                    assets.add(candidate);
                    break;
                }
            }
        } catch {
            // Skip malformed preview entries without failing the entire pack.
        }
    }

    return { name, author, stickers: [...assets] };
}

async function install(value: string): Promise<void> {
    if (busy) return;
    const parsed = parsePackSource(value);
    if (!parsed) {
        showToast?.("Enter a LINE sticker/emoji pack ID or store.line.me URL.", "warning");
        return;
    }
    busy = true;
    try {
        const shop = parsed.kind === "emoji" ? "emojishop" : "stickershop";
        const reply = await fetch(`https://store.line.me/${shop}/product/${parsed.id}/en`);
        if (!running) return;
        if (!reply.ok) throw new Error(`HTTP ${reply.status}`);
        const html = await reply.text();
        if (!running) return;
        const extracted = extractLineAssets(html, parsed.kind);
        if (!extracted.stickers.length) throw new Error("No eligible stickers found");

        const packName = extracted.name || `LINE ${parsed.kind} pack ${parsed.id}`;
        const nextPack: Pack = {
            id: parsed.id,
            kind: parsed.kind,
            name: packName,
            author: extracted.author,
            stickers: extracted.stickers,
        };
        Storage.set(packsKey, [...packs().filter(p => p.id !== parsed.id), nextPack]);
        selectedPack = parsed.id;
        packInput = "";
        showToast?.(`Installed ${packName} (${extracted.stickers.length} stickers).`, "success");
    } catch {
        if (running) showToast?.("Could not load this LINE sticker pack.", "warning");
    } finally {
        busy = false;
    }
}

function installFromHtml(rawHtml: string): void {
    const trimmed = rawHtml.trim();
    if (!trimmed) {
        showToast?.("Paste LINE sticker/emoji page HTML first.", "warning");
        return;
    }
    const kind: PackKind = trimmed.includes('data-test="emoji-name-title"') || trimmed.includes("data-test='emoji-name-title'")
        ? "emoji"
        : "sticker";
    const extracted = extractLineAssets(trimmed, kind);
    if (!extracted.stickers.length) {
        showToast?.("No LINE stickers found in pasted HTML.", "warning");
        return;
    }
    const idMatch = /\/product\/([a-z0-9]+)/i.exec(trimmed);
    const id = idMatch?.[1] || `html-${Date.now()}`;
    const packName = extracted.name || `LINE ${kind} pack ${id}`;
    const nextPack: Pack = {
        id,
        kind,
        name: packName,
        author: extracted.author,
        stickers: extracted.stickers,
    };
    Storage.set(packsKey, [...packs().filter(p => p.id !== id), nextPack]);
    selectedPack = id;
    htmlInput = "";
    showToast?.(`Installed ${packName} (${extracted.stickers.length} stickers) from HTML.`, "success");
}

function normalizeImportedPack(raw: any): Pack | null {
    if (!raw || typeof raw !== "object") return null;
    const rawId = String(raw.id ?? "").replace(/^MoreStickers:Line:(?:Emoji-)?Pack:/i, "").trim();
    const name = String(raw.name ?? raw.title ?? rawId).trim();
    const author = typeof raw.author === "string"
        ? raw.author
        : typeof raw.author?.name === "string"
            ? raw.author.name
            : undefined;
    const list: string[] = [];
    if (Array.isArray(raw.stickers)) {
        for (const item of raw.stickers) {
            if (typeof item === "string" && item.startsWith("https://")) {
                list.push(item);
            } else if (item && typeof item.image === "string" && item.image.startsWith("https://")) {
                list.push(item.image);
            }
        }
    }
    if (!rawId || !list.length) return null;
    const kind: PackKind = raw.kind === "emoji" || String(raw.id ?? "").includes("Emoji-Pack") ? "emoji" : "sticker";
    return { id: rawId, kind, name: name || rawId, author, stickers: [...new Set(list)] };
}

async function importPacksFromFile(): Promise<void> {
    try {
        const text = await pickJson();
        if (!text || !running) return;
        const parsed = JSON.parse(text);
        const list = Array.isArray(parsed) ? parsed : [parsed];
        const imported = list.map(normalizeImportedPack).filter((p): p is Pack => p !== null);
        if (!imported.length) {
            showToast?.("No valid sticker packs found in JSON file.", "warning");
            return;
        }
        const byId = new Map(packs().map(p => [p.id, p]));
        for (const p of imported) byId.set(p.id, p);
        Storage.set(packsKey, [...byId.values()]);
        selectedPack = imported[imported.length - 1].id;
        showToast?.(`Imported ${imported.length} sticker pack(s).`, "success");
    } catch {
        showToast?.("Failed to import sticker pack file.", "danger");
    }
}

async function exportPacksToFile(): Promise<void> {
    const installed = packs();
    if (!installed.length) {
        showToast?.("No sticker packs to export.", "warning");
        return;
    }
    const payload = installed.map(pack => ({
        id: `MoreStickers:Line:${pack.kind === "emoji" ? "Emoji-Pack" : "Pack"}:${pack.id}`,
        title: pack.name,
        author: pack.author ? { name: pack.author } : undefined,
        logo: { id: `${pack.id}:logo`, image: pack.stickers[0], title: pack.name, stickerPackId: pack.id },
        stickers: pack.stickers.map((url, idx) => ({
            id: `MoreStickers:Line:Sticker:${pack.id}:${idx + 1}`,
            image: url,
            title: String(idx + 1),
            stickerPackId: pack.id,
        })),
    }));
    try {
        const saved = await saveJson("MoreStickers.stickerpacks.json", JSON.stringify(payload, null, 2));
        if (saved) showToast?.(`Exported ${installed.length} sticker pack(s).`, "success");
    } catch {
        showToast?.("Failed to export sticker packs.", "danger");
    }
}

const settings = definePluginSettings({
    promptToUpload: {
        type: OptionType.BOOLEAN,
        description: "Inserts the sticker into your chatbar instead of sending immediately",
        default: false,
    },
    packs: {
        type: OptionType.COMPONENT,
        description: "Packs",
        render(): Equicord.UiNode {
            const installed = packs();
            const selected = installed.find(pack => pack.id === selectedPack) ?? installed[0];
            return {
                type: "stack",
                gap: 8,
                children: [
                    {
                        type: "input",
                        id: "line-pack-input",
                        value: packInput,
                        placeholder: "LINE sticker/emoji store URL or pack ID",
                        action: "input",
                    },
                    {
                        type: "row",
                        gap: 8,
                        wrap: true,
                        children: [
                            {
                                type: "button",
                                id: "line-pack-install",
                                label: busy ? "Importing..." : "Import from URL/ID",
                                icon: "icons/Download.svg",
                                variant: "primary",
                                action: "install",
                                disabled: busy,
                            },
                            {
                                type: "button",
                                id: "line-pack-import-file",
                                label: "Import JSON File",
                                icon: "icons/Upload.svg",
                                variant: "secondary",
                                action: "import-file",
                            },
                            {
                                type: "button",
                                id: "line-pack-export-file",
                                label: "Export Packs",
                                icon: "icons/File.svg",
                                variant: "secondary",
                                action: "export-file",
                                disabled: installed.length === 0,
                            },
                        ],
                    },
                    {
                        type: "input",
                        id: "line-pack-html",
                        value: htmlInput,
                        placeholder: "Or paste LINE store HTML (for region-locked packs)",
                        action: "html-input",
                    },
                    {
                        type: "button",
                        id: "line-pack-install-html",
                        label: "Import from HTML",
                        icon: "icons/Download.svg",
                        variant: "secondary",
                        action: "install-html",
                    },
                    ...(selected
                        ? [
                            {
                                type: "select",
                                id: "line-pack-list",
                                value: selected.id,
                                action: "select",
                                options: installed.map(pack => ({
                                    label: `${pack.name} (${pack.stickers.length})`,
                                    value: pack.id,
                                })),
                            },
                            {
                                type: "text",
                                text: `${selected.stickers.length} stickers${selected.author ? ` by ${selected.author}` : ""}.`,
                                color: "muted",
                            },
                            {
                                type: "button",
                                id: "line-pack-remove",
                                label: "Remove selected pack",
                                icon: "icons/Trash.svg",
                                variant: "danger",
                                action: `remove:${selected.id}`,
                            },
                        ] as Equicord.UiNode[]
                        : [{
                            type: "text",
                            text: "No LINE sticker or emoji packs installed yet.",
                            color: "muted",
                        }] as Equicord.UiNode[]),
                ],
            };
        },
        onAction(action: string, value?: string) {
            if (action === "input") packInput = value ?? "";
            if (action === "html-input") htmlInput = value ?? "";
            if (action === "install") void install(packInput);
            if (action === "install-html") installFromHtml(htmlInput);
            if (action === "import-file") void importPacksFromFile();
            if (action === "export-file") void exportPacksToFile();
            if (action === "select" && value) selectedPack = value;
            if (action.startsWith("remove:")) {
                const removeId = action.slice(7);
                const remaining = packs().filter(pack => pack.id !== removeId);
                Storage.set(packsKey, remaining);
                removeRecentByPack(removeId);
                if (selectedPack === removeId) {
                    selectedPack = remaining[0]?.id ?? "";
                }
                showToast?.("Removed LINE sticker pack.", "info");
            }
        },
    },
});

definePlugin({
    name: "MoreStickers",
    description: "Adds sticker packs from other social media platforms. (e.g. LINE)",
    tags: ["Chat", "Emotes", "Media"],
    authors: [EquicordDevs.Leko, Devs.Arjix],
    settings,

    start() {
        running = true;
    },

    stop() {
        running = false;
    },
});
