import { definePluginSettings } from "@api/Settings";
import { setTweak, unsetTweak } from "@api/Tweaks";
import { Devs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

const settings = definePluginSettings({
    gift: {
        type: OptionType.BOOLEAN,
        displayName: "Hide Gift button",
        description: "Remove the Nitro Gift button from the chat composer.",
        default: true,
        onChange() {
            if (active) apply();
        },
    },
    voice: {
        type: OptionType.BOOLEAN,
        displayName: "Hide Voice Message button",
        description: "Remove the Record Voice Message button from the chat composer.",
        default: false,
        onChange() {
            if (active) apply();
        },
    },
});

let active = false;

function apply() {
    if (settings.store.gift) setTweak("composer.gift");
    else unsetTweak("composer.gift");
    if (settings.store.voice) setTweak("Record Voice Message");
    else unsetTweak("Record Voice Message");
}

definePlugin({
    name: "HideComposerButtons",
    description: "Hides the Gift and Voice Message buttons in the message bar.",
    tags: ["Chat", "Utility"],
    authors: [Devs.Kittycord],
    enabledByDefault: true,
    settings,

    start() {
        active = true;
        apply();
    },

    stop() {
        active = false;
        unsetTweak("composer.gift");
        unsetTweak("Record Voice Message");
    },
});
