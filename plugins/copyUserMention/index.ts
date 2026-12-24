import { addContextMenuItem } from "@api/ContextMenu";
import { copyToClipboard } from "@utils/clipboard";
import { Devs, EquicordDevs } from "@utils/constants";
import definePlugin from "@utils/types";

let removeItem: (() => void) | undefined;

definePlugin({
    name: "CopyUserMention",
    description: "Adds a button to copy user's mention on the user context menu, works best with ValidUser.",
    tags: ["Chat", "Utility"],
    authors: [EquicordDevs.Cortex, Devs.castdrian],

    start() {
        removeItem = addContextMenuItem("user-context", {
            id: "vc-copy-user-mention",
            label: "Copy User Mention",
            icon: "icons/At.svg",
            requires: "user",
            onClick: ({ userId }) => userId && copyToClipboard?.(`<@${userId}>`),
        });
    },

    stop() {
        removeItem?.();
        removeItem = undefined;
    },
});
