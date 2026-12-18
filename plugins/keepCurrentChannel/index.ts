import * as DataStore from "@api/DataStore";
import { dismissNotice, showNotice } from "@api/Notices";
import { ChannelStore, UserStore } from "@api/Stores";
import { Devs } from "@utils/constants";
import { openExternal, showToast } from "@utils/native";
import definePlugin from "@utils/types";

const STORE_KEY = "KeepCurrentChannel_previousData";
const CHANNEL_ACTIVITY_RE = /^\/channels\/(\d+)\/(?:messages(?:\/\d+\/ack)?|typing)(?:\?|$)/;

interface SavedLocation {
    guildId: string | null;
    channelId: string;
    savedAt: number;
}

let lastLocation: SavedLocation | null = null;
let activeNoticeId: string | null = null;
let loadPromise: Promise<void> | null = null;
let restoredThisSession = false;

function showRestoreNotice(): void {
    if (!lastLocation?.channelId || restoredThisSession) return;
    const target = lastLocation;
    const ch = ChannelStore.getChannel(target.channelId);
    if (!ch && target.guildId !== "@favorites") return;
    restoredThisSession = true;
    const label = ch?.name ? `#${ch.name}` : (target.guildId === "@favorites" ? "Favorites" : target.channelId);
    const jumpUrl = ch
        ? `discord://-/channels/${target.guildId || "@me"}/${target.channelId}`
        : `discord://-/channels/@favorites`;
    showToast?.(`KeepCurrentChannel: last channel was ${label}`);
    if (activeNoticeId) dismissNotice(activeNoticeId);
    activeNoticeId = showNotice({
        message: `KeepCurrentChannel: return to your previous channel (${label})`,
        buttonText: "Jump",
        callback() {
            openExternal?.(jumpUrl);
            if (activeNoticeId) {
                dismissNotice(activeNoticeId);
                activeNoticeId = null;
            }
        },
    });
}

function rememberLocation(channelId: string): void {
    if (!channelId) return;
    if (lastLocation?.channelId === channelId) return;
    const ch = ChannelStore.getChannel(channelId);
    lastLocation = {
        guildId: ch?.guild_id ?? null,
        channelId,
        savedAt: Date.now(),
    };
    void DataStore.set(STORE_KEY, lastLocation);
}

definePlugin({
    name: "KeepCurrentChannel",
    description: "Attempt to navigate to the channel you were in before switching accounts or loading Discord.",
    tags: ["Utility", "Organisation"],
    authors: [Devs.Nuckyz],
    isVencord: true,

    start() {
        restoredThisSession = false;
        loadPromise = DataStore.get<SavedLocation>(STORE_KEY).then(saved => {
            if (saved && typeof saved.channelId === "string" && !lastLocation) {
                lastLocation = saved;
            }
            if (UserStore.getCurrentUser()?.id) showRestoreNotice();
        });
        return loadPromise;
    },

    stop() {
        if (activeNoticeId) {
            dismissNotice(activeNoticeId);
            activeNoticeId = null;
        }
        lastLocation = null;
        loadPromise = null;
        restoredThisSession = false;
    },

    onBeforeMessageSend(channelId: string) {
        if (channelId) rememberLocation(channelId);
    },

    onBeforeRestRequest(req) {
        if (req.method !== "GET" && req.method !== "POST") return;
        const m = CHANNEL_ACTIVITY_RE.exec(req.url);
        if (m?.[1]) rememberLocation(m[1]);
    },

    gateway: {
        async READY() {
            if (loadPromise) await loadPromise;
            restoredThisSession = false;
            showRestoreNotice();
        },
        MESSAGE_CREATE(data: Record<string, any>) {
            const me = UserStore.getCurrentUser();
            if (me?.id && data?.author?.id === me.id && typeof data?.channel_id === "string") {
                rememberLocation(data.channel_id);
            }
        },
        CHANNEL_DELETE(data: Record<string, any>) {
            if (data?.id && lastLocation?.channelId === String(data.id)) {
                lastLocation = null;
                void DataStore.del(STORE_KEY);
            }
        },
        GUILD_DELETE(data: Record<string, any>) {
            if (data?.id && !data?.unavailable && lastLocation?.guildId === String(data.id)) {
                lastLocation = null;
                void DataStore.del(STORE_KEY);
            }
        },
    },
});
