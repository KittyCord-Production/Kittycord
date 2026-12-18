import { setTweak, unsetTweak } from "@api/Tweaks";
import { Devs } from "@utils/constants";
import definePlugin from "@utils/types";

definePlugin({
    name: "SendAndForget",
    description: "Stays in the current channel after forwarding a message to one channel or DM.",
    tags: ["Chat", "Utility"],
    authors: [Devs.Kittycord],
    enabledByDefault: true,

    start() {
        setTweak("stay-after-forward");
    },

    stop() {
        unsetTweak("stay-after-forward");
    },
});
