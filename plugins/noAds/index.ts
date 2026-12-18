import { definePluginSettings } from "@api/Settings";
import { setTweak, unsetTweak } from "@api/Tweaks";
import { Devs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

const settings = definePluginSettings({
    nitro: {
        type: OptionType.BOOLEAN,
        displayName: "Hide the Nitro row",
        description: "Hide the Nitro row in the DM list.",
        default: true,
        onChange() {
            if (active) apply();
        },
    },
    shop: {
        type: OptionType.BOOLEAN,
        displayName: "Hide the Shop row",
        description: "Hide the Shop row in the DM list.",
        default: true,
        onChange() {
            if (active) apply();
        },
    },
    quests: {
        type: OptionType.BOOLEAN,
        displayName: "Hide the Quests row",
        description: "Hide the Quests row in the DM list.",
        default: true,
        onChange() {
            if (active) apply();
        },
    },
    gift: {
        type: OptionType.BOOLEAN,
        displayName: "Hide the Gift button",
        description: "Hide the Gift button in the message box.",
        default: true,
        onChange() {
            if (active) apply();
        },
    },
});

let active = false;

function apply() {
    if (settings.store.nitro) setTweak("dm.nitro");
    else unsetTweak("dm.nitro");
    if (settings.store.shop) setTweak("dm.shop");
    else unsetTweak("dm.shop");
    if (settings.store.quests) setTweak("dm.quests");
    else unsetTweak("dm.quests");
    if (settings.store.gift) setTweak("composer.gift");
    else unsetTweak("composer.gift");
}

definePlugin({
    name: "NoAds",
    description: "Hides the Nitro, Shop and Quests rows in the DM list and the Gift button in the message box.",
    tags: ["Appearance", "Utility"],
    authors: [Devs.Kittycord],
    enabledByDefault: true,
    settings,

    start() {
        active = true;
        apply();
    },

    stop() {
        active = false;
        unsetTweak("dm.nitro");
        unsetTweak("dm.shop");
        unsetTweak("dm.quests");
        unsetTweak("composer.gift");
    },
});
