import { definePluginSettings } from "@api/Settings";
import { registerStyle, unregisterStyle } from "@api/Styles";
import { Devs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

const STYLE_ID = "character-counter";
const CHAR_COUNTER_CSS = `
.vc-charCounter-counter {
    font-size: 12px;
    color: var(--text-muted);
    position: absolute;
    bottom: 4px;
    right: 11px;
    pointer-events: none;
    z-index: 2;
    background: transparent;
    transition: color 0.3s ease;
}
.vc-charCounter-count { transition: color 0.3s ease; }
.vc-charCounter-selected { color: var(--brand-500); }
`.trim();

const settings = definePluginSettings({
    colorEffects: {
        type: OptionType.BOOLEAN,
        description: "Enable yellow/red colouring as you get closer to the character limit",
        default: true,
    },
});

definePlugin({
    name: "CharacterCounter",
    description: "Adds a character counter to the chat input",
    tags: ["Utility"],
    authors: [Devs.thororen, Devs.creations],
    isVencord: true,
    settings,

    start() {
        registerStyle(STYLE_ID, CHAR_COUNTER_CSS);
    },

    stop() {
        unregisterStyle(STYLE_ID);
    },
});
