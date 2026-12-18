import { registerStyle } from "@api/Styles";
import { Devs } from "@utils/constants";
import definePlugin from "@utils/types";

const STYLE_ID = "plain-folder-icon";
const STYLE_CSS = `.vc-plainFolderIcon-plain {
    transition: none !important;
    transform: translateZ(0);
    background-color: color-mix(
        in oklab,
        var(--custom-folder-color, var(--badge-background-default)) 40%,
        transparent
    );
}`;

let unregisterStyle: (() => void) | undefined;

definePlugin({
    name: "PlainFolderIcon",
    description: "Dont show the small guild icons in folders",
    tags: ["Appearance", "Customisation"],
    authors: [Devs.botato],
    isVencord: true,

    start() {
        unregisterStyle = registerStyle(STYLE_ID, STYLE_CSS);
    },

    stop() {
        unregisterStyle?.();
        unregisterStyle = undefined;
    },
});
