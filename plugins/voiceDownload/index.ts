import { addMessagePopoverButton } from "@api/MessagePopover";
import { copyToClipboard } from "@utils/clipboard";
import { Devs } from "@utils/constants";
import { openExternal, showToast } from "@utils/native";
import definePlugin from "@utils/types";
import { getContextMessage } from "../viewRaw/messageContext";

function voiceAttachment(message?: Record<string, any>): Record<string, any> | undefined {
    if (!Array.isArray(message?.attachments)) return;
    const isVoiceMessage = (Number(message.flags) & (1 << 13)) !== 0;
    return message.attachments.find((attachment: Record<string, any>) => {
        const ogg = /^audio\/ogg\b/i.test(attachment?.content_type ?? "")
            || /\.ogg$/i.test(attachment?.filename ?? "");
        const hasVoiceMeta = Boolean(attachment?.waveform || attachment?.duration_secs);
        return ogg || hasVoiceMeta || (isVoiceMessage && String(attachment?.content_type ?? "").startsWith("audio/"));
    });
}

function downloadVoiceUrl(url: string): void {
    if (!url.startsWith("https://")) return;
    openExternal?.(url);
    if (copyToClipboard?.(url)) {
        showToast?.("Opened & copied voice message audio URL", "success");
    } else {
        showToast?.("Opened voice message audio URL", "success");
    }
}

let removePopover: (() => void) | null = null;

definePlugin({
    name: "VoiceDownload",
    description: "Adds a download to voice messages. (Opens a new browser tab)",
    tags: ["Voice", "Media"],
    authors: [Devs.puv],
    isVencord: true,

    start() {
        const onDownloadClick = async (event: Equicord.UiClickEvent) => {
            const msg = await getContextMessage(event);
            const att = voiceAttachment(msg);
            if (!att?.url || typeof att.url !== "string") {
                showToast?.("VoiceDownload: no voice attachment on message", "info");
                return;
            }
            downloadVoiceUrl(att.url);
        };

        removePopover = addMessagePopoverButton("voice-download", {
            icon: "icons/Download.svg",
            tooltip: "Download voice message",
            label: "Voice DL",
            color: "default",
            onClick: onDownloadClick,
        });
    },

    stop() {
        removePopover?.();
        removePopover = null;
    },
});
