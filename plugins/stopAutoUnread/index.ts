import { EquicordDevs } from "@utils/constants";
import definePlugin from "@utils/types";

function stripAutoUnreadOverrides(overrides: Record<string, any>): boolean {
    let stripped = false;
    for (const chId of Object.keys(overrides)) {
        const ov = overrides[chId];
        if (ov && typeof ov === "object" && ov.message_notifications === 0 && Object.keys(ov).length === 1) {
            delete overrides[chId];
            stripped = true;
        }
    }
    return stripped;
}

// Stops Discord from automatically bumping a channel's notification setting to "All Messages"
// (message_notifications: 0) on channel override PATCHes when the user only opened/interacted with it.
definePlugin({
    name: "StopAutoUnread",
    description: 'Stops Discord from automatically bumping a channels notification setting to "All Messages"',
    authors: [EquicordDevs.SobakinTech],
    tags: ["Notifications"],

    onBeforeRestRequest(req) {
        if (req.method !== "PATCH" || !req.body || typeof req.body !== "object") return;

        // Single-guild settings PATCH
        if (/^\/users\/@me\/guilds\/(?:\d+|@me)\/settings(?:\?|$)/.test(req.url)) {
            const overrides = req.body.channel_overrides;
            if (!overrides || typeof overrides !== "object") return;
            const stripped = stripAutoUnreadOverrides(overrides);
            if (stripped && Object.keys(overrides).length === 0 && Object.keys(req.body).length === 1) {
                return { cancel: true };
            }
            return;
        }

        // Bulk guild settings PATCH
        if (/^\/users\/@me\/guilds\/settings(?:\?|$)/.test(req.url)) {
            const guilds = req.body.guilds;
            if (!guilds || typeof guilds !== "object") return;
            let stripped = false;
            for (const gId of Object.keys(guilds)) {
                const entry = guilds[gId];
                if (entry && typeof entry === "object" && entry.channel_overrides && typeof entry.channel_overrides === "object") {
                    if (stripAutoUnreadOverrides(entry.channel_overrides)) {
                        stripped = true;
                        if (Object.keys(entry.channel_overrides).length === 0 && Object.keys(entry).length === 1) {
                            delete guilds[gId];
                        }
                    }
                }
            }
            if (stripped && Object.keys(guilds).length === 0 && Object.keys(req.body).length === 1) {
                return { cancel: true };
            }
        }
    },
});
