import { definePluginSettings } from "@api/Settings";
import { registerStyle } from "@api/Styles";
import { EquicordDevs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

const STYLE_ID = "message-colors";
const STYLE_CSS = `
.vc-color-block {
    aspect-ratio: 1/1;
    background: var(--color);
    height: 1rem;
    vertical-align: middle;
    margin-bottom: 0.2rem;
    border-radius: 4px;
    display: inline-block;
    user-select: none;
    box-sizing: border-box;
}
.vc-color-bg {
    background: var(--color);
}
.theme-dark .vc-color-bg.vc-color-bg-invert,
.theme-light .vc-color-bg:not(.vc-color-bg-invert) {
    color: var(--background-secondary-alt);
}
`;

let removeStyle: (() => void) | null = null;

const RenderType = {
    BLOCK: 0,
    FOREGROUND: 1,
    BACKGROUND: 2,
} as const;

const BlockDisplayType = {
    LEFT: 0,
    RIGHT: 1,
    BOTH: 2,
} as const;

const settings = definePluginSettings({
    renderType: {
        type: OptionType.SELECT,
        description: "How to render colors",
        default: RenderType.FOREGROUND,
        options: [
            { label: "Text color", value: RenderType.FOREGROUND, default: true },
            { label: "Block nearby", value: RenderType.BLOCK },
            { label: "Background color", value: RenderType.BACKGROUND },
        ],
    },
    enableShortHexCodes: {
        type: OptionType.BOOLEAN,
        description: "Enable 3 char hex-code like #39f",
        default: true,
        restartNeeded: true,
    },
    blockView: {
        type: OptionType.SELECT,
        description: "Where to display colored block",
        default: BlockDisplayType.RIGHT,
        options: [
            { label: "Right side", value: BlockDisplayType.RIGHT, default: true },
            { label: "Left side", value: BlockDisplayType.LEFT },
            { label: "Both sides", value: BlockDisplayType.BOTH },
        ],
        disabled: (): boolean => settings.store.renderType !== RenderType.BLOCK,
    },
});

definePlugin({
    name: "MessageColors",
    description: "Displays color codes like #FF0042 inside of messages",
    tags: ["Appearance", "Chat"],
    authors: [EquicordDevs.Hen],
    settings,

    start() {
        removeStyle = registerStyle(STYLE_ID, STYLE_CSS);
    },

    stop() {
        removeStyle?.();
        removeStyle = null;
    },
});
