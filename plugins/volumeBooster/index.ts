import { definePluginSettings } from "@api/Settings";
import { Devs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

const settings = definePluginSettings({
    multiplier: {
        // The native VolumeBooster hook reads this setting directly.
        description: "Volume Multiplier",
        type: OptionType.SLIDER,
        markers: [1, 1.5, 2, 2.5, 3, 3.5, 4, 4.5, 5],
        default: 2,
    },
});

definePlugin({
    name: "VolumeBooster",
    description: "Allows you to set the user and stream volume above the default maximum",
    tags: ["Voice", "Utility"],
    authors: [Devs.Nuckyz, Devs.sadan],
    isVencord: true,
    settings,
});
