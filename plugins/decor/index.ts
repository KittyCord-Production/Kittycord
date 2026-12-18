import * as DataStore from "@api/DataStore";
import { definePluginSettings } from "@api/Settings";
import { UserStore } from "@api/Stores";
import { copyToClipboard } from "@utils/clipboard";
import { Devs } from "@utils/constants";
import { confirmAction } from "@utils/modal";
import { openExternal, showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const DEFAULT_BASE_URL = "https://decor.fieryflames.dev";
const DEFAULT_CDN_URL = "https://ugc.decor.fieryflames.dev";
const DEFAULT_CLIENT_ID = "1096966363416899624";
const INVITE_KEY = "dXp2SdxDcP";
const GUIDELINES_URL = "https://github.com/decor-discord/.github/blob/main/GUIDELINES.md";
const CACHE_KEY = "Decor_usersCache";
const AUTH_KEY = "decor-auth-tokens";
const DECORATION_FETCH_COOLDOWN = 1000 * 60 * 60 * 4; // 4 hours

interface Decoration {
    hash: string;
    animated?: boolean;
    alt?: string | null;
    authorId?: string | null;
    reviewed?: boolean | null;
    presetId?: string | null;
}

interface DecorPreset {
    id: string;
    name: string;
    description: string | null;
    decorations: Decoration[];
    authorIds?: string[];
}

let userDecorations: Record<string, string> = {};
const fetchedAt = new Map<string, number>();
const fetchQueue = new Set<string>();
let fetchTimer: number | undefined;
let cdnUrl = DEFAULT_CDN_URL;
let clientId = DEFAULT_CLIENT_ID;
let presets: DecorPreset[] = [];
let ownDecorations: Decoration[] = [];
let selectedDecoration: Decoration | null = null;
let selectedHash = "";
let authTokens: Record<string, string> = {};
let active = false;

function baseUrl(): string {
    return (settings.store.baseUrl || DEFAULT_BASE_URL).replace(/\/+$/, "");
}

function decorationToAsset(dec: Pick<Decoration, "hash" | "animated">): string {
    if (dec.hash.startsWith("a_")) return dec.hash;
    return `${dec.animated ? "a_" : ""}${dec.hash}`;
}

function decorateUrl(asset: string, canAnimate = true): string {
    const parts = asset.split("_");
    if (asset.startsWith("a_") && !canAnimate) parts.shift();
    return `${cdnUrl}/${encodeURIComponent(parts.join("_"))}.png`;
}

function getToken(): string {
    const meId = UserStore.getCurrentUser()?.id || "";
    return meId ? (authTokens[meId] || "") : "";
}

function findDecorationByHash(hash: string): { decoration: Decoration; preset?: DecorPreset } | null {
    const own = ownDecorations.find(d => d.hash === hash || decorationToAsset(d) === hash);
    if (own) return { decoration: own };
    for (const preset of presets) {
        const dec = (preset.decorations ?? []).find(d => d.hash === hash || decorationToAsset(d) === hash);
        if (dec) return { decoration: dec, preset };
    }
    return null;
}

async function fetchAuthApi(path: string, init?: Equicord.FetchInit): Promise<Equicord.FetchResponse> {
    const token = getToken();
    if (!token) throw new Error("Not authorized with Decor");
    const res = await fetch(`${baseUrl()}/api${path}`, {
        ...init,
        headers: {
            ...(init?.headers ?? {}),
            Authorization: `Bearer ${token}`,
        },
    });
    if (!res.ok) {
        const text = await res.text().catch(() => "");
        throw new Error(text || `HTTP ${res.status}`);
    }
    return res;
}

async function loadConfig(): Promise<void> {
    try {
        const response = await fetch(`${baseUrl()}/api/config`);
        if (!response.ok || !active) return;
        const config = await response.json<{ CDN_URL?: string; CLIENT_ID?: string }>();
        if (config.CDN_URL && /^https:\/\//i.test(config.CDN_URL)) {
            cdnUrl = config.CDN_URL.replace(/\/+$/, "");
        }
        if (config.CLIENT_ID && /^\d{16,21}$/.test(config.CLIENT_ID)) {
            clientId = config.CLIENT_ID;
        }
    } catch {
        // Retain defaults when offline.
    }
}

async function fetchDecorUsers(ids: string[]): Promise<void> {
    if (!ids.length) return;
    try {
        const res = await fetch(`${baseUrl()}/api/users?ids=${encodeURIComponent(JSON.stringify(ids))}`);
        if (!res.ok || !active) return;
        const map = await res.json<Record<string, string | null>>();
        if (map && typeof map === "object") {
            const now = Date.now();
            for (const uid of ids) {
                fetchedAt.set(uid, now);
                const asset = map[uid];
                if (typeof asset === "string" && asset) userDecorations[uid] = asset;
                else if (asset === null) delete userDecorations[uid];
            }
            await DataStore.set(CACHE_KEY, userDecorations);
        }
    } catch {
        // Offline / unreachable
    }
}

async function fetchOwnDecorations(): Promise<void> {
    if (!getToken() || !active) return;
    try {
        const [listRes, curRes] = await Promise.all([
            fetchAuthApi("/users/@me/decorations"),
            fetchAuthApi("/users/@me/decoration"),
        ]);
        if (!active) return;
        const list = await listRes.json<Decoration[]>();
        const current = await curRes.json<Decoration | null>();
        ownDecorations = Array.isArray(list) ? list : [];
        selectedDecoration = current && typeof current === "object" && current.hash ? current : null;
        const meId = UserStore.getCurrentUser()?.id || "";
        if (meId) {
            if (selectedDecoration) userDecorations[meId] = decorationToAsset(selectedDecoration);
            else delete userDecorations[meId];
            await DataStore.set(CACHE_KEY, userDecorations);
        }
        if (!selectedHash && selectedDecoration?.hash) {
            selectedHash = selectedDecoration.hash;
        } else if (!selectedHash && ownDecorations[0]?.hash) {
            selectedHash = ownDecorations[0].hash;
        }
    } catch {
        // Token may be expired or offline
    }
}

function queueUserFetch(userId: string, force = false): void {
    if (!userId || !active) return;
    const last = fetchedAt.get(userId);
    if (!force && last && Date.now() - last < DECORATION_FETCH_COOLDOWN) return;
    fetchQueue.add(userId);
    if (fetchTimer === undefined) {
        fetchTimer = setTimeout(() => {
            fetchTimer = undefined;
            const batch = [...fetchQueue];
            fetchQueue.clear();
            if (batch.length) void fetchDecorUsers(batch);
        }, 300);
    }
}

async function loadPresets(): Promise<void> {
    try {
        const res = await fetch(`${baseUrl()}/api/decorations/presets`);
        if (!res.ok || !active) {
            showToast?.("Failed to load Decor presets.", "warning");
            return;
        }
        const list = await res.json<DecorPreset[]>();
        if (Array.isArray(list)) {
            presets = list;
            if (!selectedHash && list[0]?.decorations?.[0]?.hash) {
                selectedHash = list[0].decorations[0].hash;
            }
            showToast?.(`Loaded ${list.length} Decor preset packs.`, "success");
        }
    } catch {
        showToast?.("Could not reach Decor API.", "danger");
    }
}

async function equipDecoration(hashOrNull: string | null): Promise<void> {
    const token = getToken();
    if (!token) {
        showToast?.("Set your Decor authorization token first to change your decoration.", "warning");
        return;
    }

    const found = hashOrNull ? findDecorationByHash(hashOrNull) : null;
    if (found?.decoration.reviewed === false) {
        showToast?.("That decoration is still pending review and cannot be equipped yet.", "warning");
        return;
    }

    const rawHash = found ? found.decoration.hash : (hashOrNull ? hashOrNull.replace(/^a_/, "") : null);
    const boundary = `----KittycordDecor${Date.now().toString(36)}`;
    const body =
        `--${boundary}\r\n` +
        `Content-Disposition: form-data; name="hash"\r\n\r\n` +
        `${rawHash ?? "null"}\r\n` +
        `--${boundary}--\r\n`;
    try {
        await fetchAuthApi("/users/@me/decoration", {
            method: "PUT",
            headers: {
                "Content-Type": `multipart/form-data; boundary=${boundary}`,
            },
            body,
        });
        const meId = UserStore.getCurrentUser()?.id || "";
        if (meId) {
            if (rawHash) {
                const asset = found ? decorationToAsset(found.decoration) : hashOrNull!;
                userDecorations[meId] = asset;
                selectedDecoration = found?.decoration ?? { hash: rawHash };
            } else {
                delete userDecorations[meId];
                selectedDecoration = null;
            }
            await DataStore.set(CACHE_KEY, userDecorations);
        }
        showToast?.(rawHash ? "Decor avatar decoration updated." : "Decor avatar decoration removed.", "success");
    } catch (e: any) {
        showToast?.(`Failed to update Decor decoration: ${e?.message || "request failed"}`, "danger");
    }
}

async function deleteOwnDecoration(hash: string): Promise<void> {
    const token = getToken();
    if (!token) {
        showToast?.("Authorize with Decor before deleting a decoration.", "warning");
        return;
    }
    try {
        await fetchAuthApi(`/decorations/${encodeURIComponent(hash)}`, { method: "DELETE" });
        ownDecorations = ownDecorations.filter(d => d.hash !== hash);
        if (selectedDecoration?.hash === hash) {
            selectedDecoration = null;
            const meId = UserStore.getCurrentUser()?.id || "";
            if (meId) {
                delete userDecorations[meId];
                await DataStore.set(CACHE_KEY, userDecorations);
            }
        }
        if (selectedHash === hash) selectedHash = "";
        showToast?.("Deleted Decor decoration.", "success");
    } catch (e: any) {
        showToast?.(`Failed to delete decoration: ${e?.message || "request failed"}`, "danger");
    }
}

function openDecorOAuth(): void {
    const redirectUri = `${baseUrl()}/api/authorize`;
    const url = `https://discord.com/oauth2/authorize?client_id=${encodeURIComponent(clientId)}&response_type=code&scope=identify&redirect_uri=${encodeURIComponent(redirectUri)}`;
    openExternal?.(url);
    showToast?.("Opened Decor authorization in browser.", "info");
}

const settings = definePluginSettings({
    changeDecoration: {
        type: OptionType.COMPONENT,
        description: "Manage your Decor avatar decoration",
        render(): Equicord.UiNode {
            const meId = UserStore.getCurrentUser()?.id || "";
            const current = meId ? userDecorations[meId] : undefined;
            const authorized = Boolean(getToken());
            const presetHashes = new Set(presets.flatMap(p => (p.decorations ?? []).map(d => d.hash)));
            const personalDecorations = ownDecorations.filter(d => !presetHashes.has(d.hash));

            const pickerOptions: Array<{ label: string; value: string }> = [];
            for (const dec of personalDecorations) {
                const pending = dec.reviewed === false ? " [Pending review]" : "";
                pickerOptions.push({
                    label: `Your Decorations: ${dec.alt || dec.hash}${pending}`,
                    value: dec.hash,
                });
            }
            for (const preset of presets) {
                for (const dec of preset.decorations ?? []) {
                    pickerOptions.push({
                        label: `${preset.name}: ${dec.alt || dec.hash}`,
                        value: dec.hash,
                    });
                }
            }

            const chosen = selectedHash ? findDecorationByHash(selectedHash) : null;
            const isOwnChosen = Boolean(chosen && chosen.decoration.authorId === meId && meId);
            const hasPendingReview = ownDecorations.some(d => d.reviewed === false);

            const children: Equicord.UiNode[] = [
                {
                    type: "text",
                    text: current
                        ? `Current Decor decoration: ${selectedDecoration?.alt ? `${selectedDecoration.alt} (${current})` : current}`
                        : "No Decor decoration set (or not fetched yet).",
                    color: current ? "text" : "muted",
                },
                ...(hasPendingReview
                    ? [{
                        type: "notice" as const,
                        icon: "icons/CircleInformation.svg",
                        color: "info" as const,
                        text: "You have a decoration pending review. Join Decor's Discord server to receive review updates.",
                    }]
                    : []),
                {
                    type: "row",
                    gap: 8,
                    wrap: true,
                    children: [
                        { type: "button", id: "decor-refresh", label: "Refresh", icon: "icons/Refresh.svg", variant: "secondary", action: "refresh" },
                        { type: "button", id: "decor-presets", label: "Load Presets", icon: "icons/Sparkles.svg", variant: "primary", action: "load-presets" },
                        ...(current
                            ? [
                                { type: "button" as const, id: "decor-copy", label: "Copy CDN URL", icon: "icons/Copy.svg", variant: "secondary" as const, action: "copy-current" },
                                { type: "button" as const, id: "decor-copy-hash", label: "Copy Hash", icon: "icons/Copy.svg", variant: "secondary" as const, action: "copy-hash" },
                                { type: "button" as const, id: "decor-open", label: "Preview", icon: "icons/LinkExternalSmall.svg", variant: "secondary" as const, action: "open-current" },
                                { type: "button" as const, id: "decor-remove", label: "Remove Decoration", icon: "icons/Trash.svg", variant: "danger_secondary" as const, action: "remove" },
                            ]
                            : []),
                    ],
                },
            ];

            if (pickerOptions.length > 0) {
                const effectiveSelected = pickerOptions.some(o => o.value === selectedHash)
                    ? selectedHash
                    : pickerOptions[0].value;
                children.push(
                    {
                        type: "select",
                        id: "decor-preset-select",
                        value: effectiveSelected,
                        options: pickerOptions.slice(0, 80),
                        action: "select-preset",
                    },
                    {
                        type: "row",
                        gap: 8,
                        wrap: true,
                        children: [
                            {
                                type: "button",
                                id: "decor-equip",
                                label: "Equip Selected",
                                icon: "icons/ImageSparkle.svg",
                                variant: "positive",
                                disabled: chosen?.decoration.reviewed === false,
                                action: "equip-selected",
                            },
                            ...(chosen?.preset
                                ? [{
                                    type: "button" as const,
                                    id: "decor-copy-preset",
                                    label: "Copy Preset ID",
                                    icon: "icons/Copy.svg",
                                    variant: "secondary" as const,
                                    action: "copy-preset-id",
                                }]
                                : []),
                            ...(isOwnChosen
                                ? [{
                                    type: "button" as const,
                                    id: "decor-delete-own",
                                    label: "Delete Own Decoration",
                                    icon: "icons/Trash.svg",
                                    variant: "danger" as const,
                                    action: "delete-selected",
                                }]
                                : []),
                        ],
                    },
                );
            }

            children.push(
                { type: "divider" },
                {
                    type: "input",
                    id: "decor-token",
                    value: getToken(),
                    placeholder: "Decor Bearer token (for equipping/managing your decorations)",
                    action: "set-token",
                },
                {
                    type: "row",
                    gap: 8,
                    wrap: true,
                    children: [
                        { type: "button", id: "decor-oauth", label: "Authorize in Browser", icon: "icons/LinkExternalSmall.svg", variant: "secondary", size: "small", action: "authorize" },
                        { type: "button", id: "decor-discord", label: "Discord Server", icon: "icons/Group.svg", variant: "secondary", size: "small", action: "open-discord" },
                        { type: "button", id: "decor-guidelines", label: settings.store.agreedToGuidelines ? "Guidelines (Agreed)" : "Review Guidelines", icon: "icons/BookCheck.svg", variant: "secondary", size: "small", action: "guidelines" },
                        ...(authorized
                            ? [{ type: "button" as const, id: "decor-logout", label: "Log Out", icon: "icons/DoorExit.svg", variant: "danger_secondary" as const, size: "small" as const, action: "logout" }]
                            : []),
                    ],
                },
            );

            return { type: "stack", gap: 8, children };
        },
        onAction(action: string, value?: string) {
            const meId = UserStore.getCurrentUser()?.id || "";
            if (action === "refresh" && meId) {
                void Promise.all([fetchDecorUsers([meId]), fetchOwnDecorations()]).then(() =>
                    showToast?.("Decor: refreshed current user.", "info"),
                );
            } else if (action === "load-presets") {
                void loadPresets();
            } else if (action === "select-preset" && value) {
                selectedHash = value;
            } else if (action === "equip-selected" && selectedHash) {
                void equipDecoration(selectedHash);
            } else if (action === "remove") {
                void equipDecoration(null);
            } else if (action === "delete-selected" && selectedHash) {
                const targetHash = selectedHash;
                const target = findDecorationByHash(targetHash)?.decoration;
                confirmAction({
                    title: "Delete Decoration",
                    body: `Are you sure you want to delete ${target?.alt || targetHash}?`,
                    confirmText: "Delete",
                    onConfirm() {
                        void deleteOwnDecoration(targetHash);
                    },
                });
            } else if (action === "copy-current" && meId && userDecorations[meId]) {
                copyToClipboard?.(decorateUrl(userDecorations[meId], true));
                showToast?.("Copied Decor CDN URL.", "success");
            } else if (action === "copy-hash") {
                const hash = selectedHash || (meId ? userDecorations[meId] : "");
                if (hash) {
                    copyToClipboard?.(hash.replace(/^a_/, ""));
                    showToast?.("Copied decoration hash.", "success");
                }
            } else if (action === "copy-preset-id" && selectedHash) {
                const preset = findDecorationByHash(selectedHash)?.preset;
                if (preset) {
                    copyToClipboard?.(preset.id);
                    showToast?.(`Copied preset ID: ${preset.id}`, "success");
                }
            } else if (action === "open-current" && meId && userDecorations[meId]) {
                openExternal?.(decorateUrl(userDecorations[meId], true));
            } else if (action === "set-token" && meId) {
                const tok = (value ?? "").trim();
                if (tok) authTokens[meId] = tok;
                else delete authTokens[meId];
                void DataStore.set(AUTH_KEY, authTokens);
                if (tok) void fetchOwnDecorations();
                else {
                    ownDecorations = [];
                    selectedDecoration = null;
                }
            } else if (action === "authorize") {
                openDecorOAuth();
            } else if (action === "open-discord") {
                openExternal?.(`https://discord.gg/${INVITE_KEY}`);
            } else if (action === "guidelines") {
                confirmAction({
                    title: "Hold on — Decor Guidelines",
                    body: `By submitting a decoration, you agree to the Decor guidelines (${GUIDELINES_URL}). Not reading these guidelines may get your account suspended from creating more decorations in the future.`,
                    confirmText: "Agree & Open Guidelines",
                    onConfirm() {
                        settings.store.agreedToGuidelines = true;
                        openExternal?.(GUIDELINES_URL);
                        showToast?.("Marked Decor guidelines as agreed.", "success");
                    },
                });
            } else if (action === "logout" && meId) {
                confirmAction({
                    title: "Log Out",
                    body: "Are you sure you want to log out of Decor?",
                    confirmText: "Log Out",
                    onConfirm() {
                        delete authTokens[meId];
                        ownDecorations = [];
                        selectedDecoration = null;
                        void DataStore.set(AUTH_KEY, authTokens);
                        showToast?.("Logged out of Decor.", "info");
                    },
                });
            }
        },
    },
    baseUrl: {
        type: OptionType.STRING,
        hidden: true,
        description: "Decor api url",
        default: DEFAULT_BASE_URL,
    },
    agreedToGuidelines: {
        type: OptionType.BOOLEAN,
        description: "Agreed to guidelines",
        hidden: true,
        default: false,
    },
});

definePlugin({
    name: "Decor",
    description: "Create and use your own custom avatar decorations, or pick your favorite from the presets.",
    tags: ["Appearance", "Customisation"],
    authors: [Devs.FieryFlames],
    isVencord: true,
    isModified: true,
    settings,

    async start() {
        active = true;
        const [saved, savedTokens] = await Promise.all([
            DataStore.get<Record<string, string>>(CACHE_KEY),
            DataStore.get<Record<string, string>>(AUTH_KEY),
        ]);
        if (!active) return;

        if (saved && typeof saved === "object") userDecorations = { ...saved };
        if (savedTokens && typeof savedTokens === "object") authTokens = { ...savedTokens };

        await loadConfig();
        if (!active) return;
        const meId = UserStore.getCurrentUser()?.id;
        if (meId) {
            queueUserFetch(meId, true);
            if (getToken()) void fetchOwnDecorations();
        }
    },

    stop() {
        active = false;
        if (fetchTimer !== undefined) {
            clearTimeout(fetchTimer);
            fetchTimer = undefined;
        }
        fetchQueue.clear();
        fetchedAt.clear();
        presets = [];
        ownDecorations = [];
        selectedDecoration = null;
        selectedHash = "";
        cdnUrl = DEFAULT_CDN_URL;
        clientId = DEFAULT_CLIENT_ID;
    },

    gateway: {
        READY() {
            const meId = UserStore.getCurrentUser()?.id;
            if (meId) {
                ownDecorations = [];
                selectedDecoration = null;
                queueUserFetch(meId, true);
                if (getToken()) void fetchOwnDecorations();
            }
        },
        MESSAGE_CREATE(data) {
            if (data?.author?.id) queueUserFetch(String(data.author.id));
        },
        MESSAGE_UPDATE(data) {
            if (data?.author?.id) queueUserFetch(String(data.author.id));
        },
        GUILD_MEMBER_ADD(data) {
            if (data?.user?.id) queueUserFetch(String(data.user.id));
        },
        USER_UPDATE(data) {
            if (data?.id) queueUserFetch(String(data.id));
        },
    },
});
