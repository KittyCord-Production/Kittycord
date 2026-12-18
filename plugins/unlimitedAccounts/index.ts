import { definePluginSettings } from "@api/Settings";
import { Devs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

const settings = definePluginSettings({
    maxAccounts: {
        description: "Number of accounts that can be added, or 0 for no limit",
        default: 0,
        type: OptionType.NUMBER,
        restartNeeded: true,
    },
});

definePlugin({
    name: "UnlimitedAccounts",
    description: "Increases the amount of accounts you can add.",
    tags: ["Utility"],
    authors: [Devs.thororen],
    settings,
});
