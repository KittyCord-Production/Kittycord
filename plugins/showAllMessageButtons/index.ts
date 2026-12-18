import { addMessagePopoverButton } from "@api/MessagePopover";
import { updateMessage } from "@api/MessageUpdater";
import { RestAPI } from "@api/RestAPI";
import { definePluginSettings } from "@api/Settings";
import { Devs } from "@utils/constants";
import { showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";
import { getContextMessage } from "../viewRaw/messageContext";

let running = false;
let removePinBtn: (() => void) | null = null;

function syncButtons(override?: { noShiftPin?: boolean; }): void {
    if (!running) return;
    const noShiftPin = override?.noShiftPin ?? settings.store.noShiftPin;

    if (noShiftPin && !removePinBtn) {
        removePinBtn = addMessagePopoverButton("show-all-message-buttons-pin", {
            icon: "icons/Pin.svg",
            tooltip: "Pin / Unpin Message (No Shift)",
            async onClick(event) {
                if (!event.channelId || !event.messageId) {
                    showToast?.("ShowAllMessageButtons: select a message first.", "warning");
                    return;
                }
                const msg = await getContextMessage(event);
                const isPinned = Boolean(msg?.pinned);
                const req = isPinned
                    ? RestAPI.del(`/channels/${event.channelId}/pins/${event.messageId}`)
                    : RestAPI.put(`/channels/${event.channelId}/pins/${event.messageId}`);
                void req
                    .then(() => {
                        updateMessage(event.channelId!, event.messageId!, { pinned: !isPinned });
                        showToast?.(isPinned ? "Message unpinned." : "Message pinned.", "success");
                    })
                    .catch(() => showToast?.("ShowAllMessageButtons: failed to update pin status.", "danger"));
            },
        });
    } else if (!noShiftPin && removePinBtn) {
        removePinBtn();
        removePinBtn = null;
    }
}

const settings = definePluginSettings({
    noShiftDelete: {
        type: OptionType.BOOLEAN,
        description: "Remove requirement to hold shift for deleting a message.",
        default: true,
    },
    noShiftPin: {
        type: OptionType.BOOLEAN,
        description: "Remove requirement to hold shift for pinning a message.",
        default: true,
        onChange(value: boolean) {
            syncButtons({ noShiftPin: value });
        },
    },
    noQuickReacts: {
        default: true,
        restartNeeded: true,
        type: OptionType.BOOLEAN,
        description: "Hide quick reacts. By default, showing the full menu hides quick react buttons.",
    },
});

definePlugin({
    name: "ShowAllMessageButtons",
    description: "Always show all message buttons no matter if you are holding the shift key or not.",
    tags: ["Chat", "Utility"],
    authors: [Devs.Nuckyz],
    isVencord: true,
    settings,

    start() {
        running = true;
        syncButtons();
    },

    stop() {
        running = false;
        removePinBtn?.();
        removePinBtn = null;
    },
});
