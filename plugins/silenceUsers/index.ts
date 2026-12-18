import { definePluginSettings } from "@api/Settings";
import { EquicordDevs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

const settings = definePluginSettings({
    mutedUserIds: {
        type: OptionType.STRING,
        description: "Comma-separated Discord user IDs to silence pings and server badges.",
        default: "",
        restartNeeded: false,
    },
});

let cachedRaw = "";
let cachedSet = new Set<string>();

function getMutedIds(): Set<string> {
    const raw = settings.store.mutedUserIds ?? "";
    if (raw !== cachedRaw) {
        cachedRaw = raw;
        cachedSet = new Set(raw.split(",").map(id => id.trim()).filter(Boolean));
    }
    return cachedSet;
}

function silenceMessage(message: Record<string, any>) {
    const muted = getMutedIds();
    if (!muted.size) return;
    const authorId = String(message?.author?.id ?? "");
    if (!authorId || !muted.has(authorId)) return;
    return { ...message, mention_everyone: false, mention_roles: [], mentions: [] };
}

function silenceNotification(event: Record<string, any>) {
    const muted = getMutedIds();
    if (!muted.size) return;
    const msg = event?.message ?? event?.notification?.message;
    const authorId = String(msg?.author?.id ?? "");
    if (authorId && muted.has(authorId)) return false;
}

definePlugin({
    name: "SilenceUsers",
    description: "Silences @mention pings and server badge counts from specific users. Regular messages and DMs are untouched.",
    authors: [EquicordDevs.dka],
    tags: ["Notifications"],
    settings,
    stop() {
        cachedRaw = "";
        cachedSet.clear();
    },
    gatewayBefore: {
        MESSAGE_CREATE: silenceMessage,
        MESSAGE_UPDATE: silenceMessage,
        NOTIFICATION_CREATE: silenceNotification,
    },
});
