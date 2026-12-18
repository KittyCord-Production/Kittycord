import { ChannelStore, UserStore, VoiceStateStore } from "@api/Stores";
import { Devs } from "@utils/constants";
import { showToast } from "@utils/native";
import definePlugin from "@utils/types";

const DOUBLE_CLICK_WINDOW_MS = 500;
const GUILD_VOCAL_TYPES = new Set([2, 13]); // GuildVoice, GuildStageVoice

const clickTimers = new Map<string, { timeout: number; count: number }>();
let currentVoiceChannelId: string | null = null;

function clearAllTimers(): void {
    for (const entry of clickTimers.values()) {
        clearTimeout(entry.timeout);
    }
    clickTimers.clear();
}

function getCurrentVoiceChannelId(): string | null {
    const me = UserStore.getCurrentUser();
    const vs = me?.id ? VoiceStateStore.getVoiceStateForUser(me.id) : undefined;
    if (vs && "channel_id" in vs) {
        return typeof vs.channel_id === "string" ? vs.channel_id : null;
    }
    return currentVoiceChannelId;
}

definePlugin({
    name: "VoiceChatDoubleClick",
    description: "Join voice chats via double click instead of single click",
    tags: ["Voice"],
    authors: [Devs.Ven, Devs.D3SOX, Devs.sadan],
    isVencord: true,

    start() {
        currentVoiceChannelId = getCurrentVoiceChannelId();
    },

    stop() {
        clearAllTimers();
        currentVoiceChannelId = null;
    },

    gateway: {
        READY() {
            currentVoiceChannelId = getCurrentVoiceChannelId();
        },
        VOICE_STATE_UPDATE(vs: { user_id?: string; channel_id?: string | null }) {
            const me = UserStore.getCurrentUser();
            if (me?.id && vs?.user_id === me.id) {
                currentVoiceChannelId = typeof vs.channel_id === "string" ? vs.channel_id : null;
            }
        },
    },

    gatewaySendBefore: {
        VOICE_STATE_UPDATE(data: { guild_id?: string | null; channel_id?: string | null }) {
            if (!data || typeof data !== "object") return;
            const targetId = typeof data.channel_id === "string" ? data.channel_id : null;
            // Always allow leaving voice, DM calls, or mute/deaf updates in the current channel.
            if (!targetId || !data.guild_id) return;
            if (getCurrentVoiceChannelId() === targetId) return;

            const ch = ChannelStore.getChannel(targetId);
            if (ch && typeof ch.type === "number" && !GUILD_VOCAL_TYPES.has(ch.type)) return;

            const existing = clickTimers.get(targetId);
            if (existing) {
                clearTimeout(existing.timeout);
                clickTimers.delete(targetId);
                return; // Second click within 500ms: allow join.
            }

            const timeout = setTimeout(() => {
                clickTimers.delete(targetId);
            }, DOUBLE_CLICK_WINDOW_MS);
            clickTimers.set(targetId, { timeout, count: 1 });

            const chName = ch?.name ? `#${ch.name}` : "voice channel";
            showToast?.(`Click again to join ${chName}`, "info");
            return false;
        },
    },
});
