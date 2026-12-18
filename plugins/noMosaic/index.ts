import { definePluginSettings } from "@api/Settings";
import { registerStyle } from "@api/Styles";
import { Devs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

const STYLE_ID = "no-mosaic";

const BASE_CSS = `
[class*="mediaAttachmentsContainer"],
[class*="imageGrid"],
[class*="oneByOneGrid"],
[class*="twoByTwoGrid"],
[class*="threeByThreeGrid"] {
    display: flex !important;
    flex-direction: column !important;
    gap: 4px !important;
    max-width: 550px !important;
    grid-template-columns: none !important;
}
[class*="mosaicItem"],
[class*="visualMediaItemContainer"] {
    width: auto !important;
    max-width: 100% !important;
    height: auto !important;
    border-radius: 4px !important;
}
`;

const INLINE_VIDEO_CSS = `
[class*="mosaicItem"] video,
[class*="visualMediaItemContainer"] video {
    pointer-events: auto !important;
    max-height: 350px !important;
    width: auto !important;
}
`;

let running = false;
let removeStyle: (() => void) | undefined;

function applyStyle(inlineVideo?: boolean): void {
    removeStyle?.();
    removeStyle = undefined;
    if (!running) return;
    const useInlineVideo = typeof inlineVideo === "boolean" ? inlineVideo : Boolean(settings.store.inlineVideo);
    const css = useInlineVideo ? `${BASE_CSS}\n${INLINE_VIDEO_CSS}` : BASE_CSS;
    removeStyle = registerStyle(STYLE_ID, css);
}

const settings = definePluginSettings({
    inlineVideo: {
        description: "Play videos without carousel modal",
        type: OptionType.BOOLEAN,
        default: true,
        restartNeeded: true,
        onChange(v: boolean) {
            if (running) applyStyle(v);
        },
    },
});

definePlugin({
    name: "NoMosaic",
    description: "Removes Discord image mosaic",
    tags: ["Media", "Appearance", "Chat"],
    authors: [Devs.AutumnVN],
    isVencord: true,
    settings,

    start() {
        running = true;
        applyStyle();
    },

    stop() {
        running = false;
        removeStyle?.();
        removeStyle = undefined;
    },
});
