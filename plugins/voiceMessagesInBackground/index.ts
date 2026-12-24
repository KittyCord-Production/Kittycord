import { createAudioPlayer } from "@api/AudioPlayer";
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
let active: ActiveBackgroundVoice | null = null;
let endTimer: number | null = null;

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
    scheduleEndTimer();
}

function togglePlayback(): void {
    if (!active) return;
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
}

definePlugin({
    name: "VoiceMessagesInBackground",
    description: "Keeps voice messages playing across chats with a synchronized mini player.",
    tags: ["Voice", "Media", "Chat"],
    authors: [EquicordDevs.ELJoOker],

    headerBarButton: {
        icon: "icons/Microphone.svg",
        location: "channeltoolbar",
        priority: 30,
        render() {
            if (!active) return null;
            const ch = active.channelId ? ChannelStore.getChannel(active.channelId) : undefined;
            const chLabel = ch?.name ? `#${ch.name}` : "Direct message";
            const pos = formatSecs(currentPosition(active));
            const timeStr = active.durationSecs > 0 ? `${pos}/${formatSecs(active.durationSecs)}` : pos;
            return {
                icon: active.paused ? "icons/Play.svg" : "icons/Pause.svg",
                tooltip: `${active.paused ? "Resume" : "Pause"} voice message (${chLabel} · ${timeStr} · ${active.speed}x)`,
                active: !active.paused,
                color: active.paused ? "default" : "brand",
                onClick() {
                    togglePlayback();
                },
            };
        },
    },

    messagePopoverButton: {
        icon: "icons/Waveform.svg",
        render(message) {
            if (message.author && !findVoiceMeta(message)) return null;
            return {
                label: "Play Voice Message in Background",
                icon: "icons/Waveform.svg",
                async onClick(event) {
                    const msg = await getContextMessage(event);
                    if (!pluginRunning) return;
                    const meta = findVoiceMeta(msg, event.channelId);
                    if (!meta) {
                        showToast?.("VoiceMessagesInBackground: no voice attachment on this message.", "info");
                        return;
                    }
                    startPlayback(meta, voicePlaybackSpeed);
                    showToast?.("Playing voice message in background", "success");
                },
            };
        },
    },

    start() {
        pluginRunning = true;
    },

    stop() {
        pluginRunning = false;
        stopPlayback();
        voicePlaybackSpeed = 1;
    },
});
