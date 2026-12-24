import { updateMessage } from "@api/MessageUpdater";
import { Devs } from "@utils/constants";
import definePlugin from "@utils/types";

definePlugin({
    name: "PinIcon",
    description: "Adds a pin icon to pinned messages",
    tags: ["Appearance", "Chat"],
    authors: [Devs.iamme],

    renderMessageDecoration({ message }) {
        return message.pinned ? { type: "icon", icon: "icons/Pin.svg", size: 16 } : null;
    },

    gateway: {
        MESSAGE_UPDATE(data: Record<string, any>) {
            if (typeof data?.pinned === "boolean" && data.channel_id && data.id) updateMessage(data.channel_id, data.id);
        },
    },
});
