import { definePluginSettings } from "@api/Settings";
import { listThemes } from "@api/Styles";
import { getUserSettings } from "@api/UserSettings";
import { Devs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

const settings = definePluginSettings({
    disableFade: {
        description: "Disable the crossfade animation",
        type: OptionType.BOOLEAN,
        default: true,
        restartNeeded: true,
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
        if (settings.store.eagerLoad) {
            getUserSettings();
            listThemes();
        }
    },
});
