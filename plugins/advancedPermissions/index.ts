import { definePluginSettings } from "@api/Settings";
import { EquicordDevs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

const settings = definePluginSettings({
    simplifiedCard: {
        type: OptionType.SELECT,
        description: "What to do with Discord's simplified permissions card",
        options: [
            { label: "Hide it", value: "hide", default: true },
            { label: "Make it collapsible", value: "collapse" },
            { label: "Leave it visible", value: "show" },
        ],
    },
    collapsedByDefault: {
        type: OptionType.BOOLEAN,
        default: false,
        description: "Start the simplified permissions collapsed.",
        disabled: (): boolean => settings.store.simplifiedCard !== "collapse",
    },
});

definePlugin({
    name: "AdvancedPermissions",
    description: "Show advanced permissions card by default.",
    authors: [EquicordDevs.bastih18],
    tags: ["Utility"],
    settings,
});
