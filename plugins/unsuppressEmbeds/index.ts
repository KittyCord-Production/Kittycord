import { addContextMenuItem } from "@api/ContextMenu";
import { updateMessage } from "@api/MessageUpdater";
import { RestAPI } from "@api/RestAPI";
import { ChannelStore, MessageStore, PermissionStore, UserStore } from "@api/Stores";
import { Devs, PermissionsBits } from "@utils/constants";
import definePlugin from "@utils/types";
import { getContextMessage } from "../viewRaw/messageContext";

const EMBED_SUPPRESSED = 1 << 2;
let removeContextMenu: (() => void) | undefined;

definePlugin({
    name: "UnsuppressEmbeds",
    description: "Allows you to unsuppress embeds in messages",
    authors: [Devs.rad, Devs.HypedDomi],
    isVencord: true,
    tags: ["Chat", "Utility"],

    start() {
        removeContextMenu = addContextMenuItem("message", {
            id: "unsuppress-embeds",
            label: "Unsuppress / Suppress Embeds",
            icon: "icons/Eye.svg",
            before: "Delete Message",
            requires: "message",
            render: ({ channelId, messageId }) => {
                const msg = channelId && messageId ? MessageStore.getMessage(channelId, messageId) : undefined;
                if (!msg) return {};
                const isSuppressed = ((typeof msg.flags === "number" ? msg.flags : 0) & EMBED_SUPPRESSED) !== 0;
                const hasSnapshotEmbeds = Array.isArray(msg.message_snapshots)
                    && msg.message_snapshots.some((s: any) => Array.isArray(s?.message?.embeds) && s.message.embeds.length > 0);
                if (!isSuppressed && !msg.embeds?.length && !hasSnapshotEmbeds) return null;
                const channel = ChannelStore.getChannel(msg.channel_id);
                const hasEmbedPerms = channel?.type === 1 || channel?.type === 3 || PermissionStore.can(PermissionsBits.EMBED_LINKS, channel);
                if (msg.author?.id === UserStore.getCurrentUser()?.id && !hasEmbedPerms) return null;
                return isSuppressed
                    ? { label: "Unsuppress Embeds", icon: "icons/Eye.svg" }
                    : { label: "Suppress Embeds", icon: "icons/EyeSlash.svg", danger: true };
            },
            onClick: async event => {
                const msg = await getContextMessage(event);
                if (!msg) return;
                const flags = typeof msg.flags === "number" ? msg.flags : 0;
                const isSuppressed = (flags & EMBED_SUPPRESSED) !== 0;
                const hasEmbeds = Array.isArray(msg.embeds) && msg.embeds.length > 0;
                const hasSnapshotEmbeds = Array.isArray(msg.message_snapshots)
                    && msg.message_snapshots.some((s: any) => Array.isArray(s?.message?.embeds) && s.message.embeds.length > 0);
                if (!isSuppressed && !hasEmbeds && !hasSnapshotEmbeds) return;
                const channel = ChannelStore.getChannel(msg.channel_id);
                const hasEmbedPerms = channel?.type === 1 || channel?.type === 3 || PermissionStore.can(PermissionsBits.EMBED_LINKS, channel);
                if (msg.author?.id === UserStore.getCurrentUser()?.id && !hasEmbedPerms) return;
                const nextFlags = isSuppressed ? flags & ~EMBED_SUPPRESSED : flags | EMBED_SUPPRESSED;
                await RestAPI.patch({
                    url: `/channels/${msg.channel_id}/messages/${msg.id}`,
                    body: { flags: nextFlags },
                });
                updateMessage(msg.channel_id, msg.id, { flags: nextFlags });
            },
        });
    },

    stop() {
        removeContextMenu?.();
        removeContextMenu = undefined;
    },
});
