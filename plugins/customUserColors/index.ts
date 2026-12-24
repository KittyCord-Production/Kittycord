import * as DataStore from "@api/DataStore";
import { definePluginSettings } from "@api/Settings";
import { EquicordDevs } from "@utils/constants";
import { openModal } from "@utils/modal";
import definePlugin, { OptionType } from "@utils/types";

const DATASTORE_KEY = "kittycord-customcolors";

let colors: Record<string, string> = {};
let active = false;

function openSetColorModal(id: string): void {
    let color = colors[id] && /^[0-9a-f]{6}$/i.test(colors[id]) ? colors[id] : "05afff";
    const render = (): Equicord.UiNode => ({
        type: "stack",
        gap: 8,
        children: [
            { type: "heading", title: "Pick a Color" },
            { type: "color", id: "cuc-color", value: `#${color}`, action: "set-color" },
        ],
    });
    const modal = openModal({
        title: "Custom Color",
        size: "sm",
        body: render(),
        footer: [
            { label: "Save", variant: "primary", action: "save" },
            { label: "Delete Entry", variant: "critical-primary", action: "delete" },
        ],
        onAction(action, value) {
            if (action === "set-color" && typeof value === "string") {
                const hex = value.trim().replace(/^#/, "").toLowerCase();
                if (/^[0-9a-f]{6}$/.test(hex)) color = hex;
                modal.update({ body: render() });
                return;
            }
            if (action === "save") colors[id] = color;
            else if (action === "delete") delete colors[id];
            else return;
            void DataStore.set(DATASTORE_KEY, colors);
            modal.close();
        },
    });
}

const settings = definePluginSettings({
    dmList: {
        type: OptionType.BOOLEAN,
        description: "Users with custom colors defined will have their name in the dm list colored",
        default: true,
    },
    colorInServers: {
        type: OptionType.BOOLEAN,
        description: "If name colors should be changed within servers",
        default: true,
    },
});

definePlugin({
    name: "CustomUserColors",
    description: "Lets you add a custom color to any user, anywhere! Highly recommend to use with typingTweaks and roleColorEverywhere",
    tags: ["Appearance", "Customisation", "Chat"],
    authors: [EquicordDevs.mochienya],
    contextMenus: {
        "user-context": (children, { userId }) => {
            if (!userId) return;
            children.push([{ id: "set-color", label: "Set Color", onClick: () => openSetColorModal(userId) }]);
        },
        "gdm-context": (children, { channelId }) => {
            if (!channelId) return;
            children.push([{ id: "set-color", label: "Set Color", onClick: () => openSetColorModal(channelId) }]);
        },
    },
    settings,

    async start() {
        active = true;
        const saved = await DataStore.get<Record<string, string>>(DATASTORE_KEY);
        if (active) colors = saved || {};
    },

    stop() {
        active = false;
    },
});
