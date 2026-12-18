import { definePluginSettings } from "@api/Settings";
import { registerStyle } from "@api/Styles";
import { Devs } from "@utils/constants";
import { showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const STYLE_ID = "better-audio-player-style";

const VISUALIZER_CSS = `.vc-better-audio-player-canvas {
    position: absolute;
    top: 0;
    left: 0;
    width: 100%;
    height: 100%;
    pointer-events: none;
    z-index: 1;
    border: none;
    border-radius: inherit;
}`;

let normalizing = false;

function parseHexToRgb(raw: string): [number, number, number] | null {
    const clean = raw.trim().replace(/^#/, "");
    if (/^[0-9a-f]{3}$/i.test(clean)) {
        return [
            parseInt(clean[0] + clean[0], 16),
            parseInt(clean[1] + clean[1], 16),
            parseInt(clean[2] + clean[2], 16),
        ];
    }
    if (/^[0-9a-f]{6}$/i.test(clean)) {
        return [
            parseInt(clean.slice(0, 2), 16),
            parseInt(clean.slice(2, 4), 16),
            parseInt(clean.slice(4, 6), 16),
        ];
    }
    return null;
}

function validateColor(value: string, key: "oscilloscopeColor" | "spectrographColor", fallback: string): void {
    if (normalizing) return;
    const trimmed = String(value ?? "").trim();
    const rgbMatch = trimmed.match(/^(\d{1,3})\s*,\s*(\d{1,3})\s*,\s*(\d{1,3})$/);
    if (rgbMatch) {
        const nums = [Number(rgbMatch[1]), Number(rgbMatch[2]), Number(rgbMatch[3])];
        if (nums.every(n => n >= 0 && n <= 255)) return;
    }

    const fromHex = parseHexToRgb(trimmed);
    if (fromHex) {
        normalizing = true;
        try {
            settings.store[key] = `${fromHex[0]}, ${fromHex[1]}, ${fromHex[2]}`;
        } finally {
            normalizing = false;
        }
        return;
    }

    showToast?.(`Invalid color format for ${key}, use "R, G, B" or "#RRGGBB"`, "critical");
    normalizing = true;
    try {
        settings.store[key] = fallback;
    } finally {
        normalizing = false;
    }
}

const settings = definePluginSettings({
    oscilloscope: {
        type: OptionType.BOOLEAN,
        description: "Enable oscilloscope visualizer.",
        default: true,
    },
    spectrograph: {
        type: OptionType.BOOLEAN,
        description: "Enable spectrograph visualizer.",
        default: true,
    },
    oscilloscopeSolidColor: {
        type: OptionType.BOOLEAN,
        description: "Use a solid color for the oscilloscope.",
        default: false,
    },
    oscilloscopeColor: {
        type: OptionType.STRING,
        description: "Color for the oscilloscope (R, G, B or #hex).",
        default: "255, 255, 255",
        onChange: value => validateColor(value, "oscilloscopeColor", "255, 255, 255"),
    },
    spectrographSolidColor: {
        type: OptionType.BOOLEAN,
        description: "Use a solid color for the spectrograph.",
        default: false,
    },
    spectrographColor: {
        type: OptionType.STRING,
        description: "Color for the spectrograph (R, G, B or #hex).",
        default: "33, 150, 243",
        onChange: value => validateColor(value, "spectrographColor", "33, 150, 243"),
    },
});

let removeStyle: (() => void) | null = null;

definePlugin({
    name: "BetterAudioPlayer",
    description: "Adds a spectrograph and oscilloscope visualizer to audio attachment players.",
    tags: ["Appearance", "Media", "Voice"],
    authors: [Devs.creations],
    settings,

    start() {
        removeStyle = registerStyle(STYLE_ID, VISUALIZER_CSS);
    },

    stop() {
        removeStyle?.();
        removeStyle = null;
    },
});
