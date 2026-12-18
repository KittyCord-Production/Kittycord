import { addContextMenuItem } from "@api/ContextMenu";
import { RestAPI } from "@api/RestAPI";
import { MessageStore } from "@api/Stores";
import { copyToClipboard } from "@utils/clipboard";
import { Devs } from "@utils/constants";
import { showToast } from "@utils/native";
import definePlugin from "@utils/types";

const cleanups: (() => void)[] = [];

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

    start() {
        cleanups.push(
            addContextMenuItem("message-actions", {
                icon: "icons/Id.svg",
                id: "vc-full-search-copy-author-id",
                label: "Copy Author ID",
                async onClick(event) {
                    const msg = event.channelId && event.messageId
                        ? await resolveMessage(event.channelId, event.messageId)
                        : undefined;
                    const authorId = msg?.author?.id || event.userId;
                    if (!authorId) {
                        showToast?.("FullSearchContext: no author ID available", "warning");
                        return;
                    }
                    copyToClipboard?.(String(authorId));
                    showToast?.(`Copied Author ID: ${authorId}`, "success");
                },
            }),
        );
    },

    stop() {
        while (cleanups.length) cleanups.pop()?.();
    },
});
