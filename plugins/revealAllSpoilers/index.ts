import { Devs } from "@utils/constants";
import definePlugin from "@utils/types";

definePlugin({
    name: "RevealAllSpoilers",
    description: "Reveal all spoilers in a message by Ctrl-clicking a spoiler, or in the chat with Ctrl+Shift-click",
    tags: ["Accessibility", "Chat", "Shortcuts", "Utility"],
    authors: [Devs.whqwert],
    isVencord: true,
});
