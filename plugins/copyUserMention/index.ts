import { addContextMenuItem } from "@api/ContextMenu";
import { copyToClipboard } from "@utils/clipboard";
import { Devs, EquicordDevs } from "@utils/constants";
import definePlugin from "@utils/types";

let removeMenu: (() => void) | null = null;

definePlugin({
    name: "CopyUserMention",
    description: "Adds a button to copy user's mention on the user context menu, works best with ValidUser.",
    tags: ["Chat", "Utility"],
    authors: [EquicordDevs.Cortex, Devs.castdrian],

    start() {
        removeMenu = addContextMenuItem("user-context", {
            icon: "icons/At.svg",
            id: "vc-copy-user-mention",
            label: "Copy User Mention",
            requires: "user",
            onClick(event) {
                if (event.userId) copyToClipboard?.(`<@${event.userId}>`);
            },
        });
    },

    stop() {
        removeMenu?.();
        removeMenu = null;
    },
});
