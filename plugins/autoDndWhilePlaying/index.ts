import { definePluginSettings } from "@api/Settings";
import { PresenceStore, UserStore } from "@api/Stores";
import { getUserSetting, onUserSettingsChange, updateUserSettings } from "@api/UserSettings";
import { Devs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

const settings = definePluginSettings({
    statusToSet: {
        type: OptionType.SELECT,
        description: "Status to set while playing a game",
        options: [
            { label: "Online", value: "online" },
            { label: "Idle", value: "idle" },
            { label: "Do Not Disturb", value: "dnd", default: true },
            { label: "Invisible", value: "invisible" },
        ],
        onChange(next) {
            if (playingGame && savedStatus && next && next !== lastStatus) {
                setStatus(String(next));
            }
        },
    },
});

let selfId: string | null = null;
let lastStatus: string | null = null;
let savedStatus: string | null = null;
let playingGame = false;
let removeSettingsListener: (() => void) | null = null;

function hasPlayingActivity(activities: unknown): boolean {
    if (!Array.isArray(activities)) return false;
    return activities.some((a: any) => a && Number(a.type) === 0);
}

function collectSessionActivities(sessions: unknown): unknown[] {
    if (!Array.isArray(sessions)) return [];
    const out: unknown[] = [];
    for (const s of sessions) {
        if (Array.isArray((s as any)?.activities)) {
            for (const act of (s as any).activities) out.push(act);
        }
    }
    return out;
}

function getCurrentStatus(): string {
    const fromSettings = getUserSetting<string>("status");
    if (typeof fromSettings === "string" && fromSettings) return fromSettings;
    const fromStore = PresenceStore.getStatus()?.status;
    if (typeof fromStore === "string" && fromStore) return fromStore;
    return lastStatus || "online";
}

function handleUserSettingsChange(nextStatus: string | undefined): void {
    if (!nextStatus || typeof nextStatus !== "string") return;
    if (nextStatus !== lastStatus) {
        lastStatus = nextStatus;
        savedStatus = null;
    }
}

function setStatus(next: string): void {
    lastStatus = next;
    updateUserSettings({ status: next }).catch(() => {});
}

function handleActivities(activities: unknown): void {
    const nowPlaying = hasPlayingActivity(activities);
    if (nowPlaying === playingGame) return;
    playingGame = nowPlaying;

    const status = getCurrentStatus();
    if (nowPlaying) {
        if (status !== settings.store.statusToSet && status !== "invisible") {
            savedStatus = status;
            setStatus(settings.store.statusToSet);
        }
    } else if (savedStatus) {
        const toRestore = savedStatus;
        savedStatus = null;
        if (status !== toRestore) {
            setStatus(toRestore);
        }
    }
}

definePlugin({
    name: "AutoDNDWhilePlaying",
    description: "Automatically updates your online status (online, idle, dnd) when launching games",
    authors: [Devs.thororen],
    tags: ["Activity", "Utility"],
    settings,

    start() {
        const me = UserStore.getCurrentUser();
        if (typeof me?.id === "string") selfId = me.id;
        lastStatus = getCurrentStatus();
        const initial = PresenceStore.getStatus();
        if (Array.isArray(initial?.activities)) {
            handleActivities(initial.activities);
        }
        removeSettingsListener = onUserSettingsChange(data => {
            if (typeof data?.status === "string") {
                handleUserSettingsChange(data.status);
            }
        });
    },

    stop() {
        removeSettingsListener?.();
        removeSettingsListener = null;
        if (savedStatus && playingGame) {
            const toRestore = savedStatus;
            const status = getCurrentStatus();
            savedStatus = null;
            if (status !== toRestore) setStatus(toRestore);
        }
        selfId = null;
        lastStatus = null;
        savedStatus = null;
        playingGame = false;
    },

    gateway: {
        READY(data: { user?: { id?: string; }; sessions?: { status?: string; activities?: unknown; }[]; }) {
            if (typeof data?.user?.id === "string") selfId = data.user.id;
            if (!lastStatus && Array.isArray(data?.sessions) && typeof data.sessions[0]?.status === "string") {
                lastStatus = data.sessions[0].status;
            }
            if (Array.isArray(data?.sessions) && data.sessions.length > 0) {
                handleActivities(collectSessionActivities(data.sessions));
            }
        },
        SESSIONS_REPLACE(sessions: { status?: string; activities?: unknown; }[]) {
            if (!Array.isArray(sessions) || sessions.length === 0) return;
            handleActivities(collectSessionActivities(sessions));
        },
        PRESENCE_UPDATE(data: { user?: { id?: string; }; status?: string; activities?: unknown; }) {
            const myId = selfId ?? (typeof UserStore.getCurrentUser()?.id === "string" ? String(UserStore.getCurrentUser()?.id) : null);
            if (!myId || data?.user?.id !== myId) return;
            if (Array.isArray(data.activities)) handleActivities(data.activities);
        },
    },

    gatewaySend: {
        PRESENCE_UPDATE(data: { status?: string; activities?: unknown; }) {
            if (Array.isArray(data?.activities)) {
                handleActivities(data.activities);
            }
        },
    },
});
