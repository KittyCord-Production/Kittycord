import * as DataStore from "@api/DataStore";
import { Settings } from "@api/Settings";
import { UserStore } from "@api/Stores";
import { Devs } from "@utils/constants";
import { openModal } from "@utils/modal";
import { getDebugInfo, listPluginSettings } from "@utils/native";
import definePlugin from "@utils/types";

const KNOWN_KEY = "NewPluginsManager_knownSettings";
const KNOWN_PLUGINS_KEY = "NewPluginsManager_knownPlugins";
const LEGACY_KEY = "NewPluginsManager_KnownPlugins";

type PluginSettings = Record<string, string[]>;
type PluginChange = { name: string; isNew: boolean };

let hasSeen = false;
let fallbackTimer: number | undefined;
let running = false;
let activeModal: Equicord.CustomModalHandle | undefined;

function showChanges(changes: PluginChange[], known: PluginSettings): void {
    const title = `New Plugins and Settings (${changes.length})`;
    let hide = false;

    const body = (): Equicord.UiNode => ({
        type: "stack",
        minWidth: 0,
        gap: 16,
        children: [
            {
                type: "text",
                text: "Review the plugins and settings added since your last visit.",
                color: "muted",
                size: 13,
            },
            {
                type: "scroll",
                id: "new-plugins",
                maxHeight: 408,
                gap: 8,
                children: changes.map(({ name, isNew }) => ({ type: "plugin_card", name, isNew })),
            },
            {
                type: "row",
                gap: 8,
                justify: "between",
                flexShrink: 0,
                children: [
                    { type: "checkbox", label: "Don't show this again", value: hide, action: "hide" },
                    { type: "button", id: "continue", label: "Continue", variant: "primary", action: "continue" },
                ],
            },
        ],
    });

    const modal = openModal({
        title,
        size: "md",
        body: body(),
        async onAction(action) {
            if (action === "hide") {
                hide = !hide;
                modal.update({ body: body() });
            } else if (action === "continue") {
                await DataStore.set(KNOWN_KEY, known);
                modal.close();
                activeModal = undefined;
                if (hide) Settings.plugins.NewPluginsManager.enabled = false;
            } else if (action === "back") {
                modal.update({ title, size: "md", body: body() });
            } else if (action.startsWith("settings:")) {
                const name = action.slice("settings:".length);
                if (!changes.some(change => change.name === name)) return;
                modal.update({
                    title: name,
                    size: "lg",
                    body: {
                        type: "stack",
                        gap: 12,
                        children: [
                            { type: "plugin_settings", name },
                            { type: "button", id: "back", label: "Back", action: "back" },
                        ],
                    },
                });
            }
        },
        onClose() {
            activeModal = undefined;
        },
    });

    if (modal.native) {
        activeModal = modal;
        hasSeen = true;
    }
}

async function checkForNewPlugins(): Promise<void> {
    if (!running || hasSeen) return;
    const saved = await DataStore.get<PluginSettings>(KNOWN_KEY);
    const previousNames = saved ? undefined : (await DataStore.get<string[]>(KNOWN_PLUGINS_KEY))
        ?? (await DataStore.get<string[]>(LEGACY_KEY));
    if (!running || hasSeen) return;

    const current = Object.entries(listPluginSettings?.() ?? {});
    if (!current.length) return;
    const changes: PluginChange[] = [];
    const known = new Map(Object.entries(saved ?? {}));
    const addedDuringMigration = new Set(previousNames?.length
        ? getDebugInfo?.()?.enabledPlugins.filter(name => !previousNames.includes(name))
        : []);

    for (const [name, settings] of current) {
        const previous = known.get(name);
        if (saved ? !previous || settings.some(setting => !previous.includes(setting)) : addedDuringMigration.has(name)) {
            changes.push({ name, isNew: previous === undefined });
        }
        known.set(name, [...new Set([...(previous ?? []), ...settings])]);
    }

    const updated = Object.fromEntries(known);
    if (changes.length) {
        changes.sort((a, b) => Number(b.isNew) - Number(a.isNew) || a.name.localeCompare(b.name));
        showChanges(changes, updated);
    } else {
        hasSeen = true;
        if (!saved) await DataStore.set(KNOWN_KEY, updated);
    }
}

definePlugin({
    name: "NewPluginsManager",
    description: "Utility that notifies you when new plugins are added to Kittycord",
    tags: ["Utility"],
    authors: [Devs.Sqaaakoi],
    enabledByDefault: true,

    start() {
        running = true;
        hasSeen = false;
        if (UserStore.getCurrentUser()?.id) {
            fallbackTimer = setTimeout(() => {
                fallbackTimer = undefined;
                void checkForNewPlugins();
            }, 1500);
        }
    },

    stop() {
        running = false;
        if (fallbackTimer !== undefined) {
            clearTimeout(fallbackTimer);
            fallbackTimer = undefined;
        }
        activeModal?.close();
        activeModal = undefined;
    },

    gateway: {
        READY() {
            if (fallbackTimer !== undefined) {
                clearTimeout(fallbackTimer);
                fallbackTimer = undefined;
            }
            void checkForNewPlugins();
        },
    },
});
