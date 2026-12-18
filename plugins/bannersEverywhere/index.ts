import { definePluginSettings } from "@api/Settings";
import { registerStyle } from "@api/Styles";
import { Devs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

const STYLE_ID = "banners-everywhere-style";

const MEMBER_LIST_CSS = `.vc-banners-everywhere-memberlist {
    position: absolute;
    left: 0;
    border-radius: var(--radius-sm);
    opacity: 0.8;
    -webkit-mask-image: linear-gradient(to right, transparent 20%, #fff);
    mask-image: linear-gradient(to right, transparent 20%, #fff);
    object-fit: cover;
    width: 100%;
    height: 100%;
    cursor: pointer;
}

.vc-banners-everywhere-memberlist ~ div {
    z-index: 1;
}`;

let removeStyle: (() => void) | null = null;

const settings = definePluginSettings({
    animate: {
        description: "Animate banners",
        type: OptionType.BOOLEAN,
        default: false,
    },
    preferNameplate: {
        description: "prefer nameplate over banner",
        type: OptionType.BOOLEAN,
        default: false,
    },
});

definePlugin({
    name: "BannersEverywhere",
    description: "Displays banners in the member list ",
    tags: ["Appearance", "Customisation"],
    authors: [Devs.ImLvna, Devs.AutumnVN],
    settings,

    start() {
        removeStyle = registerStyle(STYLE_ID, MEMBER_LIST_CSS);
    },

    stop() {
        removeStyle?.();
        removeStyle = null;
    },
});
