import * as DataStore from "@api/DataStore";
import { showNotification } from "@api/Notifications";
import { RestAPI } from "@api/RestAPI";
import { definePluginSettings } from "@api/Settings";
import { UserStore } from "@api/Stores";
import { Devs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

interface SavedSession {
    name: string;
    isNew: boolean;
}

interface AuthSession {
    id_hash: string;
    client_info: {
        os: string;
        platform: string;
        location: string;
    };
}

let checkInterval: number | undefined;
let loadedUserId: string | undefined;
let savedSessions: Record<string, SavedSession> = {};

async function checkNewSessions(): Promise<void> {
    const userId = UserStore.getCurrentUser()?.id;
    if (!userId) return;
    const dataKey = `BetterSessions_savedSessions_${userId}`;
    if (loadedUserId !== userId) {
        savedSessions = await DataStore.get<Record<string, SavedSession>>(dataKey) ?? {};
        loadedUserId = userId;
    }
    const { body } = await RestAPI.get<{ user_sessions: AuthSession[]; }>({ url: "/auth/sessions" });
    for (const session of body.user_sessions) {
        if (savedSessions[session.id_hash]) continue;
        savedSessions[session.id_hash] = { name: "", isNew: true };
        showNotification({
            title: "BetterSessions",
            body: `New session:\n${session.client_info.os} · ${session.client_info.platform} · ${session.client_info.location}`,
            permanent: true,
        });
    }
    await DataStore.set(dataKey, savedSessions);
}

const settings = definePluginSettings({
    backgroundCheck: {
        type: OptionType.BOOLEAN,
        description: "Check for new sessions in the background, and display notifications when they are detected",
        default: false,
        restartNeeded: true,
    },
    checkInterval: {
        description: "How often to check for new sessions in the background (if enabled), in minutes",
        type: OptionType.NUMBER,
        default: 20,
        min: 1,
        restartNeeded: true,
    },
});

definePlugin({
    name: "BetterSessions",
    description: "Enhances the sessions (devices) menu. Allows you to view exact timestamps, give each session a custom name, and receive notifications about new sessions.",
    authors: [Devs.amia],
    isVencord: true,
    tags: ["Notifications", "Customisation", "Utility"],
    settings,

    start() {
        void checkNewSessions().catch(() => { });
        if (settings.store.backgroundCheck) {
            checkInterval = setInterval(() => void checkNewSessions().catch(() => { }), settings.store.checkInterval * 60 * 1000);
        }
    },

    stop() {
        clearInterval(checkInterval);
        loadedUserId = undefined;
    },

    gateway: {
        READY() {
            if (!loadedUserId) void checkNewSessions().catch(() => { });
        },
    },
});
