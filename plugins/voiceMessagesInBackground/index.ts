import { createAudioPlayer } from "@api/AudioPlayer";
import { addHeaderBarButton, updateHeaderBarButton } from "@api/HeaderBar";
import { addMessagePopoverButton } from "@api/MessagePopover";
import { ChannelStore } from "@api/Stores";
import { EquicordDevs } from "@utils/constants";
import { showToast } from "@utils/native";
import definePlugin from "@utils/types";
import { getContextMessage } from "../viewRaw/messageContext";

const IS_VOICE_MESSAGE = 1 << 13;

interface VoiceAttachmentMeta {
    url: string;
    durationSecs: number;
    channelId?: string;
}

interface ActiveBackgroundVoice {
    url: string;
    channelId?: string;
    durationSecs: number;
    positionSecs: number;
    updatedAt: number;
    speed: number;
    paused: boolean;
    player: Equicord.AudioPlayer;
}

let pluginRunning = false;
let voicePlaybackSpeed = 1;
let lastVoice: VoiceAttachmentMeta | null = null;
let active: ActiveBackgroundVoice | null = null;
let endTimer: number | null = null;
let unregHeaderBar: (() => void) | null = null;
let unregPopover: (() => void) | null = null;

function formatSecs(seconds: number): string {
    const clamped = Math.max(0, Math.floor(seconds));
    const mins = Math.floor(clamped / 60);
    const secs = clamped % 60;
    return `${mins}:${secs < 10 ? "0" : ""}${secs}`;
}

function currentPosition(state: ActiveBackgroundVoice): number {
    if (state.paused) return state.positionSecs;
    const elapsed = ((Date.now() - state.updatedAt) / 1000) * state.speed;
    const pos = state.positionSecs + elapsed;
    return state.durationSecs > 0 ? Math.min(pos, state.durationSecs) : pos;
}

function clearEndTimer(): void {
    if (endTimer !== null) {
        clearTimeout(endTimer);
        endTimer = null;
    }
}

function scheduleEndTimer(): void {
    clearEndTimer();
    if (!active || active.paused || active.durationSecs <= 0) return;
    const remainingSecs = active.durationSecs - currentPosition(active);
    if (remainingSecs <= 0.05) {
        stopPlayback();
        return;
    }
    const ms = Math.max(50, Math.ceil((remainingSecs / active.speed) * 1000));
    const target = active;
    endTimer = setTimeout(() => {
        endTimer = null;
        if (active === target && !target.paused) {
            stopPlayback();
        }
    }, ms);
}

function findVoiceMeta(msg: Record<string, any> | undefined, fallbackChannelId?: string): VoiceAttachmentMeta | null {
    if (!msg || !Array.isArray(msg.attachments)) return null;
    const att = msg.attachments.find((a: any) =>
        String(a?.content_type ?? "").startsWith("audio/") ||
        Boolean(a?.waveform) ||
        Boolean(a?.duration_secs) ||
        (Number(msg.flags ?? 0) & IS_VOICE_MESSAGE) !== 0);
    if (typeof att?.url !== "string") return null;
    const dur = Number(att.duration_secs);
    return {
        url: att.url,
        durationSecs: Number.isFinite(dur) && dur > 0 ? dur : 0,
        channelId: typeof msg.channel_id === "string" ? msg.channel_id : fallbackChannelId,
    };
}

function updateHeaderButton(): void {
    if (!active) {
        updateHeaderBarButton("voice-messages-in-background", {
            icon: "icons/Microphone.svg",
            tooltip: "Voice Messages In-Background (idle)",
            active: false,
            color: "default",
        });
        return;
    }
    const ch = active.channelId ? ChannelStore.getChannel(active.channelId) : undefined;
    const chLabel = ch?.name ? `#${ch.name}` : "Direct message";
    const pos = formatSecs(currentPosition(active));
    const timeStr = active.durationSecs > 0 ? `${pos}/${formatSecs(active.durationSecs)}` : pos;
    updateHeaderBarButton("voice-messages-in-background", {
        icon: active.paused ? "icons/Play.svg" : "icons/Pause.svg",
        tooltip: `${active.paused ? "Resume" : "Pause"} voice message (${chLabel} · ${timeStr} · ${active.speed}x)`,
        active: !active.paused,
        color: active.paused ? "default" : "brand",
    });
}

function stopPlayback(): void {
    clearEndTimer();
    if (!active) return;
    try {
        active.player.stop();
        active.player.delete();
    } catch {
        // ignore cleanup errors
    }
    active = null;
    updateHeaderButton();
}

function startPlayback(meta: VoiceAttachmentMeta, speed = voicePlaybackSpeed): void {
    stopPlayback();
    voicePlaybackSpeed = speed;
    const player = createAudioPlayer(meta.url, { speed, persistent: true });
    player.play();
    active = {
        url: meta.url,
        channelId: meta.channelId,
        durationSecs: meta.durationSecs,
        positionSecs: 0,
        updatedAt: Date.now(),
        speed,
        paused: false,
        player,
    };
    lastVoice = meta;
    scheduleEndTimer();
    updateHeaderButton();
}

function togglePlayback(): void {
    if (!active) {
        if (lastVoice) {
            startPlayback(lastVoice, voicePlaybackSpeed);
            showToast?.("Playing latest voice message in background", "info");
        } else {
            showToast?.("No voice message loaded for background playback", "info");
        }
        return;
    }
    if (active.paused) {
        active.updatedAt = Date.now();
        active.player.play();
        active.paused = false;
        scheduleEndTimer();
    } else {
        active.positionSecs = currentPosition(active);
        active.updatedAt = Date.now();
        active.player.pause();
        active.paused = true;
        clearEndTimer();
    }
    updateHeaderButton();
}

definePlugin({
    name: "VoiceMessagesInBackground",
    description: "Keeps voice messages playing across chats with a synchronized mini player.",
    tags: ["Voice", "Media", "Chat"],
    authors: [EquicordDevs.ELJoOker],

    start() {
        pluginRunning = true;
        unregHeaderBar = addHeaderBarButton("voice-messages-in-background", {
            location: "channeltoolbar",
            priority: 30,
            icon: "icons/Microphone.svg",
            tooltip: "Voice Messages In-Background (idle)",
            active: false,
            color: "default",
            onClick() {
                togglePlayback();
            },
        });

        const onPlayMessage = async (event: Equicord.UiClickEvent) => {
            const msg = await getContextMessage(event);
            if (!pluginRunning) return;
            const meta = findVoiceMeta(msg, event.channelId);
            if (!meta) {
                showToast?.("VoiceMessagesInBackground: no voice attachment on this message.", "info");
                return;
            }
            startPlayback(meta, voicePlaybackSpeed);
            showToast?.("Playing voice message in background", "success");
        };

        unregPopover = addMessagePopoverButton("vmib-play", {
            icon: "icons/Waveform.svg",
            tooltip: "Play Voice Message in Background",
            color: "default",
            onClick: onPlayMessage,
        });
    },

    stop() {
        pluginRunning = false;
        stopPlayback();
        unregHeaderBar?.();
        unregHeaderBar = null;
        unregPopover?.();
        unregPopover = null;
        lastVoice = null;
        voicePlaybackSpeed = 1;
    },

    gateway: {
        MESSAGE_CREATE(data: Record<string, any>) {
            const meta = findVoiceMeta(data);
            if (meta) {
                lastVoice = meta;
            }
        },
    },
});
