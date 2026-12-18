import { registerStyle } from "@api/Styles";
import { Devs } from "@utils/constants";
import definePlugin from "@utils/types";

const STYLE_ID = "no-typing-animation";
const STYLE_CSS = [
    '[class*="typingDots"] *,',
    '[class*="ellipsis"] [class*="pulsingEllipsisItem"],',
    '[class*="dotCycle"] {',
    "    animation: none !important;",
    "    transition: none !important;",
    "}",
].join("\n");

let removeStyle: (() => void) | null = null;

definePlugin({
    name: "NoTypingAnimation",
    description: "Disables the CPU-intensive typing dots animation",
    tags: ["Appearance"],
    authors: [Devs.AutumnVN],
    isVencord: true,

    start() {
        removeStyle?.();
        removeStyle = registerStyle(STYLE_ID, STYLE_CSS);
    },

    stop() {
        removeStyle?.();
        removeStyle = null;
    },
});
