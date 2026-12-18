import * as DataStore from "@api/DataStore";
import { sendGatewayPayload } from "@api/Gateway";
import { RestAPI } from "@api/RestAPI";
import { definePluginSettings } from "@api/Settings";
import * as Storage from "@api/Storage";
import { PresenceStore } from "@api/Stores";
import { getUserSetting, updateUserSettings } from "@api/UserSettings";
import { Devs } from "@utils/constants";
import { confirmAction } from "@utils/modal";
import { showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const enum ActivityType {
    PLAYING = 0,
    STREAMING = 1,
    LISTENING = 2,
    WATCHING = 3,
    COMPETING = 5,
}

const enum TimestampMode {
    NONE = 0,
    NOW = 1,
    TIME = 2,
    CUSTOM = 3,
}

interface RpcProfile {
    id: string;
    label: string;
    appID?: string;
    appName?: string;
    details?: string;
    detailsURL?: string;
    state?: string;
    stateURL?: string;
    type?: number;
    streamLink?: string;
    timestampMode?: number;
    startTime?: number;
    endTime?: number;
    imageBig?: string;
    imageBigURL?: string;
    imageBigTooltip?: string;
    imageSmall?: string;
    imageSmallURL?: string;
    imageSmallTooltip?: string;
    buttonOneText?: string;
    buttonOneURL?: string;
    buttonTwoText?: string;
    buttonTwoURL?: string;
    partySize?: number;
    partyMaxSize?: number;
}

const ACTIVITY_TYPE_LABELS: Record<number, string> = {
    [ActivityType.PLAYING]: "Playing",
    [ActivityType.STREAMING]: "Streaming",
    [ActivityType.LISTENING]: "Listening to",
    [ActivityType.WATCHING]: "Watching",
    [ActivityType.COMPETING]: "Competing in",
};

const resolvedAssetCache = new Map<string, string>();
let startTimestamp = Date.now();
let loopInterval: number | undefined;
let loopAnchor = 0;
let lastInjectedSignature: { name: string; appId: string; type: number } | null = null;
let validationError: string | null = null;
let active = false;

function getProfiles(): RpcProfile[] {
    const list = Storage.get<RpcProfile[]>("profiles", []);
    return Array.isArray(list) ? list : [];
}

function saveProfiles(list: RpcProfile[]): void {
    Storage.set("profiles", list as unknown as Equicord.Json);
}

function getSelectedId(): string {
    return Storage.get<string>("selectedProfileId", "");
}

function getActiveProfile(): RpcProfile | undefined {
    const list = getProfiles();
    const sel = getSelectedId();
    return list.find(p => p.id === sel) ?? list[0];
}

function makeProfileId(): string {
    return `rpc_${Date.now().toString(36)}_${Math.random().toString(36).slice(2, 8)}`;
}

function isAppIdValid(value: string): string | null {
    if (value && !/^\d{16,21}$/.test(value)) return "Application ID must be a valid Discord snowflake (16-21 digits).";
    return null;
}

function isUrlValid(value: string): string | null {
    if (value && !/^https?:\/\/.+/.test(value)) return "Must be a valid http(s) URL.";
    return null;
}

function isStreamLinkValid(value: string): string | null {
    if (value && !/https?:\/\/(www\.)?(twitch\.tv|youtube\.com)\/\w+/.test(value)) {
        return "Streaming link must be a valid Twitch or YouTube URL.";
    }
    if (value.length > 512) return "Streaming link must be at most 512 characters.";
    return null;
}

function isImageKeyValid(value: string): string | null {
    if (/https?:\/\/(cdn|media)\.discordapp\.(com|net)\//.test(value)) {
        return "Don't use a Discord link. Use a direct external image URL or application asset key.";
    }
    if (/https?:\/\/(?!i\.)?imgur\.com\//.test(value)) {
        return "Imgur link must be a direct image URL (https://i.imgur.com/...).";
    }
    if (/https?:\/\/(?!media\.)?tenor\.com\//.test(value)) {
        return "Tenor link must be a direct image URL (https://media.tenor.com/...).";
    }
    return null;
}

async function resolveExternalAsset(appId: string, rawKey: string): Promise<void> {
    if (!appId || appId === "0" || !/^https?:\/\//.test(rawKey)) return;
    const cacheKey = `${appId}:${rawKey}`;
    if (resolvedAssetCache.has(cacheKey)) return;
    try {
        const res = await RestAPI.post<Array<{ external_asset_path?: string }>>({
            url: `/applications/${encodeURIComponent(appId)}/external-assets`,
            body: { urls: [rawKey] },
        });
        if (!active) return;
        const path = Array.isArray(res.body) ? res.body[0]?.external_asset_path : undefined;
        if (path) {
            resolvedAssetCache.set(cacheKey, path.startsWith("mp:") ? path : `mp:${path}`);
            pushPresence();
        }
    } catch {
        // Fallback to raw asset key
    }
}

function resolveImageAssetSync(appId: string, rawKey: string): string {
    const cacheKey = `${appId}:${rawKey}`;
    const cached = resolvedAssetCache.get(cacheKey);
    if (cached) return cached;
    if (appId && appId !== "0" && /^https?:\/\//.test(rawKey)) {
        void resolveExternalAsset(appId, rawKey);
    }
    return rawKey;
}

function stopTimestampLoop(): void {
    if (loopInterval !== undefined) {
        clearInterval(loopInterval);
        loopInterval = undefined;
    }
    loopAnchor = 0;
}

function startTimestampLoop(): void {
    stopTimestampLoop();
    const prof = getActiveProfile();
    if (!prof || prof.timestampMode !== TimestampMode.CUSTOM || !prof.startTime || !prof.endTime) return;
    const duration = prof.endTime - prof.startTime;
    if (duration <= 0) return;

    loopAnchor = Date.now();
    loopInterval = setInterval(() => {
        if (Date.now() >= loopAnchor + duration) {
            loopAnchor = Date.now();
            pushPresence();
        }
    }, 1000);
}

function buildActivity(profile: RpcProfile | undefined): Record<string, any> | null {
    if (!profile || !profile.appName) return null;
    const applicationId = profile.appID || "0";
    const type = typeof profile.type === "number" ? profile.type : ActivityType.PLAYING;
    const act: Record<string, any> = {
        application_id: applicationId,
        name: profile.appName,
        type,
        flags: 1 << 0,
    };
    if (profile.details) act.details = profile.details;
    if (profile.detailsURL) act.details_url = profile.detailsURL;
    if (profile.state) act.state = profile.state;
    if (profile.stateURL) act.state_url = profile.stateURL;
    if (type === ActivityType.STREAMING && profile.streamLink) act.url = profile.streamLink;

    const tsMode = profile.timestampMode ?? (profile.startTime || profile.endTime ? TimestampMode.CUSTOM : TimestampMode.NONE);
    switch (tsMode) {
        case TimestampMode.NOW:
            act.timestamps = { start: startTimestamp };
            break;
        case TimestampMode.TIME: {
            const now = new Date();
            act.timestamps = {
                start: Date.now() - (now.getHours() * 3600 + now.getMinutes() * 60 + now.getSeconds()) * 1000,
            };
            break;
        }
        case TimestampMode.CUSTOM:
            if (profile.startTime || profile.endTime) {
                act.timestamps = {};
                if (profile.startTime && profile.endTime && profile.endTime > profile.startTime) {
                    const anchor = loopAnchor || Date.now();
                    act.timestamps.start = anchor;
                    act.timestamps.end = anchor + (profile.endTime - profile.startTime);
                } else {
                    if (profile.startTime) act.timestamps.start = profile.startTime;
                    if (profile.endTime) act.timestamps.end = profile.endTime;
                }
            }
            break;
        case TimestampMode.NONE:
        default:
            break;
    }

    const assets: Record<string, string> = {};
    if (profile.imageBig) {
        assets.large_image = resolveImageAssetSync(applicationId, profile.imageBig);
        if (profile.imageBigTooltip) assets.large_text = profile.imageBigTooltip;
        if (profile.imageBigURL) assets.large_url = profile.imageBigURL;
    }
    if (profile.imageSmall) {
        assets.small_image = resolveImageAssetSync(applicationId, profile.imageSmall);
        if (profile.imageSmallTooltip) assets.small_text = profile.imageSmallTooltip;
        if (profile.imageSmallURL) assets.small_url = profile.imageSmallURL;
    }
    if (Object.keys(assets).length > 0) act.assets = assets;

    if (profile.partySize && profile.partyMaxSize) {
        act.party = { size: [profile.partySize, profile.partyMaxSize] };
    }

    const buttons: string[] = [];
    const buttonUrls: string[] = [];
    if (profile.buttonOneText) {
        buttons.push(profile.buttonOneText);
        if (profile.buttonOneURL) buttonUrls.push(profile.buttonOneURL);
        if (profile.buttonTwoText) {
            buttons.push(profile.buttonTwoText);
            if (profile.buttonTwoURL) buttonUrls.push(profile.buttonTwoURL);
        }
    }
    if (buttons.length > 0) {
        act.buttons = buttons;
        if (buttonUrls.length > 0) {
            act.metadata = { button_urls: buttonUrls };
        }
    }
    return act;
}

function isPreviousCustomActivity(a: any): boolean {
    if (!a || typeof a !== "object") return false;
    if (a.id === "equicord-custom-rpc") return true;
    if (!lastInjectedSignature) return false;
    return (
        a.name === lastInjectedSignature.name &&
        a.type === lastInjectedSignature.type &&
        String(a.application_id ?? "0") === lastInjectedSignature.appId
    );
}

function pushPresence(disable = !settings.store.enablePresence): void {
    const st = PresenceStore.getStatus();
    const existing = Array.isArray(st?.activities) ? st.activities.filter(a => !isPreviousCustomActivity(a)) : [];
    const act = disable ? null : buildActivity(getActiveProfile());
    lastInjectedSignature = act
        ? { name: act.name, appId: String(act.application_id ?? "0"), type: act.type }
        : null;
    const activities = act ? [...existing, act] : existing;
    try {
        sendGatewayPayload(3, {
            status: st?.status || "online",
            since: null,
            activities,
            afk: false,
        });
    } catch {}
}

function updateActiveProfile(patch: Partial<RpcProfile>): void {
    const list = getProfiles();
    const current = getActiveProfile();
    if (!current) {
        const created: RpcProfile = { id: makeProfileId(), label: patch.appName || "New profile", type: ActivityType.PLAYING, ...patch };
        saveProfiles([created]);
        Storage.set("selectedProfileId", created.id);
    } else {
        saveProfiles(list.map(p => (p.id === current.id ? { ...p, ...patch } : p)));
    }
    startTimestampLoop();
    pushPresence();
}

function isSameActivity(a: any, b: Record<string, any>): boolean {
    if (!a || typeof a !== "object") return false;
    return (
        a.name === b.name &&
        a.type === b.type &&
        String(a.application_id ?? "0") === String(b.application_id ?? "0") &&
        (a.details ?? undefined) === (b.details ?? undefined) &&
        (a.state ?? undefined) === (b.state ?? undefined) &&
        (a.url ?? undefined) === (b.url ?? undefined) &&
        JSON.stringify(a.assets ?? null) === JSON.stringify(b.assets ?? null) &&
        JSON.stringify(a.buttons ?? null) === JSON.stringify(b.buttons ?? null) &&
        JSON.stringify(a.party ?? null) === JSON.stringify(b.party ?? null) &&
        JSON.stringify(a.timestamps ?? null) === JSON.stringify(b.timestamps ?? null)
    );
}

async function migrateLegacyPresets(): Promise<void> {
    try {
        const presets = await DataStore.get<Array<{ name: string; config: Partial<RpcProfile> & { enabled?: boolean; enablePresence?: boolean } }>>("CustomRPC_presets");
        if (!active || !Array.isArray(presets) || presets.length === 0) return;
        const existing = getProfiles();
        const migrated: RpcProfile[] = presets.map(({ name, config }) => {
            const { enabled: _e, enablePresence: _ep, ...rest } = config ?? {};
            return {
                ...rest,
                id: makeProfileId(),
                label: name || rest.appName || "Imported profile",
            };
        });
        saveProfiles([...existing, ...migrated]);
        if (!getSelectedId() && migrated[0]) {
            Storage.set("selectedProfileId", migrated[0].id);
        }
        await DataStore.del("CustomRPC_presets");
    } catch {
        // Ignore migration errors
    }
}

const settings = definePluginSettings({
    enablePresence: {
        type: OptionType.BOOLEAN,
        description: "Whether to show the presence",
        default: true,
        onChange(enabled) {
            if (enabled) startTimestampLoop();
            else stopTimestampLoop();
            pushPresence(!enabled);
        },
    },
    config: {
        type: OptionType.COMPONENT,
        description: "Configure CustomRPC profiles",
        render(): Equicord.UiNode {
            const profiles = getProfiles();
            const prof = getActiveProfile();
            const children: Equicord.UiNode[] = [];

            if (!settings.store.enablePresence) {
                children.push(
                    {
                        type: "notice",
                        icon: "icons/Warning.svg",
                        color: "warn",
                        text: "The \"Enable Presence\" setting is disabled, so your presence won't show.",
                    },
                    {
                        type: "row",
                        gap: 8,
                        children: [
                            { type: "button", id: "rpc-enable-presence", label: "Enable Presence", icon: "icons/CheckmarkSmall.svg", variant: "primary", size: "small", action: "enable-presence" },
                        ],
                    },
                );
            }

            if (getUserSetting<boolean>("show_current_game", true) === false) {
                children.push(
                    {
                        type: "notice",
                        icon: "icons/CircleError.svg",
                        color: "danger",
                        text: "Activity Sharing isn't enabled, so people won't be able to see your custom rich presence!",
                    },
                    {
                        type: "row",
                        gap: 8,
                        children: [
                            { type: "button", id: "rpc-enable-sharing", label: "Enable Activity Sharing", icon: "icons/CheckmarkSmall.svg", variant: "primary", size: "small", action: "enable-activity-sharing" },
                        ],
                    },
                );
            }

            if (validationError) {
                children.push({
                    type: "notice",
                    icon: "icons/CircleError.svg",
                    color: "danger",
                    text: validationError,
                });
            }

            if (profiles.length > 0) {
                children.push({
                    type: "select",
                    id: "rpc-profile-select",
                    value: prof?.id ?? "",
                    options: profiles.map(p => ({ label: p.label || p.appName || "Unnamed profile", value: p.id })),
                    action: "select-profile",
                });
            } else {
                children.push({
                    type: "text",
                    text: "No CustomRPC profile configured yet. Click Add Profile.",
                    color: "muted",
                });
            }

            children.push({
                type: "row",
                gap: 8,
                wrap: true,
                children: [
                    { type: "button", id: "add-profile", label: "Add Profile", icon: "icons/PlusSmall.svg", variant: "secondary", action: "add-profile" },
                    { type: "button", id: "push", label: "Apply Presence", icon: "icons/GameController.svg", variant: "primary", action: "push" },
                ],
            });

            if (prof) {
                const actType = prof.type ?? ActivityType.PLAYING;
                const tsMode = prof.timestampMode ?? TimestampMode.NONE;
                const previewAct = buildActivity(prof);
                const previewLines: Equicord.UiNode[] = previewAct
                    ? [
                        { type: "text", text: `${ACTIVITY_TYPE_LABELS[actType] ?? "Playing"} ${previewAct.name}`, weight: 600 },
                        ...(previewAct.details ? [{ type: "text" as const, text: String(previewAct.details), color: "muted" as const }] : []),
                        ...(previewAct.state
                            ? [{
                                type: "text" as const,
                                text: previewAct.party?.size
                                    ? `${previewAct.state} (${previewAct.party.size[0]} of ${previewAct.party.size[1]})`
                                    : String(previewAct.state),
                                color: "muted" as const,
                            }]
                            : []),
                    ]
                    : [{ type: "text", text: "Enter an Application Name to preview this presence.", color: "muted" }];

                children.push({
                    type: "card",
                    gap: 8,
                    padding: 12,
                    bordered: true,
                    children: [
                        { type: "heading", title: prof.label || prof.appName || "Profile Editor" },
                        ...previewLines,
                        { type: "divider" },
                        { type: "input", id: "rpc-label", value: prof.label ?? "", placeholder: "Profile name", action: "field:label" },
                        {
                            type: "select",
                            id: "rpc-type",
                            value: String(actType),
                            options: [
                                { label: "Playing", value: String(ActivityType.PLAYING) },
                                { label: "Streaming", value: String(ActivityType.STREAMING) },
                                { label: "Listening", value: String(ActivityType.LISTENING) },
                                { label: "Watching", value: String(ActivityType.WATCHING) },
                                { label: "Competing", value: String(ActivityType.COMPETING) },
                            ],
                            action: "field:type",
                        },
                        { type: "input", id: "rpc-app-id", value: prof.appID ?? "", placeholder: "Application ID (optional)", action: "field:appID" },
                        { type: "input", id: "rpc-app-name", value: prof.appName ?? "", placeholder: "Application Name (required)", action: "field:appName" },
                        { type: "input", id: "rpc-details", value: prof.details ?? "", placeholder: "Detail (line 1)", action: "field:details" },
                        { type: "input", id: "rpc-details-url", value: prof.detailsURL ?? "", placeholder: "Detail URL (optional)", action: "field:detailsURL" },
                        { type: "input", id: "rpc-state", value: prof.state ?? "", placeholder: "State (line 2)", action: "field:state" },
                        { type: "input", id: "rpc-state-url", value: prof.stateURL ?? "", placeholder: "State URL (optional)", action: "field:stateURL" },
                        ...(actType === ActivityType.STREAMING
                            ? [{ type: "input" as const, id: "rpc-stream", value: prof.streamLink ?? "", placeholder: "Stream Link (Twitch or YouTube)", action: "field:streamLink" }]
                            : []),
                        ...(actType === ActivityType.PLAYING
                            ? [
                                { type: "input" as const, id: "rpc-party-size", value: prof.partySize ? String(prof.partySize) : "", placeholder: "Party Size", action: "field:partySize" },
                                { type: "input" as const, id: "rpc-party-max", value: prof.partyMaxSize ? String(prof.partyMaxSize) : "", placeholder: "Maximum Party Size", action: "field:partyMaxSize" },
                            ]
                            : []),
                        { type: "divider" },
                        { type: "input", id: "rpc-img-big", value: prof.imageBig ?? "", placeholder: "Large Image URL/Key", action: "field:imageBig" },
                        { type: "input", id: "rpc-img-big-tip", value: prof.imageBigTooltip ?? "", placeholder: "Large Image Text", action: "field:imageBigTooltip" },
                        { type: "input", id: "rpc-img-big-url", value: prof.imageBigURL ?? "", placeholder: "Large Image Clickable URL", action: "field:imageBigURL" },
                        { type: "input", id: "rpc-img-small", value: prof.imageSmall ?? "", placeholder: "Small Image URL/Key", action: "field:imageSmall" },
                        { type: "input", id: "rpc-img-small-tip", value: prof.imageSmallTooltip ?? "", placeholder: "Small Image Text", action: "field:imageSmallTooltip" },
                        { type: "input", id: "rpc-img-small-url", value: prof.imageSmallURL ?? "", placeholder: "Small Image Clickable URL", action: "field:imageSmallURL" },
                        { type: "divider" },
                        { type: "input", id: "rpc-btn1-text", value: prof.buttonOneText ?? "", placeholder: "Button 1 Text (max 31 chars)", action: "field:buttonOneText" },
                        { type: "input", id: "rpc-btn1-url", value: prof.buttonOneURL ?? "", placeholder: "Button 1 URL", action: "field:buttonOneURL" },
                        { type: "input", id: "rpc-btn2-text", value: prof.buttonTwoText ?? "", placeholder: "Button 2 Text (max 31 chars)", action: "field:buttonTwoText" },
                        { type: "input", id: "rpc-btn2-url", value: prof.buttonTwoURL ?? "", placeholder: "Button 2 URL", action: "field:buttonTwoURL" },
                        { type: "divider" },
                        {
                            type: "select",
                            id: "rpc-ts-mode",
                            value: String(tsMode),
                            options: [
                                { label: "Timestamp: None", value: String(TimestampMode.NONE) },
                                { label: "Timestamp: Since Discord open", value: String(TimestampMode.NOW) },
                                { label: "Timestamp: Same as your current time", value: String(TimestampMode.TIME) },
                                { label: "Timestamp: Custom", value: String(TimestampMode.CUSTOM) },
                            ],
                            action: "field:timestampMode",
                        },
                        ...(tsMode === TimestampMode.CUSTOM
                            ? [
                                { type: "input" as const, id: "rpc-ts-start", value: prof.startTime ? String(prof.startTime) : "", placeholder: "Start Timestamp (ms)", action: "field:startTime" },
                                { type: "input" as const, id: "rpc-ts-end", value: prof.endTime ? String(prof.endTime) : "", placeholder: "End Timestamp (ms)", action: "field:endTime" },
                            ]
                            : []),
                        {
                            type: "row",
                            gap: 8,
                            children: [
                                { type: "button", id: "delete-profile", label: "Delete Profile", icon: "icons/Trash.svg", variant: "danger_secondary", action: "delete-profile" },
                            ],
                        },
                    ],
                });
            }

            return { type: "stack", gap: 8, children };
        },
        onAction(action: string, value?: string) {
            validationError = null;
            if (action === "enable-presence") {
                settings.store.enablePresence = true;
                startTimestampLoop();
                pushPresence(false);
                showToast?.("CustomRPC: presence enabled", "success");
                return;
            }
            if (action === "enable-activity-sharing") {
                void updateUserSettings({ show_current_game: true })
                    .then(() => showToast?.("Activity Sharing enabled.", "success"))
                    .catch(() => showToast?.("Failed to enable Activity Sharing.", "danger"));
                return;
            }
            if (action === "push") {
                pushPresence();
                showToast?.("CustomRPC: presence applied");
                return;
            }
            if (action === "add-profile") {
                const id = makeProfileId();
                const next: RpcProfile = { id, label: "New profile", type: ActivityType.PLAYING, timestampMode: TimestampMode.NONE };
                saveProfiles([...getProfiles(), next]);
                Storage.set("selectedProfileId", id);
                pushPresence();
                return;
            }
            if (action === "select-profile" && value) {
                Storage.set("selectedProfileId", value);
                startTimestampLoop();
                pushPresence();
                return;
            }
            if (action === "delete-profile") {
                const current = getActiveProfile();
                if (!current) return;
                confirmAction({
                    title: "Delete profile",
                    body: `Delete "${current.label || current.appName || "Unnamed profile"}"?`,
                    confirmText: "Delete",
                    onConfirm() {
                        const remaining = getProfiles().filter(p => p.id !== current.id);
                        saveProfiles(remaining);
                        Storage.set("selectedProfileId", remaining[0]?.id ?? "");
                        startTimestampLoop();
                        pushPresence();
                        showToast?.(`Deleted profile "${current.label || current.appName || "Unnamed profile"}".`, "info");
                    },
                });
                return;
            }
            if (!action.startsWith("field:")) return;
            const field = action.slice(6) as keyof RpcProfile;
            const raw = (value ?? "").trim();

            if (field === "type" || field === "timestampMode" || field === "partySize" || field === "partyMaxSize" || field === "startTime" || field === "endTime") {
                const num = raw ? parseInt(raw, 10) : 0;
                if (Number.isNaN(num) || num < 0) {
                    validationError = `${field} must be a non-negative number.`;
                    return;
                }
                updateActiveProfile({ [field]: num } as Partial<RpcProfile>);
                return;
            }

            if (field === "appID") {
                const err = isAppIdValid(raw);
                if (err) { validationError = err; return; }
            } else if (field === "appName" || field === "details" || field === "state" || field === "imageBigTooltip" || field === "imageSmallTooltip") {
                if (raw.length > 128) { validationError = `${field} must be at most 128 characters.`; return; }
            } else if (field === "buttonOneText" || field === "buttonTwoText") {
                if (raw.length > 31) { validationError = `${field} must be at most 31 characters.`; return; }
            } else if (field === "detailsURL" || field === "stateURL" || field === "imageBigURL" || field === "imageSmallURL" || field === "buttonOneURL" || field === "buttonTwoURL") {
                const err = isUrlValid(raw);
                if (err) { validationError = err; return; }
            } else if (field === "streamLink") {
                const err = isStreamLinkValid(raw);
                if (err) { validationError = err; return; }
            } else if (field === "imageBig" || field === "imageSmall") {
                const err = isImageKeyValid(raw);
                if (err) { validationError = err; return; }
            }

            updateActiveProfile({ [field]: raw || undefined } as Partial<RpcProfile>);
        },
    },
});

definePlugin({
    name: "CustomRPC",
    description: "Add a fully customisable Rich Presence (Game status) to your Discord profile",
    tags: ["Activity", "Customisation"],
    authors: [Devs.captain, Devs.AutumnVN, Devs.nin0dev, Devs.c0nnorgg],
    isVencord: true,
    settings,

    async start() {
        active = true;
        startTimestamp = Date.now();
        validationError = null;
        await migrateLegacyPresets();
        if (!active) return;
        startTimestampLoop();
        if (settings.store.enablePresence && getActiveProfile()?.appName) {
            pushPresence();
        }
    },

    stop() {
        active = false;
        stopTimestampLoop();
        if (lastInjectedSignature) {
            pushPresence(true);
        }
        lastInjectedSignature = null;
        validationError = null;
    },

    gateway: {
        READY() {
            if (settings.store.enablePresence && getActiveProfile()?.appName) {
                pushPresence();
            }
        },
    },

    gatewaySendBefore: {
        PRESENCE_UPDATE(d: Record<string, any>) {
            if (!settings.store.enablePresence) return;
            const act = buildActivity(getActiveProfile());
            if (!act) return;
            const list = Array.isArray(d.activities) ? d.activities.filter(a => !isPreviousCustomActivity(a)) : [];
            const alreadyExact = list.some(a => isSameActivity(a, act));
            if (!alreadyExact) {
                list.push(act);
                d.activities = list;
                lastInjectedSignature = { name: act.name, appId: String(act.application_id ?? "0"), type: act.type };
                return d;
            }
        },
    },
});
