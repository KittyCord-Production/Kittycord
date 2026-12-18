import { definePluginSettings, migratePluginSettings } from "@api/Settings";
import { Devs, EquicordDevs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

function normalizeHex(raw: string, fallback: string): string {
    const trimmed = raw.trim();
    if (/^#[0-9a-f]{6}$/i.test(trimmed)) return trimmed.toUpperCase();
    if (/^[0-9a-f]{6}$/i.test(trimmed)) return `#${trimmed.toUpperCase()}`;
    return fallback;
}

const settings = definePluginSettings({
    buddy: {
        description: "Pick a cursor buddy",
        type: OptionType.SELECT,
        options: [
            { label: "Oneko", value: "oneko", default: true },
            { label: "Fatass Horse", value: "fathorse" },
        ],
    },
    speed: {
        description: "Speed of your buddy",
        type: OptionType.NUMBER,
        default: 10,
        isValid: (value: number) => value >= 0 || "Speed must be bigger than 0",
    },
    fps: {
        description: "Framerate of your buddy",
        type: OptionType.NUMBER,
        default: 24,
        isValid: (value: number) => value > 0 || "Framerate must be bigger than 0",
    },
    onekoSection: {
        type: OptionType.COMPONENT,
        description: "Oneko settings section",
        render(): Equicord.UiNode {
            return {
                type: "stack",
                gap: 6,
                children: [
                    { type: "heading", title: "Oneko" },
                    { type: "divider" },
                ],
            };
        },
    },
    onekoColorSettings: {
        type: OptionType.COMPONENT,
        description: "Oneko fur and outline colors",
        render(): Equicord.UiNode {
            return {
                type: "stack",
                gap: 8,
                children: [
                    {
                        type: "row",
                        gap: 12,
                        children: [
                            { type: "text", text: "Fur Color", size: 13, weight: 600, color: "muted", width: 120 },
                            {
                                type: "input",
                                id: "oneko-fur",
                                value: settings.store.furColor,
                                placeholder: "#FFFFFF",
                                action: "set-fur",
                            },
                        ],
                    },
                    {
                        type: "row",
                        gap: 12,
                        children: [
                            { type: "text", text: "Outline Color", size: 13, weight: 600, color: "muted", width: 120 },
                            {
                                type: "input",
                                id: "oneko-outline",
                                value: settings.store.outlineColor,
                                placeholder: "#000000",
                                action: "set-outline",
                            },
                        ],
                    },
                ],
            };
        },
        onAction(action: string, value?: string) {
            if (action === "set-fur" && typeof value === "string") {
                settings.store.furColor = normalizeHex(value, "#FFFFFF");
            }
            if (action === "set-outline" && typeof value === "string") {
                settings.store.outlineColor = normalizeHex(value, "#000000");
            }
        },
    },
    furColor: {
        description: "Fur hex color for Oneko",
        type: OptionType.STRING,
        default: "#FFFFFF",
        hidden: true,
        disabled() { return this.store.buddy !== "oneko"; },
    },
    outlineColor: {
        description: "Outline hex color for Oneko",
        type: OptionType.STRING,
        default: "#000000",
        hidden: true,
        disabled() { return this.store.buddy !== "oneko"; },
    },
    fathorseSection: {
        type: OptionType.COMPONENT,
        description: "Fatass Horse settings section",
        render(): Equicord.UiNode {
            return {
                type: "stack",
                gap: 6,
                children: [
                    { type: "heading", title: "Fatass Horse" },
                    { type: "divider" },
                ],
            };
        },
    },
    size: {
        description: "Size of the fatass horse",
        type: OptionType.NUMBER,
        default: 120,
        isValid: (value: number) => value > 0 || "Size must be bigger than 0",
        disabled() { return this.store.buddy !== "fathorse"; },
    },
    fade: {
        description: "If the horse should fade when the cursor is near",
        type: OptionType.BOOLEAN,
        default: true,
        disabled() { return this.store.buddy !== "fathorse"; },
    },
    freeroam: {
        description: "If the horse should roam freely when idle",
        type: OptionType.BOOLEAN,
        default: true,
        disabled() { return this.store.buddy !== "fathorse"; },
    },
    shake: {
        description: "If the horse should shake the window when it's walking",
        type: OptionType.BOOLEAN,
        default: false,
        disabled() { return this.store.buddy !== "fathorse"; },
    },
});

migratePluginSettings("CursorBuddy", "Oneko", "oneko");

definePlugin({
    name: "CursorBuddy",
    description: "Adds a sprite that follows your cursor.",
    tags: ["Appearance", "Customisation", "Fun"],
    authors: [Devs.Ven, Devs.adryd, EquicordDevs.nexpid, EquicordDevs.ZcraftElite],
    settings,
});
