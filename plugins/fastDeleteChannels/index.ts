import { addContextMenuItem } from "@api/ContextMenu";
import { RestAPI } from "@api/RestAPI";
import { definePluginSettings } from "@api/Settings";
import { ChannelStore, PermissionStore } from "@api/Stores";
import { Devs, PermissionsBits } from "@utils/constants";
import { confirmAction } from "@utils/modal";
import { showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const VALID_KEYCODES = new Set([
    "Backspace", "Tab", "Enter", "ShiftLeft", "ShiftRight", "ControlLeft", "ControlRight", "AltLeft", "AltRight", "Pause", "CapsLock",
    "Escape", "Space", "PageUp", "PageDown", "End", "Home", "ArrowLeft", "ArrowUp", "ArrowRight", "ArrowDown", "PrintScreen", "Insert",
    "Delete", "Digit0", "Digit1", "Digit2", "Digit3", "Digit4", "Digit5", "Digit6", "Digit7", "Digit8", "Digit9", "KeyA", "KeyB", "KeyC",
    "KeyD", "KeyE", "KeyF", "KeyG", "KeyH", "KeyI", "KeyJ", "KeyK", "KeyL", "KeyM", "KeyN", "KeyO", "KeyP", "KeyQ", "KeyR", "KeyS", "KeyT",
    "KeyU", "KeyV", "KeyW", "KeyX", "KeyY", "KeyZ", "MetaLeft", "MetaRight", "ContextMenu", "Numpad0", "Numpad1", "Numpad2", "Numpad3",
    "Numpad4", "Numpad5", "Numpad6", "Numpad7", "Numpad8", "Numpad9", "NumpadMultiply", "NumpadAdd", "NumpadSubtract", "NumpadDecimal",
    "NumpadDivide", "F1", "F2", "F3", "F4", "F5", "F6", "F7", "F8", "F9", "F10", "F11", "F12", "NumLock", "ScrollLock",
]);

const settings = definePluginSettings({
    keyBind: {
        description: "The key to toggle trash when pressed.",
        type: OptionType.STRING,
        default: "KeyZ",
        isValid: (value: string) => VALID_KEYCODES.has(value),
    },
    reqCtrl: {
        description: "Require control to be held.",
        type: OptionType.BOOLEAN,
        default: true,
    },
    reqShift: {
        description: "Require shift to be held.",
        type: OptionType.BOOLEAN,
        default: true,
    },
    reqAlt: {
        description: "Require alt to be held.",
        type: OptionType.BOOLEAN,
        default: false,
    },
});

const cleanups: (() => void)[] = [];

function handleDeleteContext(event: Equicord.UiClickEvent): void {
    const channelId = event.channelId;
    if (!channelId) {
        showToast?.("FastDeleteChannels: no channel in context", "warning");
        return;
    }
    const ch = ChannelStore.getChannel(channelId);
    if (!ch?.guild_id) {
        showToast?.("Select a server channel or thread.", "warning");
        return;
    }
    if (!PermissionStore.can(PermissionsBits.MANAGE_CHANNELS, ch)) return;
    const label = ch.name ? `#${ch.name} (${channelId})` : channelId;
    confirmAction({
        title: "Fast Delete Channel",
        body: `Permanently delete channel ${label}? This cannot be undone.`,
        confirmText: "Delete Channel",
        onConfirm() {
            void RestAPI.del(`/channels/${channelId}`)
                .then(() => {
                    showToast?.(`FastDeleteChannels: deleted ${label}`, "success");
                })
                .catch(() => {
                    showToast?.(`FastDeleteChannels: failed to delete ${label}`, "danger");
                });
        },
    });
}

definePlugin({
    name: "FastDeleteChannels",
    description: "Adds a trash icon to delete channels",
    tags: ["Servers", "Utility"],
    authors: [Devs.thororen],
    settings,

    start() {
        const menuItem = {
            icon: "icons/Trash.svg",
            id: "vc-fast-delete-channel",
            label: "Fast Delete Channel",
            danger: true,
            render: ({ channelId }: Equicord.ContextMenuContext) => {
                const ch = channelId ? ChannelStore.getChannel(channelId) : undefined;
                return ch?.guild_id && PermissionStore.can(PermissionsBits.MANAGE_CHANNELS, ch) ? {} : null;
            },
            onClick: handleDeleteContext,
        };
        cleanups.push(
            addContextMenuItem("channel-context", menuItem),
            addContextMenuItem("channel-category-context", menuItem),
            addContextMenuItem("thread-context", menuItem),
        );
    },

    stop() {
        while (cleanups.length) cleanups.pop()?.();
    },
});
