import { Devs } from "@utils/constants";
import definePlugin from "@utils/types";

definePlugin({
    name: "StartupTimings",
    description: "Adds Startup Timings to the Settings menu",
    tags: ["Developers"],
    authors: [Devs.Megu],
    isVencord: true,
    settingsTab: "startupTimings",
});
