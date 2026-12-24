import { addContextMenuItem } from "@api/ContextMenu";
import { addKeyListener, KeyboardEvent, removeKeyListener } from "@api/Keyboard";
import { addMessagePopoverButton } from "@api/MessagePopover";
import { RestAPI } from "@api/RestAPI";
import { migratePluginSettings } from "@api/Settings";
import { Devs, EquicordDevs } from "@utils/constants";
import definePlugin from "@utils/types";
import { getContextMessage } from "../viewRaw/messageContext";

const cleanups: (() => void)[] = [];
let shift = false;

function trackShift(event: KeyboardEvent): void {
    if (event.key === "Shift") shift = event.type === "keydown";
}

function buildRepeatPayload(channelId: string, target: Record<string, any>, asReply: boolean): Record<string, any> | null {
    let content = typeof target.content === "string" ? target.content : "";
    const allAttachments: Array<{ filename: string; url: string; }> = [];

    if (Array.isArray(target.attachments)) {
        for (const a of target.attachments) {
            if (a?.url) allAttachments.push({ filename: String(a.filename || "attachment"), url: String(a.url) });
        }
    }

    const snapshots = target.message_snapshots ?? target.messageSnapshots;
    if (Array.isArray(snapshots)) {
        for (const snap of snapshots) {
            const snapAtts = snap?.message?.attachments;
            if (Array.isArray(snapAtts)) {
                for (const a of snapAtts) {
                    if (a?.url) allAttachments.push({ filename: String(a.filename || "attachment"), url: String(a.url) });
                }
            }
        }
    }

    if (allAttachments.length) {
        content += "\nAttachments:";
        for (const a of allAttachments) {
            content += `\n - ${a.filename} (${a.url})`;
        }
    }

    const rawStickers = target.sticker_items ?? target.stickerItems;
    const stickerIds: string[] = Array.isArray(rawStickers)
        ? rawStickers.map((s: any) => String(s?.id ?? "")).filter(Boolean)
        : [];

    if (!content.trim() && stickerIds.length === 0) return null;

    const body: Record<string, any> = {
        content,
        allowed_mentions: {
            parse: [],
            replied_user: false,
        },
    };
    if (asReply && target.id) {
        body.message_reference = { message_id: String(target.id), channel_id: channelId };
    }
    if (stickerIds.length) {
        body.sticker_ids = stickerIds;
    }
    return body;
}

migratePluginSettings("RepeatMessages", "RepeatMessage");
definePlugin({
    name: "RepeatMessages",
    description: "Allows you to repeat messages quickly. If you hold shift while clicking the Repeat option, it will reply to the message.",
    tags: ["Chat"],
    authors: [EquicordDevs.Tolgchu, Devs.thororen],

    start() {
        const repeatTarget = async (event: Equicord.UiClickEvent) => {
            const channelId = event.channelId;
            if (!channelId) return;
            const target = await getContextMessage(event);
            const body = target ? buildRepeatPayload(channelId, target, !!event.shiftKey) : null;
            if (!body) return;
            void RestAPI.post({ url: `/channels/${channelId}/messages`, body }).catch(() => {});
        };
        addKeyListener("keydown", trackShift, { passive: true });
        addKeyListener("keyup", trackShift, { passive: true });
        cleanups.push(
            () => {
                removeKeyListener("keydown", trackShift);
                removeKeyListener("keyup", trackShift);
            },
            addContextMenuItem("message", {
                icon: "icons/Retry.svg",
                id: "vc-repeat",
                label: "Repeat",
                after: "Reply",
                render: () => ({ label: shift ? "Repeat and Reply" : "Repeat" }),
                onClick: repeatTarget,
            }),
            addMessagePopoverButton("repeat-message", {
                icon: "icons/Retry.svg",
                tooltip: "Repeat (Click) / Repeat and Reply (Shift + Click)",
                label: "Repeat",
                color: "default",
                onClick: repeatTarget,
            }),
        );
    },

    stop() {
        while (cleanups.length) cleanups.pop()?.();
    },
});
