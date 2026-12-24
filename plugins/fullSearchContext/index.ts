import { findGroupChildrenByChildId } from "@api/ContextMenu";
import { RestAPI } from "@api/RestAPI";
import { MessageStore } from "@api/Stores";
import { copyToClipboard } from "@utils/clipboard";
import { Devs } from "@utils/constants";
import definePlugin from "@utils/types";

async function resolveMessage(channelId: string, messageId: string): Promise<Record<string, any> | undefined> {
    return MessageStore.getMessage(channelId, messageId) ?? await RestAPI.get<Record<string, any>[]>({
        url: `/channels/${channelId}/messages`,
        query: { around: messageId, limit: 1 },
    }).then(response => response.body?.find(message => message.id === messageId)).catch(() => undefined);
}

definePlugin({
    name: "FullSearchContext",
    description: "Makes the message context menu in message search results have all options you'd expect",
    tags: ["Utility"],
    authors: [Devs.Ven, Devs.Aria],
    isVencord: true,
    contextMenus: {
        "message-actions": (children, { channelId, messageId, userId }) => {
            const row = {
                id: "vc-full-search-copy-author-id",
                label: "Copy Author ID",
                async onClick() {
                    const msg = channelId && messageId ? await resolveMessage(channelId, messageId) : undefined;
                    const authorId = msg?.author?.id || userId;
                    if (authorId) copyToClipboard?.(String(authorId));
                },
            };
            const group = findGroupChildrenByChildId("copy-id", children, true);
            if (group) group.push(row);
            else children.push([row]);
        },
    },
});
