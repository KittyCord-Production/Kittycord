import { definePluginSettings } from "@api/Settings";
import * as Storage from "@api/Storage";
import { registerStyle, unregisterStyle } from "@api/Styles";
import { getUserSetting, updateUserSettings } from "@api/UserSettings";
import { Devs } from "@utils/constants";
import { showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const COLOR_KEY = "color";
const DEFAULT_COLOR = "313338";
const VARS_STYLE_ID = "client-theme-color";
const OVERRIDES_STYLE_ID = "vc-clientTheme-overrides";

const COLOR_PRESETS = [
    "#1E1514", "#172019", "#13171B", "#1C1C28", "#402D2D",
    "#3A483D", "#344242", "#313D4B", "#2D2F47", "#322B42",
    "#3C2E42", "#422938", "#b6908f", "#bfa088", "#d3c77d",
    "#86ac86", "#88aab3", "#8693b5", "#8a89ba", "#ad94bb",
] as const;

// Standard Discord visual refresh neutral lightness ramp matching upstream styleUtils.ts
const NEUTRAL_LIGHTNESS_SCALE: Record<string, number> = {
    "--neutral-0-hsl": 100,
    "--neutral-1-hsl": 98.43,
    "--neutral-2-hsl": 97.65,
    "--neutral-4-hsl": 95.69,
    "--neutral-6-hsl": 93.73,
    "--neutral-8-hsl": 91.76,
    "--neutral-10-hsl": 89.8,
    "--neutral-14-hsl": 85.88,
    "--neutral-18-hsl": 81.96,
    "--neutral-22-hsl": 77.65,
    "--neutral-26-hsl": 73.73,
    "--neutral-30-hsl": 69.8,
    "--neutral-34-hsl": 65.88,
    "--neutral-40-hsl": 59.61,
    "--neutral-46-hsl": 53.73,
    "--neutral-50-hsl": 49.8,
    "--neutral-54-hsl": 45.88,
    "--neutral-58-hsl": 41.96,
    "--neutral-62-hsl": 36.86,
    "--neutral-66-hsl": 29.8,
    "--neutral-69-hsl": 20.59,
    "--neutral-72-hsl": 17.65,
    "--neutral-76-hsl": 14.51,
    "--neutral-80-hsl": 12.16,
    "--neutral-84-hsl": 10.2,
    "--neutral-88-hsl": 8.24,
    "--neutral-92-hsl": 6.27,
    "--neutral-96-hsl": 4.31,
    "--neutral-100-hsl": 0,
};

function sanitizeHex(hex: string): string {
    const clean = hex.replace(/^#/, "").trim();
    if (/^[0-9a-fA-F]{6}$/.test(clean)) return clean.toLowerCase();
    if (/^[0-9a-fA-F]{3}$/.test(clean)) {
        return clean.split("").map(c => c + c).join("").toLowerCase();
    }
    return DEFAULT_COLOR;
}

function hexToHSL(hexCode: string): { hue: number; saturation: number; lightness: number; } {
    const r = parseInt(hexCode.substring(0, 2), 16) / 255;
    const g = parseInt(hexCode.substring(2, 4), 16) / 255;
    const b = parseInt(hexCode.substring(4, 6), 16) / 255;

    const cMax = Math.max(r, g, b);
    const cMin = Math.min(r, g, b);
    const delta = cMax - cMin;

    let hue: number;
    let saturation: number;
    let lightness = (cMax + cMin) / 2;

    if (delta === 0) {
        hue = 0;
        saturation = 0;
    } else {
        saturation = delta / (1 - Math.abs(2 * lightness - 1));
        if (cMax === r) hue = ((g - b) / delta) % 6;
        else if (cMax === g) hue = (b - r) / delta + 2;
        else hue = (r - g) / delta + 4;

        hue *= 60;
        if (hue < 0) hue += 360;
    }

    saturation *= 100;
    lightness *= 100;

    return {
        hue: Number(hue.toFixed(2)),
        saturation: Number(saturation.toFixed(2)),
        lightness: Number(lightness.toFixed(2)),
    };
}

function relativeLuminance(hexCode: string): number {
    const normalize = (x: number) => (x <= 0.03928 ? x / 12.92 : ((x + 0.055) / 1.055) ** 2.4);
    const r = normalize(parseInt(hexCode.substring(0, 2), 16) / 255);
    const g = normalize(parseInt(hexCode.substring(2, 4), 16) / 255);
    const b = normalize(parseInt(hexCode.substring(4, 6), 16) / 255);
    return r * 0.2126 + g * 0.7152 + b * 0.0722;
}

function generateNewColorVars(baseLightness: number): string {
    return Object.entries(NEUTRAL_LIGHTNESS_SCALE)
        .map(([name, lightness]) => {
            const offset = lightness - baseLightness;
            const sign = offset >= 0 ? "+" : "-";
            return `    ${name}: var(--theme-h) var(--theme-s) calc(var(--theme-l) ${sign} ${Math.abs(offset).toFixed(2)}%);`;
        })
        .join("\n");
}

function getStoredColor(): string {
    return sanitizeHex(Storage.get<string>(COLOR_KEY, DEFAULT_COLOR));
}

function applyThemeColor(hex: string): void {
    const clean = sanitizeHex(hex);
    const { hue, saturation, lightness } = hexToHSL(clean);
    registerStyle(
        VARS_STYLE_ID,
        `:root {\n    --equicord-client-theme: #${clean};\n    --theme-h: ${hue};\n    --theme-s: ${saturation}%;\n    --theme-l: ${lightness}%;\n}`,
    );
    registerStyle(
        OVERRIDES_STYLE_ID,
        [
            `.theme-light {\n${generateNewColorVars(NEUTRAL_LIGHTNESS_SCALE["--neutral-2-hsl"])}\n}`,
            `.theme-dark {\n${generateNewColorVars(NEUTRAL_LIGHTNESS_SCALE["--neutral-69-hsl"])}\n}`,
        ].join("\n\n"),
    );
}

const settings = definePluginSettings({
    color: {
        type: OptionType.COMPONENT,
        description: "Client theme base hex color",
        render(): Equicord.UiNode {
            const currentHex = getStoredColor();
            const currentTheme = String(getUserSetting<string>("theme", "dark") || "dark");
            const isLightTheme = currentTheme === "light";
            const oppositeTheme = isLightTheme ? "Dark" : "Light";
            const oppositeValue = isLightTheme ? "dark" : "light";
            const lum = relativeLuminance(currentHex);

            let contrastWarning = false;
            let fixableContrast = true;
            if ((isLightTheme && lum < 0.26) || (!isLightTheme && lum > 0.12)) {
                contrastWarning = true;
            }
            if (lum < 0.26 && lum > 0.12) {
                fixableContrast = false;
            }
            if (isLightTheme && lum > 0.65) {
                contrastWarning = true;
                fixableContrast = false;
            }

            const children: Equicord.UiNode[] = [
                { type: "heading", title: "Theme Color", description: "Add a color to your Discord client theme" },
                {
                    type: "color",
                    id: "client-theme-color",
                    value: `#${currentHex}`,
                    placeholder: `#${DEFAULT_COLOR}`,
                    action: "set-color",
                },
                {
                    type: "row",
                    gap: 4,
                    wrap: true,
                    children: COLOR_PRESETS.map(preset => ({
                        type: "button" as const,
                        id: `preset-${preset.slice(1)}`,
                        label: preset,
                        icon: "icons/PaintPalette.svg",
                        variant: preset.slice(1).toLowerCase() === currentHex ? ("primary" as const) : ("secondary" as const),
                        size: "small" as const,
                        action: `preset:${preset.slice(1)}`,
                    })),
                },
            ];

            if (contrastWarning) {
                children.push({
                    type: "notice",
                    color: "warn",
                    text: `Your theme won't look good! Selected color (#${currentHex}) won't contrast well with ${isLightTheme ? "Light" : "Dark"} mode text.`,
                });
                if (fixableContrast) {
                    children.push({
                        type: "button",
                        id: "client-theme-switch-mode",
                        label: `Switch to ${oppositeTheme} mode`,
                        icon: "icons/Sparkles.svg",
                        variant: "danger",
                        size: "small",
                        action: `switch-theme:${oppositeValue}`,
                    });
                }
            }

            return { type: "card", gap: 8, padding: 10, bordered: true, children };
        },
        onAction(action: string, value?: string) {
            if (action.startsWith("switch-theme:")) {
                const nextTheme = action.slice(13);
                if (nextTheme === "dark" || nextTheme === "light") {
                    void updateUserSettings({ theme: nextTheme }).then(() => {
                        showToast?.(`Switched Discord theme to ${nextTheme} mode.`, "success");
                    }).catch(err => {
                        const msg = err instanceof Error ? err.message : String(err);
                        showToast?.(`Failed to switch theme: ${msg}`, "danger");
                    });
                }
                return;
            }

            let next: string | undefined;
            if (action === "set-color" && typeof value === "string") {
                const raw = value.replace(/^#/, "").trim();
                if (!/^[0-9a-fA-F]{6}$/.test(raw)) return;
                next = sanitizeHex(raw);
            } else if (action.startsWith("preset:")) {
                next = sanitizeHex(action.slice(7));
            }
            if (next) {
                Storage.set(COLOR_KEY, next);
                applyThemeColor(next);
            }
        },
    },
    resetColor: {
        type: OptionType.COMPONENT,
        description: "Reset client theme color to default",
        render(): Equicord.UiNode {
            return {
                type: "button",
                id: "client-theme-reset",
                label: "Reset Theme Color",
                icon: "icons/Refresh.svg",
                variant: "secondary",
                action: "reset-color",
            };
        },
        onAction(action: string) {
            if (action === "reset-color") {
                Storage.set(COLOR_KEY, DEFAULT_COLOR);
                applyThemeColor(DEFAULT_COLOR);
                showToast?.("Reset client theme color to default (#313338).", "info");
            }
        },
    },
});

definePlugin({
    name: "ClientTheme",
    description: "Recreation of the old client theme experiment. Add a color to your Discord client theme",
    tags: ["Appearance", "Customisation"],
    authors: [Devs.Nuckyz],
    isVencord: true,
    settings,

    start() {
        applyThemeColor(getStoredColor());
    },

    stop() {
        unregisterStyle(VARS_STYLE_ID);
        unregisterStyle(OVERRIDES_STYLE_ID);
    },
});
