import * as DataStore from "@api/DataStore";
import { sendGatewayPayload } from "@api/Gateway";
import { RestAPI } from "@api/RestAPI";
import { definePluginSettings, PlainSettings, SettingsStore } from "@api/Settings";
import { PresenceStore } from "@api/Stores";
import { getUserSettingLazy } from "@api/UserSettings";
import { Devs } from "@utils/constants";
import { log } from "@utils/Logger";
import { confirmAction } from "@utils/modal";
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

const LEGACY_KEYS = [
    "appID", "appName", "details", "detailsURL",
    "state", "stateURL", "type", "streamLink",
    "timestampMode", "startTime", "endTime", "imageBig",
    "imageBigURL", "imageBigTooltip", "imageSmall", "imageSmallURL",
    "imageSmallTooltip", "buttonOneText", "buttonOneURL", "buttonTwoText",
    "buttonTwoURL", "partySize", "partyMaxSize",
] as const;

const resolvedAssetCache = new Map<string, string>();
const ShowCurrentGame = getUserSettingLazy<boolean>("status", "showCurrentGame")!;
let startTimestamp = Date.now();
let loopInterval: number | undefined;
let loopAnchor = 0;
let lastInjectedSignature: { name: string; appId: string; type: number } | null = null;
const fieldErrors: Record<string, string> = {};
let active = false;

function getProfiles(): RpcProfile[] {
    return settings.store.profiles ?? [];
}

function getActiveProfile(): RpcProfile | undefined {
    const list = getProfiles();
    return list.find(p => p.id === settings.store.selectedProfileId) ?? list[0];
}

function selectProfile(id: string | undefined): void {
    settings.store.selectedProfileId = id;
    if (!active) return;
    startTimestampLoop();
    pushPresence();
}

function makeProfileId(): string {
    return `rpc_${Date.now().toString(36)}_${Math.random().toString(36).slice(2, 8)}`;
}

function maxLength(max: number, isRequired = false) {
    return (value: string) => {
        if (isRequired && !value) return "This field is required.";
        if (value.length > max) return `Must be not longer than ${max} characters.`;
        return null;
    };
}

function isAppIdValid(value: string): string | null {
    if (value && !/^\d{16,21}$/.test(value)) return "Must be a valid Discord ID.";
    return null;
}

function isUrlValid(value: string): string | null {
    if (value && !/^https?:\/\/.+/.test(value)) return "Must be a valid URL.";
    return null;
}

function isStreamLinkValid(value: string): string | null {
    if (!/https?:\/\/(www\.)?(twitch\.tv|youtube\.com)\/\w+/.test(value)) return "Streaming link must be a valid URL.";
    if (value && value.length > 512) return "Streaming link must be not longer than 512 characters.";
    return null;
}

function isImageKeyValid(value: string): string | null {
    if (/https?:\/\/(cdn|media)\.discordapp\.(com|net)\//.test(value)) return "Don't use a Discord link. Use an Imgur image link instead.";
    if (/https?:\/\/(?!i\.)?imgur\.com\//.test(value)) return "Imgur link must be a direct link to the image (e.g. https://i.imgur.com/...). Right click the image and click 'Copy image address'";
    if (/https?:\/\/(?!media\.)?tenor\.com\//.test(value)) return "Tenor link must be a direct link to the image (e.g. https://media.tenor.com/...). Right click the GIF and click 'Copy image address'";
    return null;
}

const TEXT_VALIDATORS: Partial<Record<keyof RpcProfile, (value: string) => string | null>> = {
    appID: isAppIdValid,
    appName: maxLength(128, true),
    details: maxLength(128),
    detailsURL: isUrlValid,
    state: maxLength(128),
    stateURL: isUrlValid,
    streamLink: isStreamLinkValid,
    imageBig: isImageKeyValid,
    imageBigTooltip: maxLength(128),
    imageBigURL: isUrlValid,
    imageSmall: isImageKeyValid,
    imageSmallTooltip: maxLength(128),
    imageSmallURL: isUrlValid,
    buttonOneText: maxLength(31),
    buttonOneURL: isUrlValid,
    buttonTwoText: maxLength(31),
    buttonTwoURL: isUrlValid,
};

const NUMBER_FIELDS: readonly (keyof RpcProfile)[] = ["partySize", "partyMaxSize", "startTime", "endTime"];

async function resolveExternalAsset(appId: string, rawKey: string): Promise<void> {
    if (!appId || appId === "0") return;
    const cacheKey = `${appId}:${rawKey}`;
    if (resolvedAssetCache.has(cacheKey)) return;
    resolvedAssetCache.set(cacheKey, rawKey);
    try {
        let id: string | undefined;
        if (/^https?:\/\//.test(rawKey)) {
            const res = await RestAPI.post<Array<{ external_asset_path?: string }>>({
                url: `/applications/${encodeURIComponent(appId)}/external-assets`,
                body: { urls: [rawKey] },
            });
            const path = Array.isArray(res.body) ? res.body[0]?.external_asset_path : undefined;
            if (path) id = path.startsWith("mp:") ? path : `mp:${path}`;
        } else {
            const res = await RestAPI.get<Array<{ id: string; name: string }>>({
                url: `/oauth2/applications/${encodeURIComponent(appId)}/assets`,
            });
            id = Array.isArray(res.body) ? res.body.find(a => a.name === rawKey)?.id : undefined;
        }
        if (!active || !id) return;
        resolvedAssetCache.set(cacheKey, id);
        pushPresence();
    } catch (e) {
        log.error("Failed to resolve asset", e);
    }
}

function resolveImageAssetSync(appId: string, rawKey: string): string {
    const cacheKey = `${appId}:${rawKey}`;
    const cached = resolvedAssetCache.get(cacheKey);
    if (cached) return cached;
    void resolveExternalAsset(appId, rawKey);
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
    const current = getActiveProfile();
    if (!current) return;
    settings.store.profiles = getProfiles().map(p => (p.id === current.id ? { ...p, ...patch } : p));
    startTimestampLoop();
    pushPresence();
}

function migrateProfiles(): void {
    const legacy = PlainSettings.plugins.CustomRPC;
    if (!legacy || legacy.profiles) return;
    const config: Partial<RpcProfile> = {};
    for (const key of LEGACY_KEYS) {
        if (key in legacy) {
            Object.assign(config, { [key]: legacy[key] });
            delete legacy[key];
        }
    }
    if (Object.keys(config).length) {
        legacy.profiles = [{ ...config, id: "default", label: config.appName || "Default" }];
        SettingsStore.markAsChanged();
    }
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
    const presets = await DataStore.get<Array<{ name: string; config: Partial<RpcProfile> & { enabled?: boolean; enablePresence?: boolean } }>>("CustomRPC_presets");
    if (!active || !presets?.length) return;
    settings.store.profiles = [
        ...getProfiles(),
        ...presets.map(({ name, config: { enabled: _e, enablePresence: _ep, ...config } }) => ({ ...config, id: makeProfileId(), label: name })),
    ];
    await DataStore.del("CustomRPC_presets");
}

function textField(prof: RpcProfile, key: keyof RpcProfile, label: string): Equicord.UiNode[] {
    const value = prof[key];
    return [
        { type: "heading", title: label },
        { type: "input", id: `rpc-${key}`, value: value === undefined || value === 0 ? "" : String(value), placeholder: "Enter a value", action: `field:${key}` },
        ...(fieldErrors[key] ? [{ type: "text" as const, text: fieldErrors[key], color: "danger" }] : []),
    ];
}

const settings = definePluginSettings({
    enablePresence: {
        type: OptionType.BOOLEAN,
        description: "Whether to show the presence",
        default: true,
        onChange(enabled) {
            if (!active) return;
            if (enabled) startTimestampLoop();
            else stopTimestampLoop();
            pushPresence(!enabled);
        },
    },
    config: {
        type: OptionType.COMPONENT,
        render(): Equicord.UiNode {
            const profiles = getProfiles();
            const prof = getActiveProfile();
            const children: Equicord.UiNode[] = [
                { type: "heading", title: "Profile" },
                {
                    type: "select",
                    id: "rpc-profile-select",
                    value: prof?.id ?? "",
                    options: [
                        ...profiles.map(p => ({ label: p.label || "Unnamed profile", value: p.id })),
                        { label: "Add profile", value: "add" },
                    ],
                    action: "select-profile",
                },
            ];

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
                    : [];

                children.push({
                    type: "card",
                    gap: 8,
                    padding: 12,
                    bordered: true,
                    children: [
                        { type: "heading", title: "Profile name" },
                        { type: "input", id: "rpc-label", value: prof.label ?? "", action: "field:label" },
                        ...previewLines,
                        { type: "heading", title: "Activity Type" },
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
                        ...textField(prof, "appID", "Application ID (optional)"),
                        ...textField(prof, "appName", "Application Name"),
                        ...textField(prof, "details", "Detail (line 1)"),
                        ...textField(prof, "detailsURL", "Detail URL"),
                        ...textField(prof, "state", "State (line 2)"),
                        ...textField(prof, "stateURL", "State URL"),
                        ...(actType === ActivityType.STREAMING ? textField(prof, "streamLink", "Stream Link (Twitch or YouTube, only if activity type is Streaming)") : []),
                        ...(actType === ActivityType.PLAYING
                            ? [...textField(prof, "partySize", "Party Size"), ...textField(prof, "partyMaxSize", "Maximum Party Size")]
                            : []),
                        { type: "divider" },
                        ...textField(prof, "imageBig", "Large Image URL/Key"),
                        ...textField(prof, "imageBigTooltip", "Large Image Text"),
                        ...textField(prof, "imageBigURL", "Large Image clickable URL"),
                        ...textField(prof, "imageSmall", "Small Image URL/Key"),
                        ...textField(prof, "imageSmallTooltip", "Small Image Text"),
                        ...textField(prof, "imageSmallURL", "Small Image clickable URL"),
                        { type: "divider" },
                        ...textField(prof, "buttonOneText", "Button1 Text"),
                        ...textField(prof, "buttonOneURL", "Button1 URL"),
                        ...textField(prof, "buttonTwoText", "Button2 Text"),
                        ...textField(prof, "buttonTwoURL", "Button2 URL"),
                        { type: "divider" },
                        { type: "heading", title: "Timestamp Mode" },
                        {
                            type: "select",
                            id: "rpc-ts-mode",
                            value: String(tsMode),
                            options: [
                                { label: "None", value: String(TimestampMode.NONE) },
                                { label: "Since discord open", value: String(TimestampMode.NOW) },
                                { label: "Same as your current time (not reset after 24h)", value: String(TimestampMode.TIME) },
                                { label: "Custom", value: String(TimestampMode.CUSTOM) },
                            ],
                            action: "field:timestampMode",
                        },
                        ...(tsMode === TimestampMode.CUSTOM
                            ? [...textField(prof, "startTime", "Start Timestamp (in milliseconds)"), ...textField(prof, "endTime", "End Timestamp (in milliseconds)")]
                            : []),
                        {
                            type: "row",
                            gap: 8,
                            children: [
                                { type: "button", id: "delete-profile", label: "Delete profile", variant: "danger_secondary", action: "delete-profile" },
                            ],
                        },
                    ],
                });
            }

            return { type: "stack", gap: 8, children };
        },
        onAction(action: string, value?: string) {
            if (action === "select-profile" && value) {
                for (const key of Object.keys(fieldErrors)) delete fieldErrors[key];
                if (value !== "add") {
                    selectProfile(value);
                    return;
                }
                const id = makeProfileId();
                settings.store.profiles = [...getProfiles(), { id, label: "New profile" }];
                selectProfile(id);
                return;
            }
            if (action === "delete-profile") {
                const current = getActiveProfile();
                if (!current) return;
                confirmAction({
                    title: "Delete profile",
                    body: `Delete "${current.label}"?`,
                    confirmText: "Delete",
                    onConfirm() {
                        settings.store.profiles = getProfiles().filter(p => p.id !== current.id);
                        selectProfile(getActiveProfile()?.id);
                    },
                });
                return;
            }
            if (!action.startsWith("field:")) return;
            const field = action.slice(6) as keyof RpcProfile;
            const raw = value ?? "";

            if (field === "type" || field === "timestampMode") {
                updateActiveProfile({ [field]: parseInt(raw, 10) } as Partial<RpcProfile>);
                return;
            }

            if (NUMBER_FIELDS.includes(field)) {
                const num = raw ? parseInt(raw, 10) : 0;
                const err = Number.isNaN(num) ? "Must be a number." : num < 0 ? "Must be a positive number." : null;
                if (err) fieldErrors[field] = err;
                else {
                    delete fieldErrors[field];
                    updateActiveProfile({ [field]: num } as Partial<RpcProfile>);
                }
                return;
            }

            const err = TEXT_VALIDATORS[field]?.(raw) ?? null;
            if (err) {
                fieldErrors[field] = err;
                return;
            }
            delete fieldErrors[field];
            updateActiveProfile({ [field]: raw } as Partial<RpcProfile>);
        },
    },
}).withPrivateSettings<{
    profiles?: RpcProfile[];
    selectedProfileId?: string;
}>();

definePlugin({
    name: "CustomRPC",
    description: "Add a fully customisable Rich Presence (Game status) to your Discord profile",
    tags: ["Activity", "Customisation"],
    authors: [Devs.captain, Devs.AutumnVN, Devs.nin0dev, Devs.c0nnorgg],
    isVencord: true,
    settings,

    settingsAboutComponent(): Equicord.UiNode {
        const children: Equicord.UiNode[] = [];

        if (!settings.store.enablePresence) {
            children.push({
                type: "card",
                gap: 8,
                padding: 12,
                bordered: true,
                children: [
                    { type: "heading", title: "Custom RPC disabled" },
                    { type: "text", text: "The \"Enable Presence\" setting is disabled, so your presence won't show. If this was unintentional, enable it below." },
                    { type: "row", gap: 8, children: [{ type: "button", id: "rpc-enable-presence", label: "Enable Presence", variant: "primary", size: "small", action: "enable-presence" }] },
                ],
            });
        }

        if (ShowCurrentGame.getSetting() === false) {
            children.push({
                type: "card",
                gap: 8,
                padding: 12,
                bordered: true,
                children: [
                    { type: "heading", title: "Activity Sharing disabled" },
                    { type: "text", text: "Activity Sharing isn't enabled, so people won't be able to see your custom rich presence!" },
                    { type: "row", gap: 8, children: [{ type: "button", id: "rpc-enable-sharing", label: "Enable Activity Sharing", variant: "primary", size: "small", action: "enable-activity-sharing" }] },
                ],
            });
        }

        children.push(
            {
                type: "card",
                gap: 4,
                padding: 12,
                bordered: true,
                children: [
                    { type: "heading", title: "Images" },
                    { type: "text", text: "To use an image link, you need to upload it to imgur first:\n1. Go to Imgur (https://imgur.com/upload) and upload your image.\n2. Once uploaded, right-click the image and click \"Copy image address\".\n3. Use the copied link as your image link." },
                    { type: "text", text: "To use application assets:\n1. Go to the Discord Developer Portal (https://discord.com/developers/applications) to create an application and get the application ID.\n2. Navigate to the \"Rich Presence\" tab and upload your images." },
                ],
            },
            {
                type: "card",
                gap: 4,
                padding: 12,
                bordered: true,
                children: [
                    { type: "heading", title: "Warning" },
                    { type: "text", text: "You can't see your own buttons on your profile, but everyone else can see them fine." },
                    { type: "text", text: "Some weird unicode text (\"fonts\" \u{1D591}\u{1D58E}\u{1D590}\u{1D58A} \u{1D599}\u{1D58D}\u{1D58E}\u{1D598}) may cause the rich presence to not show up, try using normal letters instead." },
                ],
            },
        );

        return { type: "stack", gap: 8, children };
    },

    onAboutAction(action: string) {
        if (action === "enable-presence") {
            settings.store.enablePresence = true;
            startTimestampLoop();
            pushPresence(false);
        } else if (action === "enable-activity-sharing") {
            void ShowCurrentGame.updateSetting(true);
        }
    },

    toolboxActions() {
        const actions: Record<string, () => void> = {
            "Show Custom RPC"() {
                settings.store.enablePresence = !settings.store.enablePresence;
                pushPresence();
            },
        };
        for (const profile of getProfiles()) {
            actions[profile.label || "Unnamed profile"] = () => selectProfile(profile.id);
        }
        return actions;
    },

    async start() {
        active = true;
        startTimestamp = Date.now();
        migrateProfiles();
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
        for (const key of Object.keys(fieldErrors)) delete fieldErrors[key];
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
