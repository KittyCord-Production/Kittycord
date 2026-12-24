import { Devs } from "@utils/constants";
import { openExternal } from "@utils/native";
import definePlugin from "@utils/types";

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

definePlugin({
    name: "VoiceDownload",
    description: "Adds a download to voice messages. (Opens a new browser tab)",
    tags: ["Voice", "Media"],
    authors: [Devs.puv],
    isVencord: true,

    messagePopoverButton: {
        icon: "icons/Download.svg",
        render(message) {
            const url = voiceAttachment(message)?.url;
            if (typeof url !== "string" || !url.startsWith("https://")) return null;
            return {
                label: "Download voice message",
                icon: "icons/Download.svg",
                onClick: () => openExternal?.(url),
            };
        },
    },
});
