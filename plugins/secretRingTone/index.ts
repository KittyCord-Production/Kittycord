import { definePluginSettings } from "@api/Settings";
import { Devs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

const settings = definePluginSettings({
    onlySnow: {
        type: OptionType.BOOLEAN,
        description: "Only play the Snow Halation Theme",
        default: false,
        restartNeeded: true,
    },
});

definePlugin({
    name: "SecretRingToneEnabler",
    description: "Always play the secret version of the discord ringtone (except during special ringtone events)",
    tags: ["Notifications", "Fun"],
    authors: [Devs.AndrewDLO, Devs.FieryFlames, Devs.RamziAH],
    isVencord: true,
    settings,

    audioProcessor(data) {
        if (data.audio !== "call_ringing") return;
        data.audio = settings.store.onlySnow || Math.random() < 0.5 ? "call_ringing_snow_halation" : "call_ringing_beat";
    },
});
