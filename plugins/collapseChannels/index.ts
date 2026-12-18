import { addHeaderBarButton, updateHeaderBarButton } from "@api/HeaderBar";
import { addKeyListener, KeyboardEvent, removeKeyListener } from "@api/Keyboard";
import { definePluginSettings } from "@api/Settings";
import * as Storage from "@api/Storage";
import { setTweak, unsetTweak } from "@api/Tweaks";
import { Devs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

const BUTTON_ID = "collapse-channels";
const STORAGE_KEY = "collapsed";

const settings = definePluginSettings({
    button: {
        type: OptionType.BOOLEAN,
        displayName: "Button in the channel header",
        description: "Show the toggle next to the member list button.",
        default: true,
        onChange() {
            if (active) syncButton();
        },
    },
    shortcut: {
        type: OptionType.BOOLEAN,
        displayName: "Toggle with Ctrl+Shift+B",
        description: "Toggle the channel list while Discord is focused.",
        default: true,
        onChange() {
            if (active) syncShortcut();
        },
    },
    remember: {
        type: OptionType.BOOLEAN,
        displayName: "Stay collapsed after a restart",
        description: "Keep the channel list collapsed after a restart.",
        default: true,
        onChange() {
            if (active) saveState();
        },
    },
});

let active = false;
let collapsed = false;
let removeButton: (() => void) | undefined;
let shortcutListening = false;

function buttonState() {
    return {
        icon: collapsed ? "icons/PanelClosed.svg" : "icons/PanelOpen.svg",
        tooltip: collapsed ? "Show Channel List" : "Hide Channel List",
    };
}

function refreshButton() {
    if (removeButton) updateHeaderBarButton(BUTTON_ID, buttonState());
}

function saveState() {
    Storage.set(STORAGE_KEY, collapsed && settings.store.remember);
}

function collapse(on: boolean) {
    if (on) {
        if (!setTweak("collapse-channels")) return;
        collapsed = true;
    } else {
        unsetTweak("collapse-channels");
        collapsed = false;
    }
    refreshButton();
    saveState();
}

function toggle() {
    collapse(!collapsed);
}

function syncButton() {
    if (!active || !settings.store.button) {
        removeButton?.();
        removeButton = undefined;
        return;
    }
    if (removeButton) {
        refreshButton();
        return;
    }
    removeButton = addHeaderBarButton(BUTTON_ID, {
        ...buttonState(),
        location: "channeltoolbar",
        active: false,
        color: "default",
        onClick() {
            toggle();
        },
    });
}

function onKeyDown(event: KeyboardEvent) {
    if (event.repeat || !event.ctrlKey || !event.shiftKey || event.altKey || event.metaKey) return;
    if (event.key.toLowerCase() !== "b") return;
    event.preventDefault();
    toggle();
}

function syncShortcut() {
    const wanted = active && settings.store.shortcut;
    if (wanted === shortcutListening) return;
    if (wanted) addKeyListener("keydown", onKeyDown);
    else removeKeyListener("keydown", onKeyDown);
    shortcutListening = wanted;
}

definePlugin({
    name: "CollapseChannels",
    description: "Collapses the channel list to the server rail and brings it back from a header button or shortcut.",
    tags: ["Appearance", "Servers", "Utility"],
    authors: [Devs.Kittycord],
    settings,

    start() {
        active = true;
        if (settings.store.remember && Storage.get<boolean>(STORAGE_KEY, false)) collapse(true);
        syncButton();
        syncShortcut();
    },

    stop() {
        active = false;
        syncButton();
        syncShortcut();
        unsetTweak("collapse-channels");
        collapsed = false;
    },
});
