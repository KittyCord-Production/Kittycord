import { definePluginSettings } from "@api/Settings";
import { setTweak, unsetTweak } from "@api/Tweaks";
import { Devs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

const settings = definePluginSettings({
    reactionCount: {
        description: "Number of quick reactions (1-20)",
        type: OptionType.NUMBER,
        default: 5,
        min: 1,
        max: 20,
        onChange() {
            if (active) apply();
        },
    },
    frequentEmojis: {
        description: "Use frequently used emojis instead of favorite emojis",
        type: OptionType.BOOLEAN,
        restartNeeded: true,
        default: true,
    },
    rows: {
        description: "Rows of quick reactions to display",
        type: OptionType.SLIDER,
        default: 2,
        markers: [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16],
    },
    columns: {
        description: "Columns of quick reactions to display",
        type: OptionType.SLIDER,
        default: 4,
        markers: [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12],
    },
    compactMode: {
        description: "Scales the buttons to 75% of their original scale, whilst increasing the inner emoji to 125% scale. Emojis will be 93.75% of the original size. Recommended to have a minimum of 5 columns",
        type: OptionType.BOOLEAN,
        default: false,
    },
    scroll: {
        description: "Enable scrolling the list of emojis",
        type: OptionType.BOOLEAN,
        default: true,
    },
});

let active = false;

function quickCount() {
    return Math.min(20, Math.max(1, Math.round(Number(settings.store.reactionCount) || 5)));
}

function apply() {
    setTweak(`quick-reactions-${quickCount()}`);
}

definePlugin({
    name: "MoreQuickReactions",
    description: "Improves the quick react buttons in the message context menu.",
    tags: ["Emotes", "Reactions", "Customisation", "Shortcuts"],
    authors: [Devs.Ven, Devs.Sqaaakoi, Devs.iamme],
    isVencord: true,
    isModified: true,
    enabledByDefault: true,
    settings,

    start() {
        active = true;
        apply();
    },

    stop() {
        active = false;
        unsetTweak(`quick-reactions-${quickCount()}`);
    },
});
