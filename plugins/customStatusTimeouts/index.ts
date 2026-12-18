import { definePluginSettings } from "@api/Settings";
import { Devs, EquicordDevs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

const settings = definePluginSettings({
    showForeverOnTop: {
        type: OptionType.BOOLEAN,
        description: "Show the Forever option at the top of the list instead of the bottom.",
        restartNeeded: true,
        default: true,
    },
    extraSeconds: {
        type: OptionType.STRING,
        description: "Extra seconds to add, separated by a comma (e.g. 5, 10, 30)",
        restartNeeded: true,
        default: "15, 30, 45",
    },
    extraMinutes: {
        type: OptionType.STRING,
        description: "Extra minutes to add, separated by a comma (e.g. 5, 10, 30)",
        restartNeeded: true,
        default: "5, 10, 30",
    },
    extraHours: {
        type: OptionType.STRING,
        description: "Extra hours to add, separated by a comma (e.g. 2, 4, 6, 12)",
        restartNeeded: true,
        default: "2, 4, 6, 12",
    },
    extraDays: {
        type: OptionType.STRING,
        description: "Extra days to add, separated by a comma (e.g. 1, 2)",
        restartNeeded: true,
        default: "1, 2",
    },
});

definePlugin({
    name: "CustomStatusTimeouts",
    description: "Adds configurable timeout presets to the status (presence) menu.",
    tags: ["Activity", "Utility"],
    authors: [EquicordDevs.Kiri, Devs.thororen],
    settings,
});
