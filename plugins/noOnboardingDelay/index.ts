import { Devs } from "@utils/constants";
import definePlugin from "@utils/types";

definePlugin({
    name: "NoOnboardingDelay",
    description: "Skips the slow and annoying onboarding delay",
    tags: ["Utility", "Servers"],
    authors: [Devs.nekohaxx],
    isVencord: true,
});
