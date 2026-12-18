import { Devs } from "@utils/constants";
import definePlugin from "@utils/types";

definePlugin({
    name: "QuickMention",
    description: "Adds a quick mention button to the message actions bar",
    tags: ["Chat", "Shortcuts"],
    authors: [Devs.kemo],
    isVencord: true,
});
