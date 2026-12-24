import { definePluginSettings } from "@api/Settings";
import { registerStyle, unregisterStyle } from "@api/Styles";
import { getLegacyUserSetting, getUserSetting, updateUserSettings } from "@api/UserSettings";
import { Devs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

const DEFAULT_COLOR = "313338";
const VARS_STYLE_ID = "client-theme-color";

const COLOR_PRESETS = [
    "#1E1514", "#172019", "#13171B", "#1C1C28", "#402D2D",
    "#3A483D", "#344242", "#313D4B", "#2D2F47", "#322B42",
    "#3C2E42", "#422938", "#b6908f", "#bfa088", "#d3c77d",
    "#86ac86", "#88aab3", "#8693b5", "#8a89ba", "#ad94bb",
] as const;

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

function getStoredColor(): string {
    return sanitizeHex(settings.store.color);
}

function applyThemeColor(hex: string): void {
    const clean = sanitizeHex(hex);
    const { hue, saturation, lightness } = hexToHSL(clean);
    registerStyle(
        VARS_STYLE_ID,
        `:root {\n    --equicord-client-theme: #${clean};\n    --theme-h: ${hue};\n    --theme-s: ${saturation}%;\n    --theme-l: ${lightness}%;\n}`,
    );
}

const settings = definePluginSettings({
    color: {
        type: OptionType.COMPONENT,
        default: DEFAULT_COLOR as string,
        displayName: "Theme Color",
        render(): Equicord.UiNode {
            const currentHex = getStoredColor();
            const currentTheme = String(getLegacyUserSetting<string>("theme", "dark") || "dark");
            const isLightTheme = currentTheme === "light";
            const oppositeTheme = isLightTheme ? "Dark" : "Light";
            const oppositeValue = isLightTheme ? "dark" : "light";
            const nitroThemeEnabled = getUserSetting("appearance", "clientThemeSettings")?.getSetting()?.backgroundGradientPresetId != null;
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

            if (contrastWarning || nitroThemeEnabled) {
                children.push({
                    type: "notice",
                    color: "warn",
                    text: [
                        "Your theme won't look good!",
                        contrastWarning && "> Selected color won't contrast well with text",
                        nitroThemeEnabled && "> Nitro themes aren't supported",
                    ].filter(Boolean).join("\n"),
                });
                if (contrastWarning && fixableContrast) {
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
                    void updateUserSettings({ theme: nextTheme }).catch(() => { });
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
                settings.store.color = next;
                applyThemeColor(next);
            }
        },
    },
    resetColor: {
        type: OptionType.COMPONENT,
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
                settings.store.color = DEFAULT_COLOR;
                applyThemeColor(DEFAULT_COLOR);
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
    },
});
