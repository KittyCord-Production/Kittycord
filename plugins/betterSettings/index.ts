import { definePluginSettings } from "@api/Settings";
import { listThemes, registerStyle } from "@api/Styles";
import { getUserSettings } from "@api/UserSettings";
import { Devs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

const NO_FADE_CSS = `
[class*="layer"],
[class*="standardSidebarView"],
[data-mana-component="layer-modal"] {
    transition: none !important;
    animation: none !important;
}
`;

let running = false;
let removeFadeStyle: (() => void) | null = null;

function syncFadeStyle(enabled: boolean): void {
    removeFadeStyle?.();
    removeFadeStyle = null;
    if (!running || !enabled) return;
    removeFadeStyle = registerStyle("better-settings-no-fade", NO_FADE_CSS);
}

const settings = definePluginSettings({
    disableFade: {
        description: "Disable the crossfade animation",
        type: OptionType.BOOLEAN,
        default: true,
        restartNeeded: true,
        onChange(value) {
            syncFadeStyle(value);
        },
    },
    organizeMenu: {
        description: "Organizes the settings cog context menu into categories",
        type: OptionType.BOOLEAN,
        default: true,
        restartNeeded: true,
    },
    eagerLoad: {
        description: "Removes the loading delay when opening the menu for the first time",
        type: OptionType.BOOLEAN,
        default: true,
        restartNeeded: true,
    },
});

definePlugin({
    name: "BetterSettings",
    description: "Enhances your settings-menu-opening experience",
    tags: ["Appearance", "Customisation", "Organisation"],
    authors: [Devs.Kyuuhachi],
    isVencord: true,
    settings,

    start() {
        running = true;
        syncFadeStyle(settings.store.disableFade);
        if (settings.store.eagerLoad) {
            // Warm cached user settings and themes lists so opening settings is instant.
            getUserSettings();
            listThemes();
        }
    },

    stop() {
        running = false;
        removeFadeStyle?.();
        removeFadeStyle = null;
    },
});
