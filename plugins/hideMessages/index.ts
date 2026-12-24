import { findGroupChildrenByChildId, NavContextMenuPatchCallback } from "@api/ContextMenu";
import { updateMessage } from "@api/MessageUpdater";
import { definePluginSettings } from "@api/Settings";
import { ChannelStore } from "@api/Stores";
import { EquicordDevs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";
import { getContextMessage } from "../viewRaw/messageContext";

const hiddenMessages = new Map<string, { channelId: string; original: Record<string, unknown>; }>();
const hiddenChannels = new Set<string>();
let active = false;

async function hideMessage(event: { channelId?: string; messageId?: string; }): Promise<void> {
    const { channelId, messageId } = event;
    if (!channelId || !messageId || hiddenMessages.has(messageId)) return;
    const original = (await getContextMessage(event)) ?? { id: messageId, channel_id: channelId };
    if (!active || hiddenMessages.has(messageId)) return;
    hiddenMessages.set(messageId, { channelId, original });
    updateMessage(channelId, messageId, {
        __equicordHidden: true,
        content: "",
        attachments: [],
        embeds: [],
        components: [],
        sticker_items: [],
        message_snapshots: [],
    });
}

function handleHideClick(event: Equicord.UiClickEvent) {
    void hideMessage(event);
}

function findDm(channelId: string | undefined, userId: string | undefined): Record<string, any> | undefined {
    const isUserDm = (candidate: Record<string, any> | undefined, uid: string): boolean =>
        Boolean(
            candidate?.type === 1
            && (candidate.recipient_ids?.includes(uid)
                || candidate.recipients?.some((user: { id: string; }) => String(user.id) === uid)),
        );
    const channel = channelId ? ChannelStore.getChannel(channelId) : undefined;
    return userId
        ? (isUserDm(channel, userId)
            ? channel
            : ChannelStore.getChannels().find(candidate => isUserDm(candidate, userId)))
        : (channel?.type === 1 ? channel : undefined);
}

const messageCtxPatch: NavContextMenuPatchCallback = (children, { messageId }) => {
    if (!messageId) return;
    const group = findGroupChildrenByChildId("copy-text", children);
    if (!group) return;
    group.splice(group.findIndex(row => row.id === "copy-text") + 1, 0, {
        id: "vc-hidemessages",
        label: "Hide",
        icon: "icons/Eye.svg",
        onClick: handleHideClick,
    } as Equicord.ContextMenuRow);
};

const userCtxPatch: NavContextMenuPatchCallback = (children, { channelId, userId }) => {
    const dm = findDm(channelId, userId);
    if (!dm) return;
    const group = findGroupChildrenByChildId("close-dm", children);
    if (!group) return;
    const dmId = String(dm.id);
    group.splice(group.findIndex(row => row.id === "close-dm"), 0, {
        id: "vc-hidemessages-dm",
        label: hiddenChannels.has(dmId) ? "Unhide DM" : "Hide DM",
        icon: "icons/Eye.svg",
        onClick() {
            if (!hiddenChannels.delete(dmId)) hiddenChannels.add(dmId);
        },
    } as Equicord.ContextMenuRow);
};

const settings = definePluginSettings({
    hidePopoverButton: {
        type: OptionType.BOOLEAN,
        description: "Hide the hide button in the message popover.",
        default: false,
    },
});

function clearHiddenMessages() {
    for (const [messageId, { channelId, original }] of hiddenMessages) {
        updateMessage(channelId, messageId, { ...original, __equicordHidden: false });
    }
    hiddenMessages.clear();
    hiddenChannels.clear();
}

definePlugin({
    name: "HideMessages",
    description: "Temporarily hide messages and DMs until you restart.",
    tags: ["Chat", "Utility"],
    authors: [EquicordDevs.yash],
    settings,

    contextMenus: {
        "message": messageCtxPatch,
        "user-context": userCtxPatch,
    },

    messagePopoverButton: {
        icon: "icons/Eye.svg",
        render() {
            if (settings.store.hidePopoverButton) return null;
            return {
                label: "Hide",
                icon: "icons/Eye.svg",
                onClick: handleHideClick,
            };
        },
    },

    start() {
        active = true;
    },

    stop() {
        active = false;
        clearHiddenMessages();
    },

    gatewayBefore: {
        MESSAGE_CREATE(data: Record<string, any>) {
            if (!data) return;
            if (typeof data.id === "string" && hiddenMessages.has(data.id)) return false;
            if (typeof data.channel_id === "string" && hiddenChannels.has(data.channel_id)) return false;
        },
        MESSAGE_UPDATE(data: Record<string, any>) {
            const hidden = typeof data?.id === "string" ? hiddenMessages.get(data.id) : undefined;
            if (!hidden) return;
            Object.assign(hidden.original, data);
            return false;
        },
        TYPING_START(data: Record<string, any>) {
            if (typeof data?.channel_id === "string" && hiddenChannels.has(data.channel_id)) return false;
        },
    },
});
