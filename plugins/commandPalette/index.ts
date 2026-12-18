import { definePluginSettings } from "@api/Settings";
import * as Storage from "@api/Storage";
import { EquicordDevs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

const HOTKEY_KEY = "hotkey";
const DEFAULT_HOTKEY = "Ctrl+Shift+P";

function currentHotkey(): string {
    return Storage.get<string>(HOTKEY_KEY, DEFAULT_HOTKEY) || DEFAULT_HOTKEY;
}

const settings = definePluginSettings({
    hotkey: {
        type: OptionType.COMPONENT,
        description: "Open palette hotkey",
        render(): Equicord.UiNode {
            const current = currentHotkey();
            return {
                type: "stack",
                gap: 6,
                children: [
                    { type: "text", text: "Open palette hotkey", weight: 600 },
                    {
                        type: "input",
                        id: "cp-hotkey",
                        value: current,
                        placeholder: DEFAULT_HOTKEY,
                        action: "set-hotkey",
                    },
                ],
            };
        },
        onAction(action: string, value?: string) {
            if (action === "set-hotkey" && typeof value === "string") {
                const next = value.trim() || DEFAULT_HOTKEY;
                Storage.set(HOTKEY_KEY, next);
            }
        },
    },
    closeAfterExecute: {
        description: "Close the palette after running a command.",
        type: OptionType.BOOLEAN,
        default: true,
    },
});

definePlugin({
    name: "CommandPalette",
    description: "Raycast style command palette for running actions anywhere in Discord",
    tags: ["Customisation", "Commands", "Shortcuts"],
    authors: [EquicordDevs.justjxke],
    settings,
});
