import * as DataStore from "@api/DataStore";
import { definePluginSettings } from "@api/Settings";
import { PresenceStore } from "@api/Stores";
import { Devs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

const APP_IDS_KEY = "ReplaceActivityType_appids";
const LEGACY_PORT_KEY = "RPCEditor_appIds";

interface AppIdSetting {
    appId: string;
    enabled: boolean;
    newActivityType: number;
    newName: string;
    newDetails: string;
    newState: string;
    newLargeImageUrl: string;
    newLargeImageText: string;
    newSmallImageUrl: string;
    newSmallImageText: string;
    newStreamUrl: string;
    disableTimestamps: boolean;
    disableAssets: boolean;
}

function makeEmptyRule(): AppIdSetting {
    return {
        appId: "",
        enabled: true,
        newActivityType: 0,
        newName: "",
        newDetails: "",
        newState: "",
        newLargeImageUrl: "",
        newLargeImageText: "",
        newSmallImageUrl: "",
        newSmallImageText: "",
        newStreamUrl: "",
        disableTimestamps: false,
        disableAssets: false,
    };
}

function normalizeRule(raw: any): AppIdSetting {
    const empty = makeEmptyRule();
    if (!raw || typeof raw !== "object") return empty;
    return {
        appId: typeof raw.appId === "string" ? raw.appId : "",
        enabled: typeof raw.enabled === "boolean" ? raw.enabled : true,
        newActivityType: typeof raw.newActivityType === "number"
            ? raw.newActivityType
            : typeof raw.newType === "number"
                ? raw.newType
                : 0,
        newName: typeof raw.newName === "string" ? raw.newName : "",
        newDetails: typeof raw.newDetails === "string" ? raw.newDetails : "",
        newState: typeof raw.newState === "string" ? raw.newState : "",
        newLargeImageUrl: typeof raw.newLargeImageUrl === "string" ? raw.newLargeImageUrl : "",
        newLargeImageText: typeof raw.newLargeImageText === "string" ? raw.newLargeImageText : "",
        newSmallImageUrl: typeof raw.newSmallImageUrl === "string" ? raw.newSmallImageUrl : "",
        newSmallImageText: typeof raw.newSmallImageText === "string" ? raw.newSmallImageText : "",
        newStreamUrl: typeof raw.newStreamUrl === "string" ? raw.newStreamUrl : "",
        disableTimestamps: Boolean(raw.disableTimestamps),
        disableAssets: Boolean(raw.disableAssets),
    };
}

function isValidSnowflake(v: string): boolean {
    return /^\d{17,20}$/.test(v.trim());
}

function parseField(text: string, original: Record<string, any>): string {
    if (text === "null") return "";
    return text
        .replaceAll(":name:", String(original.name ?? ""))
        .replaceAll(":details:", String(original.details ?? ""))
        .replaceAll(":state:", String(original.state ?? ""))
        .replaceAll(":large_image:", String(original.assets?.large_image ?? ""))
        .replaceAll(":large_text:", String(original.assets?.large_text ?? ""))
        .replaceAll(":small_image:", String(original.assets?.small_image ?? ""))
        .replaceAll(":small_text:", String(original.assets?.small_text ?? ""));
}

let running = false;
let rules: AppIdSetting[] = [];

function persistRules() {
    void DataStore.set(APP_IDS_KEY, rules);
}

function patchActivity(activity: Record<string, any>): boolean {
    if (!activity || !rules.length) return false;
    let changed = false;
    for (const app of rules) {
        if (!app.enabled || !app.appId || String(activity.application_id) !== app.appId.trim()) continue;
        const oldActivity = {
            ...activity,
            assets: activity.assets ? { ...activity.assets } : undefined,
        };
        activity.type = app.newActivityType;
        if (app.newName) activity.name = parseField(app.newName, oldActivity);
        if (app.newActivityType === 1 && app.newStreamUrl) activity.url = app.newStreamUrl;
        if (app.newDetails) activity.details = parseField(app.newDetails, oldActivity);
        if (app.newState) activity.state = parseField(app.newState, oldActivity);
        if (!activity.assets) activity.assets = {};
        if (app.newLargeImageText) activity.assets.large_text = parseField(app.newLargeImageText, oldActivity);
        if (app.newLargeImageUrl) activity.assets.large_image = parseField(app.newLargeImageUrl, oldActivity);
        if (app.newSmallImageText) activity.assets.small_text = parseField(app.newSmallImageText, oldActivity);
        if (app.newSmallImageUrl) activity.assets.small_image = parseField(app.newSmallImageUrl, oldActivity);
        if (app.disableAssets) activity.assets = {};
        if (app.disableTimestamps) activity.timestamps = {};
        changed = true;
    }
    return changed;
}

const ACTIVITY_TYPE_OPTIONS = [
    { label: "Playing", value: "0" },
    { label: "Streaming", value: "1" },
    { label: "Listening", value: "2" },
    { label: "Watching", value: "3" },
    { label: "Competing", value: "5" },
] as const;

const STREAM_URL_RE = /https?:\/\/(www\.)?(twitch\.tv|youtube\.com)\/\w+/;

const settings = definePluginSettings({
    replacedAppIds: {
        type: OptionType.COMPONENT,
        description: "",
        render(): Equicord.UiNode {
            const cards: Equicord.UiNode[] = rules.map((rule, idx) => {
                const valid = isValidSnowflake(rule.appId);
                const children: Equicord.UiNode[] = [
                    {
                        type: "row",
                        gap: 8,
                        justify: "between",
                        children: [
                            {
                                type: "switch",
                                id: `rpce-en-${idx}`,
                                label: valid ? `Apply edits to ${rule.appId}` : `Rule #${idx + 1}`,
                                value: rule.enabled,
                                action: `toggle:${idx}:enabled`,
                            },
                            {
                                type: "button",
                                id: `rpce-del-${idx}`,
                                label: "Remove",
                                icon: "icons/Trash.svg",
                                variant: "danger_secondary",
                                size: "small",
                                action: `remove:${idx}`,
                            },
                        ],
                    },
                    { type: "input", id: `rpce-id-${idx}`, value: rule.appId, placeholder: "Application ID (17-20 digit snowflake)", action: `set:${idx}:appId` },
                ];

                if (valid) {
                    children.push(
                        { type: "select", id: `rpce-type-${idx}`, value: String(rule.newActivityType), options: ACTIVITY_TYPE_OPTIONS, action: `type:${idx}` },
                        ...(rule.newActivityType === 1
                            ? [
                                { type: "input" as const, id: `rpce-stream-${idx}`, value: rule.newStreamUrl, placeholder: "Stream URL (Twitch or YouTube)", action: `set:${idx}:newStreamUrl` },
                                ...(rule.newStreamUrl && !STREAM_URL_RE.test(rule.newStreamUrl)
                                    ? [{ type: "notice" as const, color: "warn" as const, text: "Stream URL must be a valid Twitch or YouTube URL." }]
                                    : []),
                            ]
                            : [{ type: "input" as const, id: `rpce-name-${idx}`, value: rule.newName, placeholder: "New name (first line)", action: `set:${idx}:newName` }]),
                        { type: "input", id: `rpce-details-${idx}`, value: rule.newDetails, placeholder: "New details", action: `set:${idx}:newDetails` },
                        { type: "input", id: `rpce-state-${idx}`, value: rule.newState, placeholder: "New state", action: `set:${idx}:newState` },
                        ...(!rule.disableAssets
                            ? [
                                { type: "input" as const, id: `rpce-ltext-${idx}`, value: rule.newLargeImageText, placeholder: "Large image text", action: `set:${idx}:newLargeImageText` },
                                { type: "input" as const, id: `rpce-lurl-${idx}`, value: rule.newLargeImageUrl, placeholder: "Large image URL / key", action: `set:${idx}:newLargeImageUrl` },
                                { type: "input" as const, id: `rpce-stext-${idx}`, value: rule.newSmallImageText, placeholder: "Small image text", action: `set:${idx}:newSmallImageText` },
                                { type: "input" as const, id: `rpce-surl-${idx}`, value: rule.newSmallImageUrl, placeholder: "Small image URL / key", action: `set:${idx}:newSmallImageUrl` },
                            ]
                            : []),
                        { type: "switch", id: `rpce-noassets-${idx}`, label: "Hide assets (large & small images)", value: rule.disableAssets, action: `toggle:${idx}:disableAssets` },
                        { type: "switch", id: `rpce-nots-${idx}`, label: "Hide timestamps", value: rule.disableTimestamps, action: `toggle:${idx}:disableTimestamps` },
                    );
                }

                return {
                    type: "card",
                    gap: 6,
                    padding: 10,
                    bordered: true,
                    children,
                };
            });

            return {
                type: "stack",
                gap: 8,
                children: [
                    ...cards,
                    {
                        type: "row",
                        gap: 8,
                        children: [
                            { type: "button", id: "rpce-add", label: "Add Application Rule", icon: "icons/PlusSmall.svg", variant: "primary", action: "add" },
                        ],
                    },
                ],
            };
        },
        onAction(action, value) {
            if (action === "add") {
                rules = [...rules, makeEmptyRule()];
                persistRules();
                return;
            }
            const parts = action.split(":");
            const cmd = parts[0];
            const idx = Number(parts[1]);
            if (!Number.isInteger(idx) || idx < 0 || idx >= rules.length) return;

            if (cmd === "remove") {
                rules = rules.filter((_, i) => i !== idx);
                persistRules();
                return;
            }
            if (cmd === "type") {
                const n = Number(value);
                if (Number.isFinite(n)) {
                    rules[idx] = { ...rules[idx], newActivityType: n };
                    persistRules();
                }
                return;
            }
            const field = parts[2] as keyof AppIdSetting | undefined;
            if (!field) return;
            if (cmd === "toggle") {
                rules[idx] = { ...rules[idx], [field]: !Boolean(rules[idx][field]) };
                persistRules();
            } else if (cmd === "set") {
                rules[idx] = { ...rules[idx], [field]: value ?? "" };
                persistRules();
            }
        },
    },
});

definePlugin({
    name: "RPCEditor",
    description: "Edit the type and content of any Rich Presence",
    tags: ["Customisation"],
    authors: [Devs.Nyako, Devs.nin0dev],
    settings,
    settingsAboutComponent(): Equicord.UiNode {
        const activities = (PresenceStore.getStatus()?.activities ?? []).filter((a: any) => (Number(a?.flags ?? 0) & (16 | 32)) !== (16 | 32));
        return {
            type: "stack",
            gap: 8,
            children: [
                { type: "heading", title: "IDs of currently running activities" },
                ...(activities.length
                    ? activities.map((a: any): Equicord.UiNode => ({ type: "text", text: `${a.name}: ${a.application_id}` }))
                    : [{ type: "text" as const, text: "No running activities" }]),
                { type: "heading", title: "Available variables" },
                { type: "text", text: "In all fields (except stream URL), you can put in variables that'll automatically be replaced by their original content:" },
                { type: "code", text: ":name:, :details:, :state:\n:large_image:, :large_text:, :small_image:, :small_text:" },
                { type: "heading", title: "More details" },
                { type: "text", text: "Leave a field empty to leave it as is.\nSet a field to \"null\" to hide it on the presence.\nYou may need to reload Discord for changes to apply." },
            ],
        };
    },

    async start() {
        running = true;
        const saved = await DataStore.get<any[]>(APP_IDS_KEY);
        if (!running) return;
        if (Array.isArray(saved) && saved.length > 0) {
            rules = saved.map(normalizeRule);
        } else {
            const legacy = await DataStore.get<any[]>(LEGACY_PORT_KEY);
            if (!running) return;
            rules = Array.isArray(legacy) ? legacy.map(normalizeRule) : [];
        }
    },

    stop() {
        running = false;
        rules = [];
    },

    gatewaySendBefore: {
        PRESENCE_UPDATE(d: Record<string, any>) {
            if (!Array.isArray(d?.activities) || rules.length === 0) return;
            let changed = false;
            for (const act of d.activities) {
                if (patchActivity(act)) changed = true;
            }
            if (changed) return d;
        },
    },
});
