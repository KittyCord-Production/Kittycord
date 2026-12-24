import { addChannelToolbarButton } from "@api/HeaderBar";
import { RestAPI } from "@api/RestAPI";
import { ChannelStore, SelectedChannelStore } from "@api/Stores";
import { Devs } from "@utils/constants";
import { openChannel } from "@utils/native";
import definePlugin from "@utils/types";

let removeBtn: (() => void) | undefined;

function isForumPost(ch: Record<string, any> | undefined): boolean {
    const type = Number(ch?.type);
    if ((type !== 11 && type !== 12) || typeof ch?.parent_id !== "string") return false;
    const parentType = Number(ChannelStore.getChannel(ch.parent_id)?.type);
    return parentType === 15 || parentType === 16;
}

definePlugin({
    name: "JumpToTop",
    description: "Adds a button to jump to the first message in a channel",
    tags: ["Chat", "Utility"],
    authors: [Devs.Kaerion],
    isVencord: true,

    start() {
        removeBtn = addChannelToolbarButton("jump-to-top", () => {
            const channelId = SelectedChannelStore.getChannelId();
            const channel = channelId ? ChannelStore.getChannel(channelId) : undefined;
            if (!channelId || isForumPost(channel)) return null;
            return {
                icon: "icons/ChevronLargeUp.svg",
                tooltip: "Jump to Top",
                async onClick() {
                    const { body } = await RestAPI.get<{ id: string; }[]>({
                        url: `/channels/${channelId}/messages`,
                        query: { after: "0", limit: 1 },
                    }).catch(() => ({ body: undefined }));
                    openChannel?.(channelId, channel?.guild_id ?? null, body?.[0]?.id ?? channelId);
                },
            };
        });
    },

    stop() {
        removeBtn?.();
        removeBtn = undefined;
    },
});
