import { definePluginSettings } from "@api/Settings";
import { Devs } from "@utils/constants";
import { log } from "@utils/Logger";
import definePlugin, { OptionType } from "@utils/types";

import { closeDialogs, openEditor, openGallery } from "./dialogs";
import { clearTheme, isOn, saved, showTheme, turnOff } from "./store";

function settingButton(id: string, label: string, description: string, action: string, icon?: string): Equicord.UiNode {
    const children: Equicord.UiNode[] = [];
    children.push(icon !== undefined
        ? { type: "button", id, label, icon, variant: "secondary", action }
        : { type: "button", id, label, variant: "secondary", action });
    children.push({ type: "text", text: description, size: 12, color: "muted" });
    return { type: "stack", gap: 4, children };
}

const settings = definePluginSettings({
    studio: {
        type: OptionType.COMPONENT,
        displayName: "Open Studio",
        description: "Pick your colors.",
        render() {
            return settingButton("kittycord-studio-open", "Open Studio", "Pick your colors.", "open", "icons/Pencil.svg");
        },
        onAction(action) {
            if (action === "open") openEditor();
        },
    },
    gallery: {
        type: OptionType.COMPONENT,
        displayName: "Browse community themes",
        description: "Apply a theme other people shared.",
        render() {
            return settingButton(
                "kittycord-studio-gallery",
                "Browse community themes",
                "Apply a theme other people shared.",
                "open",
                "icons/MagnifyingGlass.svg",
            );
        },
        onAction(action) {
            if (action === "open") void openGallery();
        },
    },
    off: {
        type: OptionType.COMPONENT,
        displayName: "Turn off",
        description: "Go back to Discord's look.",
        render() {
            return settingButton("kittycord-studio-off", "Turn off", "Go back to Discord's look.", "off");
        },
        onAction(action) {
            if (action === "off") turnOff();
        },
    },
});

definePlugin({
    name: "KittycordStudio",
    description: "Build your own theme from a few colors, or pick one from the community.",
    authors: [Devs.Kittycord],
    enabledByDefault: true,
    settings,

    start() {
        if (!isOn()) return;
        const error = showTheme(saved());
        if (error !== null) log.warn(error);
    },

    stop() {
        closeDialogs();
        clearTheme();
    },
});
