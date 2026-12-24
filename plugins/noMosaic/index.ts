import { definePluginSettings } from "@api/Settings";
import { Devs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

const settings = definePluginSettings({
    inlineVideo: {
        description: "Play videos without carousel modal",
        type: OptionType.BOOLEAN,
        default: true,
        restartNeeded: true,
    },
});

definePlugin({
    name: "NoMosaic",
    description: "Removes Discord image mosaic",
    tags: ["Media", "Appearance", "Chat"],
    authors: [Devs.AutumnVN],
    isVencord: true,
    settings,
});
