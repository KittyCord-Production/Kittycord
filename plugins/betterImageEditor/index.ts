import * as DataStore from "@api/DataStore";
import { pickJson, saveJson } from "@api/Files";
import { RestAPI } from "@api/RestAPI";
import { definePluginSettings } from "@api/Settings";
import { EquicordDevs } from "@utils/constants";
import { confirmAction } from "@utils/modal";
import { showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

type Kind = string;
type Group = "original" | "cropped";

interface CropState {
    zoomRatio: number;
    imageRotation: number;
    offsetRatio: { x: number; y: number; };
}

interface Entry {
    id: string;
    name: string;
    type?: string;
    kind: Kind;
    group: Group;
    sig: string;
    added: number;
    crop?: CropState;
    pinned?: boolean;
    used?: number;
    from?: string;
}

const INDEX = "index";
const FILENAME = "better-image-editor.json";
const libraryStore = DataStore.createStore("BetterImageEditor", "library");

const fileKey = (id: string) => `file:${id}`;
const thumbKey = (id: string) => `thumb:${id}`;
const historyKey = (kind: Kind) => `history:${kind}`;
const isDataUrl = (value: unknown): value is string => typeof value === "string" && value.startsWith("data:");
const isSig = (value: unknown): value is string => typeof value === "string" && /^\d+:[0-9a-f]{64}$/.test(value);

const EXTENSIONS: Record<string, string> = {
    "image/gif": "gif",
    "image/png": "png",
    "image/jpeg": "jpg",
    "image/webp": "webp",
};

const KIND_NAMES: Record<string, string> = {
    AVATAR: "avatars",
    BANNER: "banners",
    GUILD_ICON: "server icons",
    GUILD_BANNER: "server banners",
    SCHEDULED_EVENT_IMAGE: "event covers",
    HOME_HEADER: "home headers",
    AVATAR_DECORATION: "decorations",
    PERSONAL_WIDGET_COVER: "widget covers",
    PERSONAL_WIDGET_FIELD: "widget images",
};

const kindName = (kind: Kind) => KIND_NAMES[kind] ?? kind.toLowerCase().replace(/_/g, " ");
const croppedLabel = (kind: Kind) => `Cropped ${kindName(kind)}`;

let turn: Promise<unknown> = Promise.resolve();
let cachedIndex: Entry[] = [];
let appliedHistory: Record<string, (string | null)[]> = {};
let activeKind: Kind = "AVATAR";
let activeGroup: Group = "cropped";
let searchFilter = "";
let applyingFromLibrary = false;
let active = false;
let currentRunId = 0;

function queued<T>(work: () => Promise<T>): Promise<T> {
    const result = turn.then(work);
    turn = result.catch(() => { });
    return result;
}

function pluralise(count: number, word: string): string {
    return `${count} ${count === 1 ? word : `${word}s`}`;
}

function makeId(): string {
    return `${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 10)}`;
}

// Pure-JS SHA-256 (Boa-safe) so signatures match upstream's `<size>:<sha256hex>` format.
const SHA256_K = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

function sha256Hex(bytes: Uint8Array): string {
    const bitLen = bytes.length * 8;
    const paddedLen = Math.ceil((bytes.length + 9) / 64) * 64;
    const buf = new Uint8Array(paddedLen);
    buf.set(bytes);
    buf[bytes.length] = 0x80;
    const view = new DataView(buf.buffer);
    view.setUint32(paddedLen - 8, Math.floor(bitLen / 0x100000000), false);
    view.setUint32(paddedLen - 4, bitLen >>> 0, false);

    let h0 = 0x6a09e667, h1 = 0xbb67ae85, h2 = 0x3c6ef372, h3 = 0xa54ff53a;
    let h4 = 0x510e527f, h5 = 0x9b05688c, h6 = 0x1f83d9ab, h7 = 0x5be0cd19;
    const w = new Uint32Array(64);

    for (let off = 0; off < paddedLen; off += 64) {
        for (let i = 0; i < 16; i++) w[i] = view.getUint32(off + i * 4, false);
        for (let i = 16; i < 64; i++) {
            const s0 = ((w[i - 15] >>> 7) | (w[i - 15] << 25)) ^ ((w[i - 15] >>> 18) | (w[i - 15] << 14)) ^ (w[i - 15] >>> 3);
            const s1 = ((w[i - 2] >>> 17) | (w[i - 2] << 15)) ^ ((w[i - 2] >>> 19) | (w[i - 2] << 13)) ^ (w[i - 2] >>> 10);
            w[i] = (w[i - 16] + s0 + w[i - 7] + s1) >>> 0;
        }
        let a = h0, b = h1, c = h2, d = h3, e = h4, f = h5, g = h6, h = h7;
        for (let i = 0; i < 64; i++) {
            const S1 = ((e >>> 6) | (e << 26)) ^ ((e >>> 11) | (e << 21)) ^ ((e >>> 25) | (e << 7));
            const ch = (e & f) ^ (~e & g);
            const t1 = (h + S1 + ch + SHA256_K[i] + w[i]) >>> 0;
            const S0 = ((a >>> 2) | (a << 30)) ^ ((a >>> 13) | (a << 19)) ^ ((a >>> 22) | (a << 10));
            const maj = (a & b) ^ (a & c) ^ (b & c);
            const t2 = (S0 + maj) >>> 0;
            h = g; g = f; f = e; e = (d + t1) >>> 0;
            d = c; c = b; b = a; a = (t1 + t2) >>> 0;
        }
        h0 = (h0 + a) >>> 0; h1 = (h1 + b) >>> 0; h2 = (h2 + c) >>> 0; h3 = (h3 + d) >>> 0;
        h4 = (h4 + e) >>> 0; h5 = (h5 + f) >>> 0; h6 = (h6 + g) >>> 0; h7 = (h7 + h) >>> 0;
    }

    return [h0, h1, h2, h3, h4, h5, h6, h7].map(n => n.toString(16).padStart(8, "0")).join("");
}

function decodeDataUrlInfo(dataUrl: string): { mime: string; bytes: Uint8Array; } | null {
    const m = dataUrl.match(/^data:([^;,]+)?(?:;charset=[^;,]+)?(;base64)?,(.*)$/s);
    if (!m) return null;
    const mime = (m[1] || "image/png").toLowerCase();
    const isBase64 = Boolean(m[2]);
    const raw = m[3];
    if (isBase64) {
        try {
            const bin = atob(raw);
            const out = new Uint8Array(bin.length);
            for (let i = 0; i < bin.length; i++) out[i] = bin.charCodeAt(i);
            return { mime, bytes: out };
        } catch {
            return null;
        }
    }
    try {
        return { mime, bytes: new TextEncoder().encode(decodeURIComponent(raw)) };
    } catch {
        return null;
    }
}

function signatureForDataUrl(dataUrl: string): { mime: string; sig: string; } | null {
    const info = decodeDataUrlInfo(dataUrl);
    if (!info) return null;
    return { mime: info.mime, sig: `${info.bytes.length}:${sha256Hex(info.bytes)}` };
}

function byRecency(entries: Entry[]): Entry[] {
    return [...entries].sort((a, b) => (b.used ?? b.added) - (a.used ?? a.added));
}

function trim(entries: Entry[], limit: number): { kept: Entry[]; dropped: Entry[]; } {
    const counts = new Map<string, number>();
    const kept: Entry[] = [];
    const dropped: Entry[] = [];

    for (const entry of byRecency(entries)) {
        if (entry.pinned) {
            kept.push(entry);
            continue;
        }
        const shelf = `${entry.kind}:${entry.group}`;
        const nth = (counts.get(shelf) ?? 0) + 1;
        counts.set(shelf, nth);
        (nth <= limit ? kept : dropped).push(entry);
    }
    return { kept, dropped };
}

async function readIndex(): Promise<Entry[]> {
    const entries = await libraryStore.get<Entry[]>(INDEX);
    cachedIndex = Array.isArray(entries) ? entries : [];
    return cachedIndex;
}

async function writeIndex(entries: Entry[]): Promise<void> {
    cachedIndex = entries;
    await libraryStore.set(INDEX, entries);
}

async function forgetBlobs(ids: string[]): Promise<void> {
    if (!ids.length) return;
    await libraryStore.delMany(ids.flatMap(id => [fileKey(id), thumbKey(id)]));
}

function recordApplied(kind: Kind, id: string | null): Promise<void> {
    return queued(async () => {
        const worn = (await libraryStore.get<(string | null)[]>(historyKey(kind))) ?? [];
        if (worn[0] === id) {
            appliedHistory[kind] = worn;
            return;
        }
        const next = [id, ...worn.filter(seen => seen !== id)].slice(0, 5);
        appliedHistory[kind] = next;
        await libraryStore.set(historyKey(kind), next);
    });
}

function addDataUrl(dataUrl: string, kind: Kind, group: Group, limit: number, nameHint?: string): Promise<Entry | null> {
    return queued(async () => {
        const sigInfo = signatureForDataUrl(dataUrl);
        if (!sigInfo) return null;
        const { mime, sig } = sigInfo;
        const stored = await readIndex();
        const sameShelf = (entry: Entry) => entry.kind === kind && entry.group === group;

        const known = stored.find(entry => sameShelf(entry) && entry.sig === sig);
        if (known) {
            known.used = Date.now();
            await writeIndex(byRecency(stored));
            return known;
        }

        const id = makeId();
        const ext = EXTENSIONS[mime] ?? "png";
        const name = nameHint || `${kind.toLowerCase()}-${new Date().toISOString().slice(0, 10)}.${ext}`;
        await libraryStore.setMany([[fileKey(id), dataUrl], [thumbKey(id), dataUrl]]);

        const entry: Entry = { id, name, type: mime, kind, group, sig, added: Date.now() };
        const { kept, dropped } = trim([entry, ...stored], limit);
        await writeIndex(kept);
        await forgetBlobs(dropped.map(other => other.id));
        return entry;
    });
}

function forget(id: string): Promise<void> {
    return queued(async () => {
        await writeIndex((await readIndex()).filter(entry => entry.id !== id));
        await forgetBlobs([id]);
    });
}

function togglePin(id: string): Promise<void> {
    return queued(async () => {
        const entries = await readIndex();
        const entry = entries.find(item => item.id === id);
        if (!entry) return;
        entry.pinned = !entry.pinned;
        await writeIndex(entries);
    });
}

function touch(id: string): Promise<void> {
    return queued(async () => {
        const entries = await readIndex();
        const entry = entries.find(item => item.id === id);
        if (!entry) return;
        entry.used = Date.now();
        await writeIndex(byRecency(entries));
    });
}

function clearLibraryStore(): Promise<void> {
    return queued(async () => {
        await libraryStore.clear();
        cachedIndex = [];
        appliedHistory = {};
    });
}

function forgetCrops(): Promise<number> {
    return queued(async () => {
        const entries = await readIndex();
        const framed = entries.filter(entry => entry.crop);
        for (const entry of framed) delete entry.crop;
        await writeIndex(entries);
        return framed.length;
    });
}

async function exportAll(): Promise<string> {
    const entries = await readIndex();
    const pictures: Array<Entry & { file: string; thumb: string; }> = [];
    for (const entry of entries) {
        const [file, thumb] = await Promise.all([
            libraryStore.get<string>(fileKey(entry.id)),
            libraryStore.get<string>(thumbKey(entry.id)),
        ]);
        if (!isDataUrl(file) || !isDataUrl(thumb)) continue;
        pictures.push({ ...entry, file, thumb });
    }
    return JSON.stringify({ format: "BetterImageEditor", version: 2, pictures }, null, 4);
}

function importAll(json: string, limit: number): Promise<number> {
    const parsed = JSON.parse(json);
    if (parsed?.format !== "BetterImageEditor" || !Array.isArray(parsed.pictures)) {
        throw new Error("that file is not a picture library");
    }

    const sigById = new Map<string, string>(
        parsed.pictures
            .filter((p: any) => p && typeof p.id === "string" && typeof p.sig === "string")
            .map((p: Entry) => [p.id, p.sig]),
    );

    return queued(async () => {
        const entries = await readIndex();
        const known = new Set(entries.map(e => `${e.kind}:${e.group}:${e.sig}`));
        const imported: Entry[] = [];

        try {
            for (const raw of parsed.pictures) {
                if (!raw || typeof raw !== "object") continue;
                const { file, thumb, ...picture } = raw as Record<string, any>;
                if (
                    typeof picture.name !== "string"
                    || typeof picture.kind !== "string"
                    || typeof picture.sig !== "string"
                    || typeof picture.added !== "number"
                    || (picture.group !== "original" && picture.group !== "cropped")
                    || !isDataUrl(file)
                    || !isDataUrl(thumb)
                ) {
                    continue;
                }
                const shelfKey = `${picture.kind}:${picture.group}:${picture.sig}`;
                if (known.has(shelfKey)) continue;

                const id = makeId();
                known.add(shelfKey);
                await libraryStore.setMany([[fileKey(id), file], [thumbKey(id), thumb]]);
                imported.push({
                    id,
                    name: picture.name,
                    type: typeof picture.type === "string" ? picture.type : undefined,
                    kind: picture.kind,
                    group: picture.group,
                    sig: picture.sig,
                    added: picture.added,
                    crop: picture.crop && typeof picture.crop === "object" ? picture.crop : undefined,
                    pinned: typeof picture.pinned === "boolean" ? picture.pinned : undefined,
                    used: typeof picture.used === "number" ? picture.used : undefined,
                    from: isSig(picture.from) ? picture.from : sigById.get(picture.from),
                });
            }
        } catch (err) {
            await forgetBlobs(imported.map(e => e.id));
            throw err;
        }

        const { kept, dropped } = trim([...entries, ...imported], limit);
        await writeIndex(kept);
        await forgetBlobs(dropped.map(e => e.id));
        return kept.filter(entry => imported.includes(entry)).length;
    });
}

async function applyEntryToProfile(entry: Entry): Promise<void> {
    const dataUrl = await libraryStore.get<string>(fileKey(entry.id));
    if (!isDataUrl(dataUrl)) {
        showToast?.("That picture is missing", "critical");
        return;
    }
    applyingFromLibrary = true;
    try {
        if (entry.kind === "AVATAR") {
            await RestAPI.patch({ url: "/users/@me", body: { avatar: dataUrl } });
        } else if (entry.kind === "BANNER") {
            await RestAPI.patch({ url: "/users/@me/profile", body: { banner: dataUrl } });
        } else {
            showToast?.(`Only personal avatars and banners can be applied directly (${kindName(entry.kind)}).`, "info");
            return;
        }
        await touch(entry.id);
        await recordApplied(entry.kind, entry.id);
        showToast?.(`Applied "${entry.name}" as your ${entry.kind === "AVATAR" ? "avatar" : "banner"}.`, "success");
    } catch (err) {
        console.error("[BetterImageEditor] could not apply picture", err);
        showToast?.("Could not apply that picture", "critical");
    } finally {
        applyingFromLibrary = false;
    }
}

async function exportLibrary(): Promise<void> {
    try {
        const content = await exportAll();
        const saved = await saveJson(FILENAME, content);
        if (saved) {
            showToast?.("Exported your picture library", "success");
        }
    } catch (err) {
        console.error("[BetterImageEditor] could not export the library", err);
        showToast?.("Could not export your pictures", "critical");
    }
}

async function importLibrary(): Promise<void> {
    try {
        const json = await pickJson();
        if (!json) return;
        const added = await importAll(json, settings.store.librarySize);
        showToast?.(
            added ? `Added ${pluralise(added, "picture")}` : "Nothing new in that file",
            "success",
        );
    } catch (err) {
        console.error("[BetterImageEditor] could not import the library", err);
        showToast?.("Could not read that file", "critical");
    }
}

function handleCapturedImage(dataUrl: string, kind: Kind, trackApplied: boolean): void {
    if (applyingFromLibrary || !settings.store.saveCropped) return;
    const run = () => {
        void addDataUrl(dataUrl, kind, "cropped", settings.store.librarySize)
            .then(entry => {
                if (entry && trackApplied) {
                    return recordApplied(kind, entry.id);
                }
            })
            .catch(err => console.error("[BetterImageEditor] could not keep the cropped copy", err));
    };

    if (!settings.store.askBeforeSavingCropped) {
        run();
        return;
    }

    confirmAction({
        title: "Keep the cropped copy?",
        body: `It goes on the ${croppedLabel(kind).toLowerCase()} shelf, next to your originals.`,
        confirmText: "Keep",
        onConfirm: run,
    });
}

const settings = definePluginSettings({
    librarySize: {
        type: OptionType.SLIDER,
        description: "How many pictures to keep on each shelf.",
        markers: [6, 12, 24, 48, 100],
        default: 24,
    },
    rememberCrop: {
        type: OptionType.BOOLEAN,
        description: "Restore the zoom and position you last used for a picture.",
        default: true,
    },
    forgetFraming: {
        type: OptionType.COMPONENT,
        description: "Drop every remembered crop and open each picture the way Discord would.",
        render(): Equicord.UiNode {
            return {
                type: "button",
                id: "bie-forget",
                label: "Forget remembered framing",
                tooltip: "Clear remembered zoom and position for all saved pictures",
                icon: "icons/Crop.svg",
                variant: "secondary",
                action: "forget-framing",
            };
        },
        onAction(action: string) {
            if (action !== "forget-framing") return;
            confirmAction({
                title: "Forget every remembered crop?",
                body: "Your pictures stay. Each one opens unframed from now on, until you crop it again.",
                confirmText: "Forget",
                onConfirm() {
                    void forgetCrops()
                        .then(count => showToast?.(
                            count ? `Forgot the framing on ${pluralise(count, "picture")}` : "Nothing was framed",
                            "success",
                        ))
                        .catch(err => console.error("[BetterImageEditor] could not forget the remembered crops", err));
                },
            });
        },
    },
    saveCropped: {
        type: OptionType.BOOLEAN,
        description: "Keep a copy of each picture after you crop it.",
        default: true,
    },
    askBeforeSavingCropped: {
        type: OptionType.BOOLEAN,
        description: "Ask first, instead of keeping the cropped copy automatically.",
        default: false,
    },
    transfer: {
        type: OptionType.COMPONENT,
        description: "Carry your pictures, and how each one is framed, to another device.",
        render(): Equicord.UiNode {
            const shelfEntries = cachedIndex
                .filter(entry => entry.kind === activeKind && entry.group === activeGroup)
                .sort((a, b) => Number(!!b.pinned) - Number(!!a.pinned) || (b.used ?? b.added) - (a.used ?? a.added));
            const needle = searchFilter.trim().toLowerCase();
            const shown = needle
                ? shelfEntries.filter(entry => entry.name.toLowerCase().includes(needle))
                : shelfEntries;
            const wornId = appliedHistory[activeKind]?.[0] ?? null;
            const prevId = appliedHistory[activeKind]?.[1] ?? null;
            const putBackEntry = prevId ? cachedIndex.find(e => e.id === prevId) ?? null : null;

            return {
                type: "stack",
                gap: 8,
                children: [
                    {
                        type: "row",
                        gap: 8,
                        children: [
                            {
                                type: "button",
                                id: "bie-export",
                                label: "Export to a file",
                                tooltip: "Export saved pictures and crops as JSON",
                                icon: "icons/CloudDownload.svg",
                                variant: "secondary",
                                action: "export",
                            },
                            {
                                type: "button",
                                id: "bie-import",
                                label: "Import from a file",
                                tooltip: "Import saved pictures and crops from JSON",
                                icon: "icons/CloudUpload.svg",
                                variant: "secondary",
                                action: "import",
                            },
                        ],
                    },
                    {
                        type: "card",
                        gap: 6,
                        padding: 8,
                        bordered: true,
                        children: [
                            {
                                type: "row",
                                gap: 6,
                                wrap: true,
                                justify: "between",
                                children: [
                                    {
                                        type: "select",
                                        id: "bie-kind",
                                        value: activeKind,
                                        options: [
                                            { label: "Avatars", value: "AVATAR" },
                                            { label: "Banners", value: "BANNER" },
                                            { label: "Server Icons", value: "GUILD_ICON" },
                                            { label: "Server Banners", value: "GUILD_BANNER" },
                                        ],
                                        action: "set-kind",
                                    },
                                    {
                                        type: "row",
                                        gap: 6,
                                        children: [
                                            {
                                                type: "button",
                                                id: "bie-tab-original",
                                                label: "Originals",
                                                icon: "icons/Image.svg",
                                                variant: activeGroup === "original" ? "primary" : "secondary",
                                                size: "small",
                                                action: "set-group:original",
                                            },
                                            {
                                                type: "button",
                                                id: "bie-tab-cropped",
                                                label: croppedLabel(activeKind),
                                                icon: "icons/Crop.svg",
                                                variant: activeGroup === "cropped" ? "primary" : "secondary",
                                                size: "small",
                                                action: "set-group:cropped",
                                            },
                                        ],
                                    },
                                ],
                            },
                            ...(putBackEntry ? [{
                                type: "button" as const,
                                id: "bie-put-back",
                                label: `Put back the last one (${putBackEntry.name})`,
                                icon: "icons/Retry.svg",
                                variant: "secondary" as const,
                                size: "small" as const,
                                action: `apply:${putBackEntry.id}`,
                            }] : []),
                            ...(shelfEntries.length > 12 ? [{
                                type: "input" as const,
                                id: "bie-search",
                                value: searchFilter,
                                placeholder: "Search saved pictures",
                                action: "search",
                            }] : []),
                            {
                                type: "text",
                                text: needle
                                    ? `${shown.length} of ${shelfEntries.length} (${cachedIndex.length} total saved)`
                                    : `${shelfEntries.length} kept (${cachedIndex.length} total saved)`,
                                color: "muted",
                            },
                            ...(shown.length === 0
                                ? [{
                                    type: "text" as const,
                                    text: shelfEntries.length
                                        ? "Nothing here matches that"
                                        : activeGroup === "original"
                                            ? "Pictures you pick, paste or drop land here"
                                            : "Pictures you crop land here",
                                    color: "muted" as const,
                                }]
                                : shown.slice(0, 12).map((entry): Equicord.UiNode => ({
                                    type: "row",
                                    gap: 6,
                                    justify: "between",
                                    children: [
                                        {
                                            type: "text",
                                            text: `${entry.pinned ? "📌 " : ""}${entry.name}${entry.id === wornId ? " (wearing)" : ""}${entry.crop ? " · framed" : ""}`,
                                        },
                                        {
                                            type: "row",
                                            gap: 4,
                                            children: [
                                                ...((entry.kind === "AVATAR" || entry.kind === "BANNER") ? [{
                                                    type: "button" as const,
                                                    id: `bie-apply-${entry.id}`,
                                                    label: "Apply",
                                                    tooltip: `Apply ${entry.name}`,
                                                    icon: "icons/CheckmarkSmall.svg",
                                                    variant: "secondary" as const,
                                                    size: "small" as const,
                                                    action: `apply:${entry.id}`,
                                                }] : []),
                                                {
                                                    type: "button",
                                                    id: `bie-pin-${entry.id}`,
                                                    label: entry.pinned ? "Unpin" : "Pin",
                                                    tooltip: entry.pinned
                                                        ? "Pinned, so it never drops off the shelf"
                                                        : "Pin so it never drops off the shelf",
                                                    icon: "icons/Pin.svg",
                                                    active: Boolean(entry.pinned),
                                                    variant: "secondary",
                                                    size: "small",
                                                    action: `pin:${entry.id}`,
                                                },
                                                {
                                                    type: "button",
                                                    id: `bie-remove-${entry.id}`,
                                                    label: "Remove",
                                                    tooltip: `Remove ${entry.name}`,
                                                    icon: "icons/Trash.svg",
                                                    variant: "danger_secondary",
                                                    color: "danger",
                                                    size: "small",
                                                    action: `remove:${entry.id}`,
                                                },
                                            ],
                                        },
                                    ],
                                }))),
                        ],
                    },
                ],
            };
        },
        onAction(action: string, value?: string) {
            if (action === "export") {
                void exportLibrary();
                return;
            }
            if (action === "import") {
                void importLibrary();
                return;
            }
            if (action === "set-kind" && typeof value === "string") {
                activeKind = value;
                searchFilter = "";
                return;
            }
            if (action === "set-group:original") {
                activeGroup = "original";
                return;
            }
            if (action === "set-group:cropped") {
                activeGroup = "cropped";
                return;
            }
            if (action === "search") {
                searchFilter = value ?? "";
                return;
            }
            if (action.startsWith("pin:")) {
                const id = action.slice(4);
                void togglePin(id).catch(err => console.error("[BetterImageEditor] could not pin that picture", err));
                return;
            }
            if (action.startsWith("apply:")) {
                const id = action.slice(6);
                const entry = cachedIndex.find(item => item.id === id);
                if (entry) void applyEntryToProfile(entry);
                return;
            }
            if (action.startsWith("remove:")) {
                const id = action.slice(7);
                const entry = cachedIndex.find(item => item.id === id);
                if (!entry) return;
                confirmAction({
                    title: "Remove this picture?",
                    body: `${entry.name} goes from your saved pictures, along with the crop remembered for it.`,
                    confirmText: "Remove",
                    onConfirm() {
                        void forget(id).catch(err => console.error("[BetterImageEditor] could not remove that picture", err));
                    },
                });
            }
        },
    },
    clearLibrary: {
        type: OptionType.COMPONENT,
        description: "Throw away every picture you have saved.",
        render(): Equicord.UiNode {
            return {
                type: "button",
                id: "bie-clear",
                label: "Clear saved pictures",
                tooltip: "Delete all saved pictures and remembered crops",
                icon: "icons/Trash.svg",
                variant: "danger_secondary",
                color: "danger",
                action: "clear-library",
            };
        },
        onAction(action: string) {
            if (action !== "clear-library") return;
            confirmAction({
                title: "Clear saved pictures?",
                body: "Every picture you have saved here goes, along with the crop remembered for each one. Discord's own archive and your current avatar and banner are not touched.",
                confirmText: "Clear",
                onConfirm() {
                    void clearLibraryStore()
                        .then(() => showToast?.("Cleared saved pictures", "success"))
                        .catch(err => console.error("[BetterImageEditor] could not clear the library", err));
                },
            });
        },
    },
});

const SELF_PROFILE_RE = /^\/users\/@me(?:\/profile)?(?:\?|$)/;
const GUILD_MEMBER_SELF_RE = /^\/guilds\/\d+\/members\/@me(?:\?|$)/;
const GUILD_PATCH_RE = /^\/guilds\/\d+(?:\?|$)/;

definePlugin({
    name: "BetterImageEditor",
    description: "Keeps a shelf of your pictures in the avatar and banner editor, and remembers how you cropped each one.",
    authors: [EquicordDevs.heart_menace],
    settings,

    async start() {
        active = true;
        const runId = ++currentRunId;
        const entries = await libraryStore.get<Entry[]>(INDEX);
        if (!active || runId !== currentRunId) return;
        cachedIndex = Array.isArray(entries) ? entries : [];
        const [avatarHist, bannerHist] = await Promise.all([
            libraryStore.get<(string | null)[]>(historyKey("AVATAR")),
            libraryStore.get<(string | null)[]>(historyKey("BANNER")),
        ]);
        if (!active || runId !== currentRunId) return;
        if (Array.isArray(avatarHist)) appliedHistory.AVATAR = avatarHist;
        if (Array.isArray(bannerHist)) appliedHistory.BANNER = bannerHist;
    },

    stop() {
        active = false;
        currentRunId++;
        cachedIndex = [];
        appliedHistory = {};
        searchFilter = "";
    },

    onBeforeRestRequest(request) {
        if (request.method !== "PATCH" || !request.body || typeof request.body !== "object") return;
        const body = request.body as Record<string, unknown>;

        if (SELF_PROFILE_RE.test(request.url)) {
            if (isDataUrl(body.avatar) && body.avatar.startsWith("data:image/")) {
                handleCapturedImage(body.avatar, "AVATAR", true);
            }
            if (isDataUrl(body.banner) && body.banner.startsWith("data:image/")) {
                handleCapturedImage(body.banner, "BANNER", true);
            }
            return;
        }

        if (GUILD_MEMBER_SELF_RE.test(request.url)) {
            if (isDataUrl(body.avatar) && body.avatar.startsWith("data:image/")) {
                handleCapturedImage(body.avatar, "AVATAR", false);
            }
            if (isDataUrl(body.banner) && body.banner.startsWith("data:image/")) {
                handleCapturedImage(body.banner, "BANNER", false);
            }
            return;
        }

        if (GUILD_PATCH_RE.test(request.url)) {
            if (isDataUrl(body.icon) && body.icon.startsWith("data:image/")) {
                handleCapturedImage(body.icon, "GUILD_ICON", false);
            }
            if (isDataUrl(body.banner) && body.banner.startsWith("data:image/")) {
                handleCapturedImage(body.banner, "GUILD_BANNER", false);
            }
        }
    },
});
