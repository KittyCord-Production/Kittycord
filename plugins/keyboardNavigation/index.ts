import { addKeyListener, type KeyboardEvent, removeKeyListener } from "@api/Keyboard";
import { plugins } from "@api/PluginManager";
import { definePluginSettings, migrateSettingFromStorage, Settings } from "@api/Settings";
import { copyToClipboard } from "@utils/clipboard";
import { Devs } from "@utils/constants";
import { openModal } from "@utils/modal";
import { getDebugInfo, openExternal, relaunch, showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const DEFAULT_HOTKEY = ["Control", "Shift", "P"];

function getHotkey(): string[] {
    const keys = settings.store.hotkey;
    return Array.isArray(keys) && keys.length > 0 ? keys : DEFAULT_HOTKEY;
}

function formatHotkey(): string {
    return getHotkey().map(k => k.charAt(0).toUpperCase() + k.slice(1)).join(" + ");
}

const settings = definePluginSettings({
    hotkey: {
        description: "The hotkey to open the command palette.",
        type: OptionType.COMPONENT,
        default: DEFAULT_HOTKEY,
        render(): Equicord.UiNode {
            return {
                type: "stack",
                gap: 6,
                children: [
                    {
                        type: "row",
                        gap: 8,
                        children: [
                            {
                                type: "input",
                                id: "kb-nav-hotkey",
                                value: formatHotkey(),
                                placeholder: "Control + Shift + P",
                                action: "set-hotkey",
                            },
                        ],
                    },
                ],
            };
        },
        onAction(action: string, value?: string) {
            if (action === "set-hotkey" && typeof value === "string") {
                const parsed = value.split("+").map(s => s.trim()).filter(Boolean);
                settings.store.hotkey = parsed.length ? parsed : DEFAULT_HOTKEY;
            }
        },
    },
    allowMouseControl: {
        description: "Allow the mouse to control the command palette.",
        type: OptionType.BOOLEAN,
        default: true,
    },
});

let modal: Equicord.CustomModalHandle | undefined;
let navigate: ((key: string) => void) | undefined;

function onKeyDown(event: KeyboardEvent) {
    if (navigate && ["ArrowUp", "ArrowDown", "Enter"].includes(event.key)) {
        event.preventDefault();
        navigate(event.key);
        return;
    }
    if (event.repeat || modal) return;
    const modifiers: Record<string, boolean> = { control: event.ctrlKey, ctrl: event.ctrlKey, shift: event.shiftKey, meta: event.metaKey, alt: event.altKey };
    const keys = getHotkey().map(key => key.toLowerCase());
    if (!keys.includes(event.key.toLowerCase()) || !keys.every(key => modifiers[key] ?? key === event.key.toLowerCase())) return;
    event.preventDefault();
    let choices = ["Copy Git Info", "Open in Browser", "Open in Github", "Quick Fetch", "Restart Client", "Toggle Plugin"];
    let selected = 0;
    let query = "";
    let plugin = "";
    let prompt = "";
    let filtered = choices;
    function render(): Equicord.UiNode {
        filtered = choices.filter(label => label.toLowerCase().includes(query.toLowerCase()));
        const start = Math.max(0, selected - 19);
        return {
            type: "stack", gap: 6, children: [
                { type: "input", id: "query", action: "search", value: query, placeholder: prompt || "Search the Command Palette" },
                ...filtered.slice(start, start + 20).map((label, i): Equicord.UiNode => ({
                    type: "button", id: String(i), action: String(start + i), label,
                    active: selected === start + i, disabled: !settings.store.allowMouseControl, variant: "secondary",
                })),
            ],
        };
    }
    async function choose(label: string) {
        if (!prompt && !label) return;
        if (prompt) {
            const fetchText = prompt.startsWith("Enter URL");
            modal?.close();
            try {
                const url = new URL(query.trim().replace(/^(?:https?:\/\/)?([\w-]+\.)/i, "https://$1"));
                if (url.protocol !== "https:") throw new Error();
                if (fetchText) {
                    const response = await fetch(url.href);
                    copyToClipboard?.(await response.text());
                    showToast?.("Copied response to clipboard!", "success");
                } else openExternal?.(url.href);
            } catch {
                showToast?.(fetchText ? "Issue fetching URL" : "Invalid URL", "critical");
            }
            return;
        }
        if (plugin) {
            modal?.close();
            Settings.plugins[plugin].enabled = label === "Enable";
            return;
        }
        if (choices !== commands) {
            plugin = label;
            choices = ["Enable", "Disable"];
        } else if (label === "Toggle Plugin") {
            choices = Object.keys(plugins).filter(name => !plugins[name].required).sort();
        } else if (label === "Open in Browser" || label === "Quick Fetch") {
            prompt = label === "Quick Fetch" ? "Enter URL to fetch (GET only)" : "Enter a URL";
            choices = [];
        } else {
            modal?.close();
            if (label === "Restart Client") relaunch?.();
            if (label === "Open in Github") openExternal?.("https://github.com/KittyCord-Production/Kittycord");
            if (label === "Copy Git Info") {
                copyToClipboard?.(`gitHash: ${getDebugInfo?.().gitHash.slice(0, 7)}\ngitRemote: KittyCord-Production/Kittycord`);
                showToast?.("Copied git info to clipboard!", "success");
            }
            return;
        }
        query = "";
        selected = 0;
        modal?.update({ title: prompt ? "Text Input" : "Multiple Choice", body: render() });
    }
    const commands = choices;
    modal = openModal({
        title: "Command Palette",
        body: render(),
        onAction(action, value) {
            if (action === "search") {
                query = value ?? "";
                selected = 0;
                if (!prompt) modal?.update({ body: render() });
            } else if (settings.store.allowMouseControl) void choose(filtered[Number(action)]);
        },
        onClose() {
            navigate = undefined;
            modal = undefined;
        },
    });
    if (!modal.native) {
        modal = undefined;
        return;
    }
    navigate = key => {
        if (key === "Enter") return void choose(filtered[selected]);
        selected = Math.max(0, Math.min(filtered.length - 1, selected + (key === "ArrowDown" ? 1 : -1)));
        modal?.update({ body: render() });
    };
}

definePlugin({
    name: "KeyboardNavigation",
    description: "Allows you to navigate the UI with a keyboard.",
    tags: ["Accessibility", "Shortcuts"],
    authors: [Devs.Ethan],
    settings,
    start() {
        addKeyListener("keydown", onKeyDown);
    },
    stop() {
        removeKeyListener("keydown", onKeyDown);
        modal?.close();
        modal = undefined;
        navigate = undefined;
    },
});

migrateSettingFromStorage("hotkey", "hotkey", keys =>
    Array.isArray(keys) && keys.length > 0 && keys.every(key => typeof key === "string" && key.trim().length > 0));
