import { Devs } from "@utils/constants";
import definePlugin from "@utils/types";

function rewriteActivities(activities: unknown): boolean {
    if (!Array.isArray(activities)) return false;
    let changed = false;
    for (const activity of activities) {
        if (
            activity &&
            typeof activity === "object" &&
            activity.type === 2 &&
            (activity.name === "Spotify" || activity.id === "spotify:1") &&
            typeof activity.details === "string" &&
            activity.details.length > 0 &&
            activity.state !== activity.details
        ) {
            activity.state = activity.details;
            changed = true;
        }
    }
    return changed;
}

function rewritePresenceList(presences: unknown): boolean {
    if (!Array.isArray(presences)) return false;
    let changed = false;
    for (const p of presences) {
        if (rewriteActivities(p?.activities)) changed = true;
    }
    return changed;
}

definePlugin({
    name: "ShowSongName",
    description: "Shows song name instead of artist for Spotify activity",
    authors: [Devs.prism],
    tags: ["Activity"],

    gatewayBefore: {
        PRESENCE_UPDATE(data: any) {
            if (rewriteActivities(data?.activities)) return data;
        },
        SESSIONS_REPLACE(data: any) {
            if (!Array.isArray(data)) return;
            let changed = false;
            for (const session of data) {
                if (rewriteActivities(session?.activities)) changed = true;
            }
            if (changed) return data;
        },
        READY(data: any) {
            let changed = false;
            if (rewritePresenceList(data?.presences)) changed = true;
            if (Array.isArray(data?.sessions)) {
                for (const session of data.sessions) {
                    if (rewriteActivities(session?.activities)) changed = true;
                }
            }
            if (Array.isArray(data?.guilds)) {
                for (const g of data.guilds) {
                    if (rewritePresenceList(g?.presences)) changed = true;
                }
            }
            if (changed) return data;
        },
        READY_SUPPLEMENTAL(data: any) {
            let changed = false;
            if (rewritePresenceList(data?.merged_presences?.friends)) changed = true;
            if (Array.isArray(data?.merged_presences?.guilds)) {
                for (const guildPresences of data.merged_presences.guilds) {
                    if (rewritePresenceList(guildPresences)) changed = true;
                }
            }
            if (changed) return data;
        },
        GUILD_CREATE(data: any) {
            if (rewritePresenceList(data?.presences)) return data;
        },
        GUILD_MEMBER_LIST_UPDATE(data: any) {
            if (!Array.isArray(data?.ops)) return;
            let changed = false;
            for (const op of data.ops) {
                if (rewriteActivities(op?.item?.member?.presence?.activities)) changed = true;
                if (Array.isArray(op?.items)) {
                    for (const item of op.items) {
                        if (rewriteActivities(item?.member?.presence?.activities)) changed = true;
                    }
                }
            }
            if (changed) return data;
        },
    },
});
