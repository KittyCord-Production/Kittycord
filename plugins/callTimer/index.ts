import { definePluginSettings } from "@api/Settings";
import { Devs, EquicordDevs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

const settings = definePluginSettings({
    format: {
        type: OptionType.SELECT,
        description: "Compact or human readable format:",
        options: [
            { label: "30:23:00:42", value: "stopwatch", default: true },
            { label: "30d 23h 00m 42s", value: "human" },
        ],
    },
    allCallTimers: {
        type: OptionType.BOOLEAN,
        description: "Add call timer to all users in a server voice channel",
        restartNeeded: true,
        default: false,
    },
    showWithoutHover: {
        type: OptionType.BOOLEAN,
        description: "Always show the timer without needing to hover",
        restartNeeded: true,
        default: false,
    },
    showRoleColor: {
        type: OptionType.BOOLEAN,
        description: "Show the user's role color (if this plugin in enabled)",
        restartNeeded: false,
        default: false,
    },
    trackSelf: {
        type: OptionType.BOOLEAN,
        description: "Also track yourself",
        restartNeeded: false,
        default: false,
    },
    showSeconds: {
        type: OptionType.BOOLEAN,
        description: "Show seconds in the timer",
        restartNeeded: false,
        default: false,
    },
    watchLargeGuilds: {
        type: OptionType.BOOLEAN,
        description: "Track users in large guilds. This may cause lag if you're in a lot of large guilds with active voice users. Tested with up to 2000 active voice users with no issues.",
        restartNeeded: true,
        default: false,
    },
    showInHoverCard: {
        type: OptionType.BOOLEAN,
        description: "Show how long a user has been connected when hovering over them in a voice channel",
        default: true,
        restartNeeded: true,
    },
});

definePlugin({
    name: "CallTimer",
    description: "Add call timers for all users in voice channels and in the connection status.",
    authors: [Devs.Ven, EquicordDevs.MaxHerbold, Devs.D3SOX],
    isVencord: true,
    isModified: true,
    tags: ["Voice", "Utility"],
    settings,
});
