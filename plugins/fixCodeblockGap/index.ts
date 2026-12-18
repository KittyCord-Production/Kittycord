import { registerStyle, unregisterStyle } from "@api/Styles";
import { Devs } from "@utils/constants";
import definePlugin from "@utils/types";

const STYLE_ID = "fix-codeblock-gap";
const STYLE_CSS = `
pre { margin-bottom: 0 !important; }
pre + br, code + br { display: none !important; }
`;

definePlugin({
    name: "FixCodeblockGap",
    description: "Removes the gap between codeblocks and text below it",
    tags: ["Appearance"],
    authors: [Devs.Grzesiek11],
    isVencord: true,

    start() {
        registerStyle(STYLE_ID, STYLE_CSS);
    },

    stop() {
        unregisterStyle(STYLE_ID);
    },
});
