import { Devs } from "@utils/constants";
import { showToast } from "@utils/native";
import definePlugin from "@utils/types";

const DOUBLE_PICK_WINDOW_MS = 10_000;
const stagedByChannel = new Map<string, { stickerIds: string[]; stagedAt: number }>();

definePlugin({
    name: "StickerPaste",
    description: "Makes picking a sticker in the sticker picker insert it into the chatbox instead of instantly sending",
    tags: ["Emotes", "Chat"],
    authors: [Devs.ImBanana],
    isVencord: true,

    stop() {
        stagedByChannel.clear();
    },

    onBeforeRestRequest(req) {
        if (req.method !== "POST" || !req.body || typeof req.body !== "object") return;
        const match = /^\/channels\/(\d+)\/messages(?:\?|$)/.exec(req.url);
        if (!match) return;
        const channelId = match[1];

        const stickerIds: string[] = Array.isArray(req.body.sticker_ids)
            ? req.body.sticker_ids.map((id: unknown) => String(id)).filter(Boolean)
            : [];
        const content = typeof req.body.content === "string" ? req.body.content.trim() : "";

        // Intercept bare sticker-only sends and stage them for the next message (or send on repeat pick).
        if (stickerIds.length > 0 && !content) {
            const existing = stagedByChannel.get(channelId);
            const sameSticker = existing
                && existing.stickerIds.length === stickerIds.length
                && existing.stickerIds.every((id, i) => id === stickerIds[i]);
            if (sameSticker && Date.now() - existing.stagedAt <= DOUBLE_PICK_WINDOW_MS) {
                stagedByChannel.delete(channelId);
                return;
            }
            stagedByChannel.set(channelId, { stickerIds, stagedAt: Date.now() });
            showToast?.(
                "Sticker staged — send a message to include it, or pick it again to send immediately.",
                "info",
            );
            return { cancel: true };
        }

        // Attach any staged sticker to the next outgoing message in the same channel.
        const staged = stagedByChannel.get(channelId);
        if (staged && stickerIds.length === 0) {
            req.body.sticker_ids = staged.stickerIds;
            stagedByChannel.delete(channelId);
        }
    },
});
