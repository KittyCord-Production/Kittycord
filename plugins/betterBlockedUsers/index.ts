import { registerStyle } from "@api/Styles";
import { EquicordDevs } from "@utils/constants";
import definePlugin from "@utils/types";

const STYLE_CSS = `
[class*="usersList"] [class*="text"] {
    user-select: text !important;
}

.vc-bbu-search,
.vc-bbu-search * {
    border-radius: 0 !important;
}
`;

let removeStyle: (() => void) | null = null;

definePlugin({
    name: "BetterBlockedUsers",
    description: "Allows you to search in blocked users list, make names selectable in settings, skips blocked profile prompt, and groups blocked / ignored messages.",
    tags: ["Appearance", "Shortcuts"],
    authors: [EquicordDevs.TheArmagan],

    start() {
        removeStyle = registerStyle("better-blocked-users", STYLE_CSS);
    },

    stop() {
        removeStyle?.();
        removeStyle = null;
    },
});
