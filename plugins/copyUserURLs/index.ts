import { addContextMenuItem } from "@api/ContextMenu";
import { copyToClipboard } from "@utils/clipboard";
import { Devs } from "@utils/constants";
import definePlugin from "@utils/types";

let removeMenu: (() => void) | null = null;

definePlugin({
    name: "CopyUserURLs",
    description: "Adds a 'Copy User URL' option to the user context menu.",
    tags: ["Utility", "Friends"],
    authors: [Devs.castdrian],
    isVencord: true,

    start() {
        removeMenu = addContextMenuItem("user-context", {
            icon: "icons/Link.svg",
            id: "vc-copy-user-url",
            label: "Copy User URL",
            requires: "user",
            onClick(event) {
                if (event.userId) copyToClipboard?.(`<https://discord.com/users/${event.userId}>`);
            },
        });
    },

    stop() {
        removeMenu?.();
        removeMenu = null;
    },
});
