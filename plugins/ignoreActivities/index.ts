import { addContextMenuItem } from "@api/ContextMenu";
import { sendGatewayPayload } from "@api/Gateway";
import { definePluginSettings } from "@api/Settings";
import * as Storage from "@api/Storage";
import { PresenceStore } from "@api/Stores";
import { readClipboard } from "@utils/clipboard";
import { Devs } from "@utils/constants";
import { openModal } from "@utils/modal";
import { showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const FilterMode = {
    Whitelist: 0,
    Blacklist: 1,
} as const;

const ActivitiesTypes = {
    Game: 0,
    Embedded: 1,
} as const;

interface IgnoredActivity {
    id: string;
    name: string;
    type: number;
}

const IDS_KEY = "idsList";
let active = false;
let removeMenu: (() => void) | null = null;

function getIdsRaw(): string {
    const stored = Storage.get<string>(IDS_KEY, "");
    return typeof stored === "string" ? stored : "";
}

function parseIds(): Set<string> {
    return new Set(getIdsRaw().split(",").map(s => s.trim()).filter(Boolean));
}

function pushIdToList(id: string): boolean {
    const currentIds = parseIds();
    const alreadyAdded = currentIds.has(id);
    if (!alreadyAdded) {
        currentIds.add(id);
        Storage.set(IDS_KEY, Array.from(currentIds).join(", "));
        recalculateActivities();
    }
    return alreadyAdded;
}

function getIgnoredActivities(): IgnoredActivity[] {
    return Array.isArray(settings.store.ignoredActivities)
        ? (settings.store.ignoredActivities as IgnoredActivity[])
        : [];
}

function toggleIgnoredActivity(activity: IgnoredActivity): boolean {
    const current = [...getIgnoredActivities()];
    const idx = current.findIndex(a => a?.id === activity.id);
    let nowIgnored: boolean;
    if (idx === -1) {
        current.push(activity);
        nowIgnored = true;
    } else {
        current.splice(idx, 1);
        nowIgnored = false;
    }
    settings.store.ignoredActivities = current;
    recalculateActivities();
    return nowIgnored;
}

function isActivityTypeIgnored(type: number, appId?: string): boolean {
    if (appId && parseIds().has(appId)) {
        return Number(settings.store.listMode) === FilterMode.Blacklist;
    }
    switch (type) {
        case 0: return Boolean(settings.store.ignorePlaying);
        case 1: return Boolean(settings.store.ignoreStreaming);
        case 2: return Boolean(settings.store.ignoreListening);
        case 3: return Boolean(settings.store.ignoreWatching);
        case 5: return Boolean(settings.store.ignoreCompeting);
        default: return false;
    }
}

function isActivityIgnored(act: Record<string, any>): boolean {
    const type = typeof act?.type === "number" ? act.type : -1;
    const appId = typeof act?.application_id === "string" ? act.application_id : undefined;
    const name = typeof act?.name === "string" ? act.name : undefined;

    if (isActivityTypeIgnored(type, appId)) return true;

    const ignored = getIgnoredActivities();
    if (appId != null) {
        const isInIgnored = ignored.some(a => a?.id === appId);
        if (isInIgnored) {
            return !(Number(settings.store.listMode) === FilterMode.Whitelist && parseIds().has(appId));
        }
    } else if (name) {
        if (ignored.some(a => a?.id === name || a?.name === name)) {
            return true;
        }
    }
    return false;
}

function recalculateActivities(): void {
    if (!active) return;
    const st = PresenceStore.getStatus();
    const status = st?.status || "online";
    const filtered = (Array.isArray(st?.activities) ? st.activities : []).filter(a => !isActivityIgnored(a));
    try {
        sendGatewayPayload(3, {
            status,
            since: status === "idle" ? Date.now() : null,
            activities: filtered,
            afk: status === "idle",
        });
    } catch {
        // Gateway may not be connected yet.
    }
}

function collectActivityCandidates(): IgnoredActivity[] {
    const map = new Map<string, IgnoredActivity>();
    const live = PresenceStore.getStatus()?.activities;
    if (Array.isArray(live)) {
        for (const act of live) {
            if (!act || act.type === 4) continue;
            const id = typeof act.application_id === "string" && act.application_id.trim()
                ? act.application_id.trim()
                : (typeof act.name === "string" ? act.name.trim() : "");
            const name = typeof act.name === "string" && act.name.trim() ? act.name.trim() : id;
            if (!id) continue;
            if (!map.has(id)) {
                map.set(id, {
                    id,
                    name,
                    type: typeof act.type === "number" ? act.type : ActivitiesTypes.Game,
                });
            }
        }
    }
    for (const act of getIgnoredActivities()) {
        if (act?.id && !map.has(act.id)) {
            map.set(act.id, { id: act.id, name: act.name || act.id, type: act.type ?? ActivitiesTypes.Game });
        }
    }
    return Array.from(map.values());
}

function openActivityPickerModal(): void {
    const buildBody = (): Equicord.UiNode => {
        const candidates = collectActivityCandidates();
        const ignoredIds = new Set(getIgnoredActivities().map(a => a.id));
        const children: Equicord.UiNode[] = candidates.length > 0
            ? candidates.map(act => {
                const isIgnored = ignoredIds.has(act.id);
                return {
                    type: "row",
                    align: "center",
                    justify: "between",
                    gap: 8,
                    paddingX: 10,
                    paddingY: 6,
                    radius: 6,
                    hover: true,
                    action: `toggle:${act.id}`,
                    children: [
                        {
                            type: "stack",
                            gap: 1,
                            flexGrow: 1,
                            children: [
                                { type: "text", text: act.name, size: 14, weight: 600, color: "text" },
                                { type: "text", text: act.id, size: 12, color: "muted" },
                            ],
                        },
                        {
                            type: "badge",
                            text: isIgnored ? "Ignored" : "Visible",
                            color: isIgnored ? "danger" : "positive",
                        },
                    ],
                };
            })
            : [{
                type: "text",
                text: "No active or ignored activities found.",
                size: 14,
                color: "muted",
            }];
        return {
            type: "scroll",
            id: "ignore-activities-picker",
            maxHeight: 360,
            gap: 4,
            paddingY: 4,
            children,
        };
    };

    const modal = openModal({
        title: "Enable / Ignore Activity",
        size: "md",
        body: buildBody(),
        onAction(action) {
            if (!action.startsWith("toggle:")) return;
            const targetId = action.slice("toggle:".length);
            const found = collectActivityCandidates().find(a => a.id === targetId);
            if (!found) return;
            const ignored = toggleIgnoredActivity(found);
            showToast?.(ignored ? `Ignored activity ${found.name}.` : `Enabled activity ${found.name}.`, "info");
            modal.update({ body: buildBody() });
        },
    });
}

function findCustomRpcCandidateId(): string | null {
    const activities = PresenceStore.getStatus()?.activities;
    if (Array.isArray(activities)) {
        for (const act of activities) {
            if (typeof act?.application_id === "string" && /^\d{17,20}$/.test(act.application_id)) {
                return act.application_id;
            }
        }
    }
    const clip = (readClipboard?.() ?? "").trim();
    if (/^\d{17,20}$/.test(clip)) return clip;
    return null;
}

const settings = definePluginSettings({
    importCustomRPC: {
        type: OptionType.COMPONENT,
        description: "Import the application id of the CustomRPC plugin to the filter list",
        render(): Equicord.UiNode {
            return {
                type: "stack",
                gap: 6,
                children: [
                    { type: "text", text: "Import the application id of the CustomRPC plugin to the filter list", color: "muted" },
                    {
                        type: "row",
                        gap: 8,
                        children: [
                            { type: "button", id: "import-customrpc", label: "Import CustomRPC ID", icon: "icons/GameController.svg", variant: "primary", action: "import" },
                        ],
                    },
                ],
            };
        },
        onAction(action: string) {
            if (action === "import") {
                const id = findCustomRpcCandidateId();
                if (!id) {
                    showToast?.("CustomRPC application ID is not active or copied to clipboard.", "critical");
                    return;
                }
                const isAlreadyAdded = pushIdToList(id);
                if (isAlreadyAdded) {
                    showToast?.("CustomRPC application ID is already added.", "critical");
                } else {
                    showToast?.(`Imported activity ID ${id} to filter list.`, "success");
                }
            }
        },
    },
    listMode: {
        type: OptionType.SELECT,
        description: "Change the mode of the filter list",
        options: [
            { label: "Whitelist", value: FilterMode.Whitelist, default: true },
            { label: "Blacklist", value: FilterMode.Blacklist },
        ],
        onChange: recalculateActivities,
    },
    idsList: {
        type: OptionType.COMPONENT,
        description: "Comma separated list of activity IDs to filter",
        render(): Equicord.UiNode {
            const ignored = getIgnoredActivities();
            const children: Equicord.UiNode[] = [
                {
                    type: "heading",
                    title: "Filter List",
                    description: "Comma separated list of activity IDs to filter (Useful for filtering specific RPC activities and CustomRPC)",
                },
                {
                    type: "input",
                    id: "ids-list",
                    value: getIdsRaw(),
                    placeholder: "235834946571337729, 343383572805058560",
                    action: "set-ids",
                },
            ];
            if (ignored.length > 0) {
                children.push({ type: "divider" });
                for (const act of ignored) {
                    children.push({
                        type: "row",
                        gap: 8,
                        justify: "between",
                        children: [
                            { type: "text", text: `${act.name || act.id} (${act.id})`, size: 12 },
                            { type: "button", id: `unignore-${act.id}`, label: "Enable Activity", icon: "icons/Eye.svg", variant: "secondary", size: "small", action: `unignore:${act.id}` },
                        ],
                    });
                }
            }
            return { type: "stack", gap: 6, children };
        },
        onAction(action: string, value?: string) {
            if (action === "set-ids" && typeof value === "string") {
                const ids = Array.from(new Set(value.split(",").map(id => id.trim()).filter(Boolean)));
                Storage.set(IDS_KEY, ids.join(", "));
                recalculateActivities();
            } else if (action.startsWith("unignore:")) {
                const targetId = action.slice("unignore:".length);
                settings.store.ignoredActivities = getIgnoredActivities().filter(a => a?.id !== targetId);
                recalculateActivities();
            }
        },
    },
    ignorePlaying: {
        type: OptionType.BOOLEAN,
        description: "Ignore all playing activities (These are usually game and RPC activities)",
        default: false,
        onChange: recalculateActivities,
    },
    ignoreStreaming: {
        type: OptionType.BOOLEAN,
        description: "Ignore all streaming activities",
        default: false,
        onChange: recalculateActivities,
    },
    ignoreListening: {
        type: OptionType.BOOLEAN,
        description: "Ignore all listening activities (These are usually Spotify activities)",
        default: false,
        onChange: recalculateActivities,
    },
    ignoreWatching: {
        type: OptionType.BOOLEAN,
        description: "Ignore all watching activities",
        default: false,
        onChange: recalculateActivities,
    },
    ignoreCompeting: {
        type: OptionType.BOOLEAN,
        description: "Ignore all competing activities (These are normally special game activities)",
        default: false,
        onChange: recalculateActivities,
    },
    ignoredActivities: {
        type: OptionType.CUSTOM,
        default: [] as IgnoredActivity[],
        description: "",
        onChange: recalculateActivities,
    },
});

definePlugin({
    name: "IgnoreActivities",
    description: "Ignore activities from showing up on your status ONLY. You can configure which ones are specifically ignored from the Registered Games and Activities tabs, or use the general settings below",
    tags: ["Activity", "Privacy", "Customisation"],
    authors: [Devs.Nuckyz, Devs.Kylie],
    isVencord: true,
    settings,

    start() {
        active = true;
        removeMenu = addContextMenuItem("registered-game-overflow-menu", {
            id: "ignore-activities-toggle-activity",
            label: "Enable / Ignore Activity",
            icon: "icons/GameController.svg",
            onClick(event) {
                const rawVal = typeof event.value === "string" ? event.value.trim() : "";
                if (rawVal && rawVal !== "registered-game-overflow-menu") {
                    const candidates = collectActivityCandidates();
                    const match = candidates.find(a => a.id === rawVal || a.name === rawVal);
                    const target: IgnoredActivity = match ?? { id: rawVal, name: rawVal, type: ActivitiesTypes.Game };
                    const ignored = toggleIgnoredActivity(target);
                    showToast?.(ignored ? `Ignored activity ${target.name}.` : `Enabled activity ${target.name}.`, "info");
                    return;
                }
                const candidates = collectActivityCandidates();
                if (candidates.length === 0) {
                    showToast?.("No active or ignored activities found.", "warning");
                    return;
                }
                if (candidates.length === 1) {
                    const only = candidates[0];
                    const ignored = toggleIgnoredActivity(only);
                    showToast?.(ignored ? `Ignored activity ${only.name}.` : `Enabled activity ${only.name}.`, "info");
                    return;
                }
                openActivityPickerModal();
            },
        });
    },

    stop() {
        active = false;
        removeMenu?.();
        removeMenu = null;
    },

    gatewaySendBefore: {
        PRESENCE_UPDATE(d: Record<string, any>) {
            if (!Array.isArray(d?.activities) || d.activities.length === 0) return;
            const kept = d.activities.filter((act: Record<string, any>) => !isActivityIgnored(act));
            if (kept.length !== d.activities.length) {
                d.activities = kept;
                return d;
            }
        },
    },
});
