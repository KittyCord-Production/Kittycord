import { definePluginSettings } from "@api/Settings";
import { setTweak, unsetTweak } from "@api/Tweaks";
import { Devs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

const settings = definePluginSettings({
    messageFade: {
        type: OptionType.BOOLEAN,
        displayName: "Message fade",
        description: "Show new and deleted messages immediately instead of fading them in and out.",
        default: true,
        onChange() {
            if (active) apply();
        },
    },
});

let active = false;

function apply() {
    if (settings.store.messageFade) setTweak("no-animation-message-fade");
    else unsetTweak("no-animation-message-fade");
}

definePlugin({
    name: "NoAnimations",
    description: "Turns off the message fade animation.",
    tags: ["Appearance"],
    authors: [Devs.Kittycord],
    enabledByDefault: true,
    settings,

    start() {
        active = true;
        apply();
    },

    stop() {
        active = false;
        unsetTweak("no-animation-message-fade");
    },
});
