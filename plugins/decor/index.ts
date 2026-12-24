import * as DataStore from "@api/DataStore";
import { definePluginSettings } from "@api/Settings";
import { UserStore } from "@api/Stores";
import { copyToClipboard } from "@utils/clipboard";
import { Devs } from "@utils/constants";
import { log } from "@utils/Logger";
import { confirmAction, openModal } from "@utils/modal";
import { openExternal, showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const DEFAULT_BASE_URL = "https://decor.fieryflames.dev";
const DEFAULT_CDN_URL = "https://ugc.decor.fieryflames.dev";
const DEFAULT_CLIENT_ID = "1096966363416899624";
const INVITE_KEY = "dXp2SdxDcP";
const AUTH_KEY = "decor-auth";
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
        log.error("failed to fetch decor config");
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
                else delete userDecorations[uid];
            }
        }
    } catch (e) {
        log.error("Failed to fetch Decor users", e);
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
    } catch (e) {
        log.error("Failed to fetch Decor decorations", e);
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
        if (!res.ok || !active) return;
        const list = await res.json<DecorPreset[]>();
        if (Array.isArray(list)) presets = list;
    } catch (e) {
        log.error("Failed to fetch Decor presets", e);
    }
}

async function selectDecoration(decoration: Decoration | null): Promise<void> {
    if (selectedDecoration === decoration) return;
    selectedDecoration = decoration;
    const boundary = `----KittycordDecor${Date.now().toString(36)}`;
    const body =
        `--${boundary}\r\n` +
        `Content-Disposition: form-data; name="hash"\r\n\r\n` +
        `${decoration?.hash ?? "null"}\r\n` +
        `--${boundary}--\r\n`;
    const meId = UserStore.getCurrentUser()?.id || "";
    if (meId) {
        if (decoration) userDecorations[meId] = decorationToAsset(decoration);
        else delete userDecorations[meId];
        fetchedAt.set(meId, Date.now());
    }
    try {
        await fetchAuthApi("/users/@me/decoration", {
            method: "PUT",
            headers: { "Content-Type": `multipart/form-data; boundary=${boundary}` },
            body,
        });
    } catch (e) {
        log.error("Failed to set Decor decoration", e);
    }
}

async function saveTokens(): Promise<void> {
    await DataStore.set(AUTH_KEY, { state: { tokens: authTokens }, version: 0 });
}

function openDecorOAuth(): void {
    const redirectUri = `${baseUrl()}/api/authorize`;
    const url = `https://discord.com/oauth2/authorize?client_id=${encodeURIComponent(clientId)}&response_type=code&scope=identify&redirect_uri=${encodeURIComponent(redirectUri)}`;
    openExternal?.(url);
}

function openChangeDecorationModal(): void {
    let trying: Decoration | null | undefined;
    void fetchOwnDecorations().then(() => modal.update({ body: render() }));
    void loadPresets().then(() => modal.update({ body: render() }));

    const tile = (key: string, selected: boolean, children: Equicord.UiNode[]): Equicord.UiNode => ({
        type: "stack",
        align: "center",
        justify: "center",
        width: 80,
        height: 80,
        radius: 8,
        border: true,
        active: selected,
        hover: true,
        action: `try:${key}`,
        children,
    });
    const decorationTile = (dec: Decoration, selected: boolean): Equicord.UiNode => tile(dec.hash, selected, [
        { type: "image", src: decorateUrl(decorationToAsset(dec)), size: 64 },
        ...(dec.reviewed === false ? [{ type: "badge" as const, text: "Pending review" }] : []),
    ]);

    const render = (): Equicord.UiNode => {
        const current = trying !== undefined ? trying : selectedDecoration;
        const presetHashes = new Set(presets.flatMap(p => (p.decorations ?? []).map(d => d.hash)));
        const own = ownDecorations.filter(d => !presetHashes.has(d.hash));
        const activePreset = presets.find(p => p.id === current?.presetId);
        const author = current?.authorId ? UserStore.getUser(current.authorId) : undefined;
        const meId = UserStore.getCurrentUser()?.id;

        const sections: Equicord.UiNode[] = [
            { type: "heading", title: "Your Decorations" },
            {
                type: "row",
                gap: 8,
                wrap: true,
                children: [
                    tile("none", current === null, [{ type: "text", text: "None", color: "muted" }]),
                    ...own.map(d => decorationTile(d, current?.hash === d.hash)),
                ],
            },
        ];
        for (const preset of presets) {
            sections.push(
                {
                    type: "row",
                    gap: 4,
                    align: "center",
                    children: [
                        { type: "stack", flexGrow: 1, children: [{ type: "heading", title: preset.name, description: preset.description || undefined }] },
                        ...(preset.authorIds ?? []).slice(0, 5).map(id => ({ type: "avatar" as const, userId: id, size: 16 })),
                    ],
                },
                {
                    type: "row",
                    gap: 8,
                    wrap: true,
                    children: (preset.decorations ?? []).map(d => decorationTile(d, current?.hash === d.hash)),
                },
            );
        }

        return {
            type: "row",
            gap: 16,
            align: "start",
            children: [
                { type: "scroll", flexGrow: 1, maxHeight: 480, gap: 8, children: sections },
                {
                    type: "stack",
                    gap: 8,
                    width: 200,
                    children: [
                        {
                            type: "stack",
                            align: "center",
                            children: [
                                { type: "avatar", userId: meId, size: 80 },
                                ...(current ? [{ type: "image" as const, src: decorateUrl(decorationToAsset(current)), size: 96 }] : []),
                            ],
                        },
                        ...(activePreset ? [{ type: "heading" as const, title: `Part of the ${activePreset.name} Preset` }] : []),
                        ...(current?.alt ? [{ type: "text" as const, text: current.alt, weight: 600 }] : []),
                        ...(current?.authorId ? [{ type: "text" as const, text: `Created by @${author?.global_name || author?.username || current.authorId}` }] : []),
                        ...(activePreset ? [{ type: "button" as const, id: "decor-copy-preset", label: "Copy Preset ID", action: "copy-preset" }] : []),
                    ],
                },
            ],
        };
    };
    const footer = (): Equicord.CustomModalFooterButton[] => [
        { label: "Discord Server", variant: "secondary", action: "discord-server" },
        { label: "Log Out", variant: "danger_secondary", action: "logout" },
        { label: "Cancel", variant: "secondary", action: "cancel" },
        { label: "Apply", variant: "primary", disabled: trying === undefined, action: "apply" },
    ];

    const modal = openModal({
        title: "Change Decoration",
        size: "lg",
        body: render(),
        footer: footer(),
        onAction(action) {
            if (action.startsWith("try:")) {
                const key = action.slice(4);
                const dec = key === "none" ? null : findDecorationByHash(key)?.decoration;
                if (dec === undefined || dec?.reviewed === false) return;
                trying = dec;
                modal.update({ body: render(), footer: footer() });
            } else if (action === "copy-preset") {
                const preset = presets.find(p => p.id === (trying !== undefined ? trying : selectedDecoration)?.presetId);
                if (!preset) return;
                copyToClipboard?.(preset.id);
                showToast?.("Copied to clipboard!", "success");
            } else if (action === "discord-server") {
                openExternal?.(`https://discord.gg/${INVITE_KEY}`);
            } else if (action === "logout") {
                confirmAction({
                    title: "Log Out",
                    body: "Are you sure you want to log out of Decor?",
                    confirmText: "Log Out",
                    onConfirm() {
                        const meId = UserStore.getCurrentUser()?.id;
                        if (meId) delete authTokens[meId];
                        ownDecorations = [];
                        selectedDecoration = null;
                        void saveTokens();
                        modal.close();
                    },
                });
            } else if (action === "cancel") {
                modal.close();
            } else if (action === "apply" && trying !== undefined) {
                void selectDecoration(trying);
                modal.close();
            }
        },
    });
}

const settings = definePluginSettings({
    changeDecoration: {
        type: OptionType.COMPONENT,
        render(): Equicord.UiNode {
            if (!active) return { type: "text", text: "Enable Decor and restart your client to change your avatar decoration." };
            const authorized = Boolean(getToken());
            return {
                type: "stack",
                gap: 8,
                children: [
                    {
                        type: "row",
                        gap: 4,
                        children: [
                            { type: "button", id: "decor-change", label: "Change Decoration", variant: "primary", size: "small", action: "change" },
                            ...(selectedDecoration && authorized
                                ? [{ type: "button" as const, id: "decor-remove", label: "Remove Decoration", variant: "secondary" as const, size: "small" as const, action: "remove" }]
                                : []),
                        ],
                    },
                    ...(authorized
                        ? []
                        : [{ type: "input" as const, id: "decor-token", value: "", placeholder: "Decor token", sensitive: true, action: "set-token" }]),
                ],
            };
        },
        onAction(action: string, value?: string) {
            const meId = UserStore.getCurrentUser()?.id || "";
            if (action === "change") {
                if (getToken()) openChangeDecorationModal();
                else openDecorOAuth();
            } else if (action === "remove") {
                void selectDecoration(null);
            } else if (action === "set-token" && meId) {
                const tok = (value ?? "").trim();
                if (!tok) return;
                authTokens[meId] = tok;
                void saveTokens();
                void fetchOwnDecorations();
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
        const saved = await DataStore.get<{ state?: { tokens?: Record<string, string> } } | string>(AUTH_KEY);
        if (!active) return;
        const persisted = typeof saved === "string" ? JSON.parse(saved) : saved;
        if (persisted?.state?.tokens) authTokens = { ...persisted.state.tokens };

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
        userDecorations = {};
        presets = [];
        ownDecorations = [];
        selectedDecoration = null;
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
