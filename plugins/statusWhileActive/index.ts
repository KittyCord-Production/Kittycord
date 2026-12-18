import { RestAPI } from "@api/RestAPI";
import { definePluginSettings } from "@api/Settings";
import { PresenceStore, UserStore, VoiceStateStore } from "@api/Stores";
import { getUserSetting } from "@api/UserSettings";
import { EquicordDevs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

const settings = definePluginSettings({
    statusToSet: {
        type: OptionType.SELECT,
        description: "Status to set while in a voice channel.",
        options: [
            { label: "Online", value: "online" },
            { label: "Idle", value: "idle" },
            { label: "Do Not Disturb", value: "dnd", default: true },
            { label: "Invisible", value: "invisible" },
        ],
    },
});

let selfId: string | null = null;
let currentStatus = "online";
let savedStatus: string | null = null;
let inVoice = false;

function getSelfId(): string | null {
    return selfId ?? UserStore.getCurrentUser()?.id ?? null;
}

function applyStatus(next: string): void {
    currentStatus = next;
    RestAPI.patch({ url: "/users/@me/settings", body: { status: next } }).catch(() => {});
}

function syncVoiceStatus(nowInVoice: boolean): void {
    if (nowInVoice === inVoice) return;
    inVoice = nowInVoice;

    if (nowInVoice) {
        if (currentStatus !== settings.store.statusToSet) {
            savedStatus = currentStatus;
            applyStatus(settings.store.statusToSet);
        }
    } else if (savedStatus && savedStatus !== settings.store.statusToSet) {
        const restore = savedStatus;
        savedStatus = null;
        applyStatus(restore);
    }
}

definePlugin({
    name: "StatusWhileActive",
    description: "Automatically updates your online status when in a voice channel.",
    authors: [EquicordDevs.smuki],
    tags: ["Activity", "Customisation", "Voice"],
    settings,

    start() {
        selfId = UserStore.getCurrentUser()?.id ?? null;
        const storedStatus = getUserSetting<string>("status") || PresenceStore.getStatus()?.status;
        if (typeof storedStatus === "string" && storedStatus) currentStatus = storedStatus;
        if (selfId) {
            inVoice = Boolean(VoiceStateStore.getVoiceStateForUser(selfId)?.channel_id);
        }
    },

    stop() {
        if (savedStatus && inVoice) {
            applyStatus(savedStatus);
        }
        selfId = null;
        currentStatus = "online";
        savedStatus = null;
        inVoice = false;
    },

    gateway: {
        READY(data: { user?: { id?: string }; sessions?: { status?: string }[]; user_settings?: { status?: string } }) {
            if (typeof data?.user?.id === "string") selfId = data.user.id;
            if (Array.isArray(data?.sessions) && typeof data.sessions[0]?.status === "string") {
                currentStatus = data.sessions[0].status;
            } else if (typeof data?.user_settings?.status === "string") {
                currentStatus = data.user_settings.status;
            }
        },
        SESSIONS_REPLACE(data: { status?: string }[] | { sessions?: { status?: string }[] }) {
            const sessions = Array.isArray(data) ? data : data?.sessions;
            if (Array.isArray(sessions) && typeof sessions[0]?.status === "string") {
                currentStatus = sessions[0].status;
            }
        },
        USER_SETTINGS_UPDATE(data: { status?: string }) {
            if (typeof data?.status === "string") {
                currentStatus = data.status;
            }
        },
        PRESENCE_UPDATE(data: { user?: { id?: string }; status?: string }) {
            const me = getSelfId();
            if (me && data?.user?.id === me && typeof data.status === "string") {
                currentStatus = data.status;
            }
        },
        VOICE_STATE_UPDATE(vs: { user_id?: string; channel_id?: string | null }) {
            const me = getSelfId();
            if (!me || vs?.user_id !== me) return;
            syncVoiceStatus(Boolean(vs.channel_id));
        },
        VOICE_CHANNEL_STATUS_UPDATE() {
            const me = getSelfId();
            if (!me) return;
            syncVoiceStatus(Boolean(VoiceStateStore.getVoiceStateForUser(me)?.channel_id));
        },
    },
});
