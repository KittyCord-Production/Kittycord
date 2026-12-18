import { definePluginSettings } from "@api/Settings";
import { registerStyle, unregisterStyle } from "@api/Styles";
import { EquicordDevs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

const STYLE_ID = "wiggly-text-keyframes";
let running = false;

const dirMap = {
    x: "0.6s wiggle-wavy-x alternate ease-in-out infinite",
    y: "1.2s wiggle-wavy-y linear infinite",
};

const settings = definePluginSettings({
    intensity: {
        type: OptionType.SLIDER,
        description: "Animation intensity in px",
        markers: [1, 2, 3, 4, 5, 6, 7, 8, 9, 10],
        default: 4,
        onChange() {
            if (running) updateStyles();
        },
    },
});

function updateStyles(): void {
    const inten = `${Number(settings.store.intensity) || 4}px`;
    registerStyle(
        STYLE_ID,
        `
.wiggle-inner {
    position: relative;
    top: 0;
    left: 0;
}
.wiggle-inner.wiggle-inner-x {
    animation: ${dirMap.x};
}
.wiggle-inner.wiggle-inner-y {
    animation: ${dirMap.y};
}
.wiggle-inner.wiggle-inner-xy {
    animation: ${dirMap.x}, ${dirMap.y};
}
@keyframes wiggle-wavy-x {
    from { left: -${inten}; }
    to { left: ${inten}; }
}
@keyframes wiggle-wavy-y {
    0% { top: 0; animation-timing-function: ease-out; }
    25% { top: -${inten}; animation-timing-function: ease-in; }
    50% { top: 0; animation-timing-function: ease-out; }
    75% { top: ${inten}; animation-timing-function: ease-in; }
}`.trim(),
    );
}

definePlugin({
    name: "WigglyText",
    description: "Adds a new markdown formatting that makes text wiggly.",
    tags: ["Appearance", "Customisation", "Fun"],
    authors: [EquicordDevs.nexpid],
    settings,

    start() {
        running = true;
        updateStyles();
    },

    stop() {
        running = false;
        unregisterStyle(STYLE_ID);
    },
});
