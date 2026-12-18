import { setTweak, unsetTweak } from "@api/Tweaks";
import { Devs } from "@utils/constants";
import definePlugin from "@utils/types";

definePlugin({
    name: "NoF1",
    description: "Disables F1 help bind.",
    tags: ["Utility"],
    authors: [Devs.Cyn],
    isVencord: true,
    enabledByDefault: true,

    start() {
        setTweak("no-f1");
    },

    stop() {
        unsetTweak("no-f1");
    },
});
