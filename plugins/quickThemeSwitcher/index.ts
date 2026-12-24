import { addKeyListener, type KeyboardEvent, removeKeyListener } from "@api/Keyboard";
import { definePluginSettings, Settings, SettingsStore } from "@api/Settings";
import { listThemes } from "@api/Styles";
import { Devs } from "@utils/constants";
import { getDebugInfo, showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const settings = definePluginSettings({
    includeLocal: {
        type: OptionType.BOOLEAN,
        description: "Include local themes",
        default: true,
        onChange: refresh,
    },
    includeOnline: {
        type: OptionType.BOOLEAN,
        description: "Include online themes",
        default: true,
        onChange: refresh,
    },
    sortOrder: {
        type: OptionType.SELECT,
        description: "Sort method",
        options: [
            { label: "A-Z", value: "alphabetical", default: true },
            { label: "Z-A", value: "reverse" },
            { label: "Recent", value: "recent" },
        ],
        onChange: refresh,
    },
    autoRefresh: {
        type: OptionType.BOOLEAN,
        description: "Auto-refresh theme list when changes are detected",
        default: true,
    },
    showNotifications: {
        type: OptionType.BOOLEAN,
        description: "Show notifications when themes are added/removed",
        default: true,
    },
});

const mac = getDebugInfo?.()?.os === "macos";
let themes: { id: string; name: string; local: boolean; }[] = [];
let index = 0;
let watcher: number | undefined;
let pending: number | undefined;
let skipUpdate = false;

function localThemes() {
    return listThemes().filter(file => file.endsWith(".css") && file !== "source.theme.css");
}

function updateIndex() {
    if (skipUpdate) {
        skipUpdate = false;
        return;
    }
    index = Math.max(0, themes.findIndex(theme =>
        theme.id === (theme.local ? Settings.enabledThemes : Settings.enabledThemeLinks)?.[0]));
}

function refresh(silent: unknown = false) {
    const old = themes[index];
    const count = themes.length;
    themes = [];
    if (settings.store.includeLocal) {
        for (const id of localThemes()) {
            themes.push({ id, name: Settings.themeNames?.[id] ?? id.replace(/\.css$/, ""), local: true });
        }
    }
    if (settings.store.includeOnline) {
        for (const id of Settings.themeLinks ?? []) {
            const link = id.replace(/^@(?:light|dark)\s+/, "");
            themes.push({ id, name: Settings.themeNames?.[link] ?? link.split("/").pop().replace(/\.css$/, ""), local: false });
        }
    }
    const { sortOrder } = settings.store;
    if (sortOrder !== "recent") {
        themes.sort((a, b) => a.name.toLowerCase().localeCompare(b.name.toLowerCase()) * (sortOrder === "reverse" ? -1 : 1));
    }
    const previous = themes.findIndex(t => t.id === old?.id && t.local === old.local);
    if (previous >= 0) index = previous;
    else updateIndex();
    const diff = themes.length - count;
    if (!silent && diff && settings.store.showNotifications) {
        showToast?.(`${diff > 0 ? "Added" : "Removed"} ${Math.abs(diff)} theme${Math.abs(diff) > 1 ? "s" : ""}`, "success");
    }
}

function queueRefresh() {
    if (!settings.store.autoRefresh) return;
    clearTimeout(pending);
    pending = setTimeout(refresh, 500);
}

function onKeyDown(event: KeyboardEvent) {
    if (!(mac ? event.metaKey : event.ctrlKey) || !event.shiftKey) return;
    if (event.altKey) {
        event.preventDefault();
        refresh(true);
        showToast?.(`Reloaded ${themes.length} themes`, "success");
        return;
    }
    if (!["ArrowLeft", "ArrowRight", "ArrowUp", "ArrowDown"].includes(event.key)) return;
    event.preventDefault();
    if (!themes.length) return;
    if (event.key === "ArrowLeft" || event.key === "ArrowRight") {
        index = (index + (event.key === "ArrowLeft" ? -1 : 1) + themes.length) % themes.length;
        const theme = themes[index];
        Settings.enabledThemes = theme.local ? [theme.id] : [];
        Settings.enabledThemeLinks = theme.local ? [] : [theme.id];
        return;
    }
    const theme = themes[index];
    const key = theme.local ? "enabledThemes" : "enabledThemeLinks";
    const enabled: string[] = Settings[key] ?? [];
    const enable = event.key === "ArrowUp";
    if (enabled.includes(theme.id) === enable) return;
    skipUpdate = true;
    Settings[key] = enable ? [...enabled, theme.id] : enabled.filter(id => id !== theme.id);
}

definePlugin({
    name: "QuickThemeSwitcher",
    description: "Quickly switch between themes using keyboard shortcuts.",
    tags: ["Appearance", "Utility"],
    authors: [Devs.prism],
    settings,
    settingsAboutComponent() {
        return {
            type: "stack", gap: 6, children: [
                { type: "heading", title: "Bindings" },
                { type: "text", text: "Use Ctrl/Cmd+Shift+Arrows to navigate (Left/Right: cycle themes, Up: enable, Down: disable)." },
                { type: "text", text: "Press Ctrl/Cmd+Shift+Alt to reload the theme list." },
            ],
        };
    },
    start() {
        refresh(true);
        addKeyListener("keydown", onKeyDown);
        for (const key of ["themeLinks", "themeNames"]) SettingsStore.addChangeListener(key, queueRefresh);
        for (const key of ["enabledThemes", "enabledThemeLinks"]) SettingsStore.addChangeListener(key, updateIndex);
        watcher = setInterval(() => {
            if (!settings.store.autoRefresh || !settings.store.includeLocal) return;
            if (localThemes().length !== themes.filter(t => t.local).length) refresh();
        }, 2000);
    },
    stop() {
        removeKeyListener("keydown", onKeyDown);
        for (const key of ["themeLinks", "themeNames"]) SettingsStore.removeChangeListener(key, queueRefresh);
        for (const key of ["enabledThemes", "enabledThemeLinks"]) SettingsStore.removeChangeListener(key, updateIndex);
        clearInterval(watcher);
        clearTimeout(pending);
        themes = [];
        index = 0;
        skipUpdate = false;
    },
});
