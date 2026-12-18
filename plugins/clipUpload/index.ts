import { addContextMenuItem } from "@api/ContextMenu";
import { RestAPI } from "@api/RestAPI";
import { readClipboard } from "@utils/clipboard";
import { EquicordDevs } from "@utils/constants";
import { confirmAction, showAlert } from "@utils/modal";
import { showToast } from "@utils/native";
import definePlugin from "@utils/types";
import { DISCORD_EPOCH } from "../shared/snowflake";

let removeMenu: (() => void) | null = null;
let active = false;

function createNonce(): string {
    return ((BigInt(Date.now()) - DISCORD_EPOCH) << 22n).toString();
}

function getClipTitleFromUrl(rawUrl: string): string {
    try {
        const parsed = new URL(rawUrl);
        const segment = decodeURIComponent(parsed.pathname.split("/").pop() || "clip");
        const dot = segment.lastIndexOf(".");
        return dot > 0 ? segment.slice(0, dot) : segment;
    } catch {
        return "clip";
    }
}

function getErrorMessage(error: unknown): string {
    if (error instanceof Error && error.message) return error.message;
    if (typeof error === "string" && error) return error;
    if (error && typeof error === "object") {
        const obj = error as { body?: { message?: unknown; }; text?: unknown; message?: unknown; };
        if (typeof obj.body?.message === "string" && obj.body.message) return obj.body.message;
        if (typeof obj.message === "string" && obj.message) return obj.message;
        if (typeof obj.text === "string" && obj.text) return obj.text;
    }
    return "Failed to upload clip.";
}

definePlugin({
    name: "ClipUpload",
    description: "Adds a button to upload a local video file as a Discord clip.",
    tags: ["Media", "Utility"],
    authors: [EquicordDevs.qdnx, EquicordDevs.BachLe2000, EquicordDevs.pandaptable, EquicordDevs.Nyro, EquicordDevs.Jahsohsani],

    start() {
        active = true;
        removeMenu = addContextMenuItem("channel-attach", {
            icon: "icons/CloudUpload.svg",
            id: "vc-upload-clip-file",
            label: "Upload Clip File",
            onClick(event) {
                const { channelId } = event;
                if (!channelId) {
                    showToast?.("Open a channel before uploading a clip.", "warning");
                    return;
                }
                const clip = (readClipboard?.() ?? "").trim();
                if (!/^https?:\/\/[^\s?]+\.(?:mp4|m4v|webm|mov)(?:\?\S*)?$/i.test(clip)) {
                    showAlert(
                        "Upload Clip File",
                        "Local binary MP4/M4V clip stamping requires native file-picker & binary upload support in Phoenix.\n\nCopy a direct video/clip URL (https://...mp4, .m4v, .webm, or .mov) to your clipboard, then click \"Upload Clip File\" again to share it in this channel.",
                    );
                    return;
                }
                const title = getClipTitleFromUrl(clip);
                confirmAction({
                    title: "Upload Clip File",
                    body: `Send clip "${title}" to <#${channelId}>?\n\n${clip}`,
                    confirmText: "Upload",
                    onConfirm() {
                        if (!active) return;
                        void RestAPI.post({
                            url: `/channels/${channelId}/messages`,
                            body: {
                                content: clip,
                                nonce: createNonce(),
                                channel_id: channelId,
                                sticker_ids: [],
                                type: 0,
                            },
                        })
                            .then(() => {
                                if (!active) return;
                                showToast?.("Clip uploaded.", "success");
                            })
                            .catch((err: unknown) => {
                                if (!active) return;
                                showToast?.(getErrorMessage(err), "danger");
                            });
                    },
                });
            },
        });
    },

    stop() {
        active = false;
        removeMenu?.();
        removeMenu = null;
    },
});
