import { ChannelStore, PermissionStore } from "@api/Stores";
import { Devs, PermissionsBits } from "@utils/constants";
import { insertTextIntoChatInputBox } from "@utils/discord";
import definePlugin from "@utils/types";

definePlugin({
    name: "QuickMention",
    description: "Adds a quick mention button to the message actions bar",
    tags: ["Chat", "Shortcuts"],
    authors: [Devs.kemo],
    isVencord: true,

    messagePopoverButton: {
        icon: "icons/At.svg",
        render(message) {
            const authorId = message.author?.id;
            if (!authorId) return null;
            const channel = ChannelStore.getChannel(message.channel_id);
            if (channel?.guild_id && !PermissionStore.can(PermissionsBits.SEND_MESSAGES, channel)) return null;
            return {
                label: "Quick Mention",
                icon: "icons/At.svg",
                onClick: () => insertTextIntoChatInputBox(`<@${authorId}> `),
            };
        },
    },
});
