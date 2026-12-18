import { addContextMenuItem } from "@api/ContextMenu";
import { definePluginSettings } from "@api/Settings";
import { Devs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

import { startCommands, stopCommands } from "./commands";
import { openManager, renderManageSetting, renderPacksSetting, saveMessageAsCommand } from "./manager";
import { closeAllDialogs } from "./modals";
import { openPacks } from "./packs";

let removeSaveMenu: (() => void) | null = null;

const settings = definePluginSettings({
    manage: {
        type: OptionType.COMPONENT,
        displayName: "Manage commands",
        description: "Add, edit and delete your slash commands.",
        render: renderManageSetting,
        onAction(action) {
            if (action === "open") openManager();
        },
    },
    packs: {
        type: OptionType.COMPONENT,
        displayName: "Browse packs",
        description: "Add commands other people shared.",
        render: renderPacksSetting,
        onAction(action) {
            if (action === "open") void openPacks();
        },
    },
});

export default definePlugin({
    name: "CommandStudio",
    description: "Your own slash commands with arguments, several messages in a row and packs to add.",
    tags: ["Chat", "Utility"],
    authors: [Devs.Kittycord],
    enabledByDefault: true,
    settings,

    start() {
        startCommands();
        removeSaveMenu = addContextMenuItem("message", {
            id: "command-studio-save",
            label: "Save as command",
            icon: "icons/Pencil.svg",
            onClick(event) {
                void saveMessageAsCommand(event);
            },
        });
    },

    stop() {
        closeAllDialogs();
        stopCommands();
        removeSaveMenu?.();
        removeSaveMenu = null;
    },
});
