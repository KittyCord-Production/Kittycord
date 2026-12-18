import { addContextMenuItem } from "@api/ContextMenu";
import { RestAPI } from "@api/RestAPI";
import { definePluginSettings } from "@api/Settings";
import { MessageStore, UserStore } from "@api/Stores";
import { Devs } from "@utils/constants";
import { log } from "@utils/Logger";
import { showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";
import { getContextMessage } from "../viewRaw/messageContext";

const MENU_ID = "quick-delete";

const settings = definePluginSettings({
    showSuccessToast: {
        type: OptionType.BOOLEAN,
        displayName: "Show success notification",
        description: "Show a notification after a message is deleted.",
        default: false,
    },
});

let removeMenu: (() => void) | null = null;
const inFlight = new Set<string>();

function errorReason(error: unknown): string {
    if (error && typeof error === "object" && typeof (error as { status?: unknown; }).status === "number") {
        return `Discord returned HTTP ${(error as { status: number; }).status}`;
    }
    return error instanceof Error ? error.message : String(error);
}

async function removeMessage(event: Equicord.UiClickEvent) {
    const channel = event.channelId;
    const id = event.messageId;
    if (!channel || !id) {
        showToast?.("Unable to identify the message.", "warning");
        return;
    }
    const me = UserStore.getCurrentUser()?.id;
    if (!me) {
        showToast?.("Unable to identify the message.", "warning");
        return;
    }
    let author = event.userId;
    if (!author) {
        const message = await getContextMessage({ channelId: channel, messageId: id });
        if (typeof message?.author?.id !== "string") {
            showToast?.("Unable to identify the message.", "warning");
            return;
        }
        author = message.author.id;
    }
    if (author !== me) {
        showToast?.("You can only delete your own messages.", "warning");
        return;
    }
    if (inFlight.has(id)) return;
    inFlight.add(id);
    try {
        await RestAPI.del({ url: `/channels/${channel}/messages/${id}` });
        if (settings.store.showSuccessToast) showToast?.("Message deleted.", "success");
    } catch (error) {
        const reason = errorReason(error);
        log.warn(`quick-delete: ${reason}`);
        showToast?.(`Delete failed: ${reason}.`, "danger");
    } finally {
        inFlight.delete(id);
    }
}

definePlugin({
    name: "QuickDelete",
    description: "Deletes your message without asking to confirm.",
    tags: ["Chat", "Utility"],
    authors: [Devs.Kittycord],
    enabledByDefault: true,
    settings,

    start() {
        inFlight.clear();
        removeMenu = addContextMenuItem("message", {
            id: MENU_ID,
            label: "Quick Delete",
            icon: "icons/Trash.svg",
            danger: true,
            requires: "message",
            render({ channelId, messageId, userId }) {
                const me = UserStore.getCurrentUser()?.id;
                if (!me || !channelId || !messageId) return null;
                const author = userId ?? MessageStore.getMessage(channelId, messageId)?.author?.id;
                return typeof author === "string" && author !== me ? null : {};
            },
            onClick(event) {
                void removeMessage(event);
            },
        });
    },

    stop() {
        removeMenu?.();
        removeMenu = null;
        inFlight.clear();
    },
});
