import { Devs } from "@utils/constants";
import definePlugin from "@utils/types";

definePlugin({
    name: "DontRoundMyTimestamps",
    description: "Always rounds relative timestamps down, so 7.6y becomes 7y instead of 8y",
    tags: ["Appearance", "Utility"],
    authors: [Devs.Lexi],
    isVencord: true,
});
