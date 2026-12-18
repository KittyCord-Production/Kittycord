import { definePluginSettings } from "@api/Settings";
import { setTweak, unsetTweak } from "@api/Tweaks";
import { Devs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

const settings = definePluginSettings({
    keepPlayingInVoice: {
        type: OptionType.BOOLEAN,
        displayName: "No auto-pause",
        description: "Keep Spotify playing after 30 seconds of talking in voice.",
        default: true,
        onChange() {
            if (active) apply();
        },
    },
    keepActivityWhenIdle: {
        type: OptionType.BOOLEAN,
        displayName: "Keep activity while idle",
        description: "Keep showing what you listen to when you go idle.",
        default: true,
        onChange() {
            if (active) apply();
        },
    },
});

let active = false;

function apply() {
    if (settings.store.keepPlayingInVoice) setTweak("spotify-keep-playing-in-voice");
    else unsetTweak("spotify-keep-playing-in-voice");
    if (settings.store.keepActivityWhenIdle) setTweak("spotify-keep-activity-when-idle");
    else unsetTweak("spotify-keep-activity-when-idle");
}

definePlugin({
    name: "SpotifyTweaks",
    description: "Keeps Spotify playing while you talk in voice and keeps its activity while you are idle.",
    tags: ["Media", "Utility", "Activity"],
    authors: [Devs.Kittycord],
    enabledByDefault: true,
    settings,

    start() {
        active = true;
        apply();
    },

    stop() {
        active = false;
        unsetTweak("spotify-keep-playing-in-voice");
        unsetTweak("spotify-keep-activity-when-idle");
    },
});
