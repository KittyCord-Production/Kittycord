import { registerStyle } from "@api/Styles";
import { Devs } from "@utils/constants";
import definePlugin from "@utils/types";

const COLOR_SIGHTED_CSS = `
[class*="pointerEvents"] rect[mask*="status"],
[class*="dots_"] rect[mask*="status"],
svg[class*="mask_"] rect[mask*="status"] {
    mask: none !important;
    rx: 50% !important;
    ry: 50% !important;
}
`.trim();

let removeStyle: (() => void) | null = null;

definePlugin({
    name: "ColorSighted",
    description: "Removes the colorblind-friendly icons from statuses, just like 2015-2017 Discord",
    tags: ["Appearance", "Accessibility"],
    authors: [Devs.lewisakura],
    isVencord: true,

    start() {
        removeStyle = registerStyle("color-sighted", COLOR_SIGHTED_CSS);
    },

    stop() {
        removeStyle?.();
        removeStyle = null;
    },
});
