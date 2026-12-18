import { playAudio } from "@api/AudioPlayer";
import { addContextMenuItem } from "@api/ContextMenu";
import { RestAPI } from "@api/RestAPI";
import { definePluginSettings } from "@api/Settings";
import { ChannelStore, PermissionStore } from "@api/Stores";
import { readClipboard } from "@utils/clipboard";
import { Devs, PermissionsBits } from "@utils/constants";
import { confirmAction, openModal } from "@utils/modal";
import { showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const settings = definePluginSettings({
    noiseSuppression: {
        type: OptionType.BOOLEAN,
        description: "Noise Suppression",
        default: true,
    },
    echoCancellation: {
        type: OptionType.BOOLEAN,
        description: "Echo Cancellation",
        default: true,
    },
});

const AUDIO_URL_RE = /^https?:\/\/\S+\.(ogg|opus|mp3|wav|m4a|webm)(\?\S*)?$/i;
const OGG_OPUS_URL_RE = /^https?:\/\/\S+\.(ogg|opus)(\?\S*)?$/i;

let removeMenu: (() => void) | null = null;
let previewPlayer: Equicord.AudioPlayer | null = null;
let activePreviewModal: Equicord.CustomModalHandle | null = null;

function stopPreview(): void {
    if (!previewPlayer) return;
    try {
        previewPlayer.stop();
        previewPlayer.delete();
    } catch {
        // ignore cleanup errors
    }
    previewPlayer = null;
}

function previewAudioUrl(url: string): void {
    stopPreview();
    if (!url.startsWith("https://")) {
        showToast?.("VoiceMessages: only https:// audio URLs can be previewed.", "warning");
        return;
    }
    previewPlayer = playAudio(url);
    showToast?.("VoiceMessages: playing audio preview.", "info");
}

function formatAudioSettings(): string {
    return `Noise Suppression: ${settings.store.noiseSuppression ? "On" : "Off"} | Echo Cancellation: ${settings.store.echoCancellation ? "On" : "Off"}`;
}

function iosFormatWarning(url: string): string {
    if (OGG_OPUS_URL_RE.test(url)) return "";
    return "\n\nNote: Voice Messages must be OggOpus (.ogg/.opus) to be playable on iOS.";
}

function sendAudioLink(channelId: string, url: string, chLabel: string): void {
    void RestAPI.post({
        url: `/channels/${channelId}/messages`,
        body: { content: url },
    })
        .then(() => showToast?.(`VoiceMessages: sent audio clip to ${chLabel}.`, "success"))
        .catch(() => showToast?.("VoiceMessages: failed to upload voice message.", "danger"));
}

definePlugin({
    name: "VoiceMessages",
    description: "Allows you to send voice messages like on mobile. To do so, right click the upload button and click Send Voice Message",
    tags: ["Voice"],
    authors: [Devs.Ven, Devs.Vap, Devs.Nickyux],
    isVencord: true,
    isModified: true,
    settings,

    start() {
        removeMenu = addContextMenuItem("channel-attach", {
            icon: "icons/Microphone.svg",
            id: "vc-send-vmsg",
            label: "Send Voice Message",
            render({ channelId }) {
                const ch = channelId ? ChannelStore.getChannel(channelId) : undefined;
                return ch?.guild_id && !(PermissionStore.can(PermissionsBits.SEND_VOICE_MESSAGES, ch) && PermissionStore.can(PermissionsBits.SEND_MESSAGES, ch)) ? null : {};
            },
            onClick(event) {
                const ch = event.channelId ? ChannelStore.getChannel(event.channelId) : undefined;
                if (ch?.guild_id && !(PermissionStore.can(PermissionsBits.SEND_VOICE_MESSAGES, ch) && PermissionStore.can(PermissionsBits.SEND_MESSAGES, ch))) return;
                const chLabel = ch?.name ? `#${ch.name}` : (event.channelId || "current channel");
                const clip = (readClipboard?.() || "").trim();
                const isAudioUrl = AUDIO_URL_RE.test(clip);
                const audioSettings = formatAudioSettings();
                if (event.channelId && isAudioUrl) {
                    activePreviewModal?.close();
                    activePreviewModal = null;
                    const channelId = event.channelId;
                    previewAudioUrl(clip);
                    const modal = openModal({
                        title: `Send Voice Message to ${chLabel}`,
                        size: "md",
                        body: {
                            type: "stack",
                            gap: 8,
                            children: [
                                { type: "text", text: audioSettings, size: 12, color: "muted" },
                                {
                                    type: "text",
                                    text: `Send audio link from clipboard? (Previewing now)\n${clip}${iosFormatWarning(clip)}`,
                                    size: 14,
                                    color: "text",
                                },
                            ],
                        },
                        footer: [
                            { id: "vmsg-cancel", label: "Cancel", variant: "secondary", action: "__eq_close__" },
                            { id: "vmsg-send", label: "Send", variant: "primary", action: "send" },
                        ],
                        onAction(action) {
                            if (action === "send") {
                                stopPreview();
                                sendAudioLink(channelId, clip, chLabel);
                                modal.close();
                            }
                        },
                        onClose() {
                            if (activePreviewModal?.id === modal.id) activePreviewModal = null;
                            stopPreview();
                        },
                    });
                    if (modal.native) {
                        activePreviewModal = modal;
                    } else {
                        stopPreview();
                    }
                    return;
                }
                confirmAction({
                    title: `Record Voice Message — ${chLabel}`,
                    body: [
                        audioSettings,
                        "",
                        "Native microphone capture & OggOpus attachment upload require native recorder support.",
                        "Tip: copy an audio URL (.ogg/.opus/.mp3/.wav) to your clipboard and click Send Voice Message again.",
                    ].join("\n"),
                    confirmText: settings.store.noiseSuppression ? "Disable Noise Suppression" : "Enable Noise Suppression",
                    onConfirm() {
                        settings.store.noiseSuppression = !settings.store.noiseSuppression;
                        showToast?.(
                            `VoiceMessages: noise suppression ${settings.store.noiseSuppression ? "enabled" : "disabled"}.`,
                            "info",
                        );
                    },
                });
            },
        });
    },

    stop() {
        activePreviewModal?.close();
        activePreviewModal = null;
        stopPreview();
        removeMenu?.();
        removeMenu = null;
    },
});
