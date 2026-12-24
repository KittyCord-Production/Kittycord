import { addContextMenuItem } from "@api/ContextMenu";
import { copyToClipboard } from "@utils/clipboard";
import { Devs } from "@utils/constants";
import definePlugin from "@utils/types";

let removeItem: (() => void) | undefined;

definePlugin({
    name: "CopyUserURLs",
    description: "Adds a 'Copy User URL' option to the user context menu.",
    tags: ["Utility", "Friends"],
    authors: [Devs.castdrian],
    isVencord: true,

    start() {
        removeItem = addContextMenuItem("user-context", {
            id: "vc-copy-user-url",
            label: "Copy User URL",
            icon: "icons/Link.svg",
            requires: "user",
            onClick: ({ userId }) => userId && copyToClipboard?.(`<https://discord.com/users/${userId}>`),
        });
    },

    stop() {
        removeItem?.();
        removeItem = undefined;
    },
});
