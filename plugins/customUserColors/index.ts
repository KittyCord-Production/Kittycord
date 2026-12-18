import { addContextMenuItem } from "@api/ContextMenu";
import * as DataStore from "@api/DataStore";
import { definePluginSettings } from "@api/Settings";
import { ChannelStore, UserStore } from "@api/Stores";
import { readClipboard } from "@utils/clipboard";
import { EquicordDevs } from "@utils/constants";
import { confirmAction } from "@utils/modal";
import { showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const DATASTORE_KEY = "kittycord-customcolors";
const LEGACY_STORE_KEY = "CustomUserColors_colors";

let colors: Record<string, string> = {};
let active = false;
const cleanups: (() => void)[] = [];

function normalizeHex(raw: string): string | null {
    const cleaned = raw.trim().replace(/^#/, "").toLowerCase();
    if (/^[0-9a-f]{6}$/.test(cleaned)) return cleaned;
    if (/^[0-9a-f]{3}$/.test(cleaned)) {
        return cleaned.split("").map(c => c + c).join("");
    }
    return null;
}

function getCustomColorString(id: string | undefined, withHash = true): string | undefined {
    if (!id) return undefined;
    const raw = colors[id];
    if (!raw) return undefined;
    const hex = normalizeHex(raw);
    if (!hex) return undefined;
    return withHash ? `#${hex}` : hex;
}

function persistColors(): void {
    void DataStore.set(DATASTORE_KEY, colors);
}

const DEFAULT_PICKER_HEX = "05afff";

function editColor(id: string, name: string): void {
    const current = getCustomColorString(id, true);
    const raw = (readClipboard?.() ?? "").trim();
    const hex = normalizeHex(raw);
    if (!hex && !current) {
        confirmAction({
            title: `Custom Color — ${name}`,
            body: `No #RRGGBB hex color found in clipboard.\nApply default color #${DEFAULT_PICKER_HEX}, or copy a #RRGGBB color first and click Set Color again.`,
            confirmText: `Save #${DEFAULT_PICKER_HEX}`,
            onConfirm() {
                colors[id] = DEFAULT_PICKER_HEX;
                persistColors();
                showToast?.(`Set custom color for ${name} to #${DEFAULT_PICKER_HEX}`);
            },
        });
        return;
    }
    confirmAction({
        title: `Custom Color — ${name}`,
        body: hex ? `Set the color to #${hex}?` : `Clear the current color (${current})?`,
        confirmText: hex ? "Save" : "Delete Entry",
        onConfirm() {
            if (hex) colors[id] = hex;
            else delete colors[id];
            persistColors();
            showToast?.(hex ? `Set custom color for ${name} to #${hex}` : `Cleared custom color for ${name}`);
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
    settings,

    async start() {
        active = true;
        const saved = await DataStore.get<Record<string, string>>(DATASTORE_KEY);
        if (!active) return;

        if (saved && typeof saved === "object" && Object.keys(saved).length > 0) {
            colors = {};
            for (const [k, v] of Object.entries(saved)) {
                if (typeof v === "string") {
                    const hex = normalizeHex(v);
                    if (hex) colors[k] = hex;
                }
            }
        } else {
            const legacy = await DataStore.get<Record<string, string>>(LEGACY_STORE_KEY);
            if (!active) return;
            colors = {};
            if (legacy && typeof legacy === "object") {
                for (const [k, v] of Object.entries(legacy)) {
                    if (typeof v === "string") {
                        const hex = normalizeHex(v);
                        if (hex) colors[k] = hex;
                    }
                }
                if (Object.keys(colors).length > 0) persistColors();
            }
        }

        while (cleanups.length) cleanups.pop()?.();
        cleanups.push(
            addContextMenuItem("user-context", {
                icon: "icons/EyeDropper.svg",
                id: "set-color",
                label: "Set Color",
                requires: "user",
                onClick(event) {
                    const id = event.userId;
                    if (!id) return;
                    const user = UserStore.getUser(id);
                    editColor(id, user?.global_name || user?.username || id);
                },
            }),
            addContextMenuItem("channel-context", {
                icon: "icons/EyeDropper.svg",
                id: "vc-custom-group-dm-color",
                label: "Set Group DM Color",
                render: ({ channelId }) => channelId && Number(ChannelStore.getChannel(channelId)?.type) === 3 ? {} : null,
                onClick(event) {
                    const id = event.channelId;
                    if (!id) return;
                    const channel = ChannelStore.getChannel(id);
                    if (Number(channel?.type) === 3) {
                        editColor(id, channel?.name || "Group DM");
                    } else {
                        showToast?.("CustomUserColors: right-click a Group DM or user to set a custom color.", "info");
                    }
                },
            }),
        );
    },

    stop() {
        active = false;
        while (cleanups.length) cleanups.pop()?.();
    },
});
