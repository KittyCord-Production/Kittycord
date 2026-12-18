import { sendGatewayPayload } from "@api/Gateway";
import { definePluginSettings } from "@api/Settings";
import { PresenceStore, UserStore, VoiceStateStore } from "@api/Stores";
import { setTweak, unsetTweak } from "@api/Tweaks";
import { Devs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

const settings = definePluginSettings({
    dmCall: {
        type: OptionType.BOOLEAN,
        displayName: "Stay in DM calls alone",
        description: "Discord leaves a DM call after 3 minutes with nobody else in it.",
        default: true,
        onChange() {
            if (active) apply();
        },
    },
    guildAfk: {
        type: OptionType.BOOLEAN,
        displayName: "Skip the server AFK timeout",
        description: "Discord moves idle members to the AFK channel or disconnects them.",
        default: true,
        onChange() {
            if (active) apply();
        },
    },
});

let active = false;
let trackedVoiceChannelId: string | null = null;
let keepAliveTimer: number | null = null;

function isInVoice(): boolean {
    const me = UserStore.getCurrentUser();
    if (me?.id && VoiceStateStore.getVoiceStateForUser(me.id)?.channel_id) return true;
    return trackedVoiceChannelId !== null;
}

function apply() {
    if (settings.store.dmCall) setTweak("keep-dm-calls");
    else unsetTweak("keep-dm-calls");
    if (settings.store.guildAfk) setTweak("no-afk-move");
    else unsetTweak("no-afk-move");
}

function sendActivePresenceKeepAlive(): void {
    if (!isInVoice()) return;
    try {
        const st = PresenceStore.getStatus();
        const curStatus = st?.status === "idle" ? "online" : (st?.status || "online");
        sendGatewayPayload(3, {
            since: null,
            activities: Array.isArray(st?.activities) ? st.activities : [],
            status: curStatus,
            afk: false,
        });
    } catch {
        // Gateway not ready yet
    }
}

definePlugin({
    name: "DisableCallIdle",
    description: "Disables automatically getting kicked from a DM voice call after 3 minutes and being moved to an AFK voice channel.",
    tags: ["Voice", "Utility"],
    authors: [Devs.Nuckyz],
    isVencord: true,
    settings,

    start() {
        active = true;
        apply();
        const me = UserStore.getCurrentUser();
        trackedVoiceChannelId = me?.id ? (VoiceStateStore.getVoiceStateForUser(me.id)?.channel_id ?? null) : null;
        if (keepAliveTimer !== null) clearInterval(keepAliveTimer);
        keepAliveTimer = setInterval(sendActivePresenceKeepAlive, 180_000);
    },

    stop() {
        active = false;
        unsetTweak("keep-dm-calls");
        unsetTweak("no-afk-move");
        trackedVoiceChannelId = null;
        if (keepAliveTimer !== null) {
            clearInterval(keepAliveTimer);
            keepAliveTimer = null;
        }
    },

    gateway: {
        VOICE_STATE_UPDATE(data: Record<string, any>) {
            const me = UserStore.getCurrentUser();
            if (me?.id && data?.user_id === me.id) {
                trackedVoiceChannelId = typeof data.channel_id === "string" ? data.channel_id : null;
            }
        },
    },

    gatewaySend: {
        VOICE_STATE_UPDATE(data: Record<string, any>) {
            if (data && typeof data === "object" && "channel_id" in data) {
                trackedVoiceChannelId = typeof data.channel_id === "string" ? data.channel_id : null;
            }
        },
    },

    gatewaySendBefore: {
        PRESENCE_UPDATE(d: Record<string, any>) {
            if (!d || typeof d !== "object") return;
            if (isInVoice() && (d.afk === true || d.status === "idle")) {
                d.afk = false;
                if (d.status === "idle") d.status = "online";
                d.since = null;
                return d;
            }
        },
    },
});
