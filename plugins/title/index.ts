import { definePluginSettings } from "@api/Settings";
import { Devs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

const settings = definePluginSettings({
    title: {
        type: OptionType.STRING,
        default: "Kittycord",
        description: "Window title prefix",
    },
});

definePlugin({
    name: "Title",
    description: "Replaces the window title prefix",
    tags: ["Customisation"],
    authors: [Devs.Kyuuhachi],
    settings,
});
