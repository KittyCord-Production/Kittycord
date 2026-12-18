import { definePluginSettings } from "@api/Settings";
import { Devs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

const Intensity = {
    Normal: 0,
    Better: 1,
    ProjectX: 2,
} as const;

const settings = definePluginSettings({
    superIntensePartyMode: {
        description: "Party intensity",
        type: OptionType.SELECT,
        options: [
            { label: "Normal", value: Intensity.Normal, default: true },
            { label: "Better", value: Intensity.Better },
            { label: "Project X", value: Intensity.ProjectX },
        ],
        restartNeeded: false,
    },
});

definePlugin({
    name: "PartyMode",
    description: "Allows you to use party mode cause the party never ends ✨",
    tags: ["Fun"],
    authors: [Devs.UwUDev],
    settings,
});
