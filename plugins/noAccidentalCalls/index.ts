import { definePluginSettings } from "@api/Settings";
import { setTweak, unsetTweak } from "@api/Tweaks";
import { Devs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

const settings = definePluginSettings({
    voice: {
        type: OptionType.BOOLEAN,
        displayName: "Hide Voice Call button",
        description: "Remove the call button from the top of a DM, which on phones also joins and leaves a call. Desktop removes the video call button with it.",
        default: true,
        onChange() {
            if (active) apply();
        },
    },
});

let active = false;

function apply() {
    if (settings.store.voice) setTweak("dm.call");
    else unsetTweak("dm.call");
}

definePlugin({
    name: "NoAccidentalCalls",
    description: "Hides the call buttons at the top of a DM, so a stray tap can't ring someone.",
    tags: ["Voice", "Chat"],
    authors: [Devs.Kittycord],
    settings,

    start() {
        active = true;
        apply();
    },

    stop() {
        active = false;
        unsetTweak("dm.call");
    },
});
