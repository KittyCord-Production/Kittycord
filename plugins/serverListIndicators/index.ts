import { addServerListElement, updateServerListElement } from "@api/ServerList";
import { definePluginSettings } from "@api/Settings";
import { GuildStore, PresenceStore, RelationshipStore } from "@api/Stores";
import { Devs, EquicordDevs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

const IndicatorType = {
    SERVER: 1 << 0,
    FRIEND: 1 << 1,
    BOTH: (1 << 0) | (1 << 1),
} as const;

const settings = definePluginSettings({
    mode: {
        description: "Mode",
        type: OptionType.SELECT,
        onChange(value: number) {
            refreshIndicatorLabel(value);
        },
        options: [
            { label: "Only online friend count", value: IndicatorType.FRIEND, default: true },
            { label: "Only server count", value: IndicatorType.SERVER },
            { label: "Both server and online friend counts", value: IndicatorType.BOTH },
        ],
    },
});

const pendingJoinRequestGuildIds = new Set<string>();
let removeSlot: (() => void) | null = null;

function getIndicatorStats() {
    const guilds = GuildStore.getGuilds();
    const joinedIds = new Set(guilds.map(g => String(g?.id ?? "")));
    let pendingExtra = 0;
    for (const id of pendingJoinRequestGuildIds) {
        if (id && !joinedIds.has(id)) pendingExtra++;
    }
    const guildCount = guilds.length + pendingExtra;
    const friends = RelationshipStore.getFriends();
    const onlineFriends = friends.filter(f => {
        const p = PresenceStore.getPresence(String(f?.id ?? ""));
        return Boolean(p?.status && p.status !== "offline" && p.status !== "invisible");
    });
    return { guildCount, totalFriends: friends.length, onlineFriends };
}

function formatTooltip(mode: number, onlineCount: number, guildCount: number): string {
    switch (mode) {
        case IndicatorType.BOTH:
            return `${onlineCount} Friends, ${guildCount} Servers`;
        case IndicatorType.SERVER:
            return `${guildCount} Servers`;
        case IndicatorType.FRIEND:
        default:
            return `${onlineCount} Friends`;
    }
}

function refreshIndicatorLabel(nextMode?: number): void {
    if (!removeSlot) return;
    const { guildCount, onlineFriends } = getIndicatorStats();
    const mode = Number(nextMode ?? settings.store.mode) || IndicatorType.FRIEND;
    const children: Equicord.UiNode[] = [];
    if (mode & IndicatorType.FRIEND) {
        children.push({
            type: "row",
            gap: 4,
            children: [
                { type: "icon", icon: "icons/Friends.svg", size: 12 },
                { type: "text", text: String(onlineFriends.length), size: 12 },
            ],
        });
    }
    if (mode & IndicatorType.SERVER) {
        children.push({
            type: "row",
            gap: 4,
            children: [
                { type: "icon", icon: "icons/Server.svg", size: 12 },
                { type: "text", text: String(guildCount), size: 12 },
            ],
        });
    }
    updateServerListElement("server-list-indicators", {
        icon: mode === IndicatorType.SERVER ? "icons/Server.svg" : "icons/Friends.svg",
        label: "Server & Friend Indicators",
        tooltip: formatTooltip(mode, onlineFriends.length, guildCount),
        mode,
        node: { type: "stack", gap: 2, children },
    });
}

function syncJoinRequestsFromReady(data: any): void {
    pendingJoinRequestGuildIds.clear();
    const list = data?.user_guild_join_requests;
    if (!Array.isArray(list)) return;
    for (const req of list) {
        const guildId = String(req?.guild_id ?? "");
        const status = String(req?.application_status ?? "");
        if (guildId && (!status || status === "SUBMITTED" || status === "STARTED")) {
            pendingJoinRequestGuildIds.add(guildId);
        }
    }
}

definePlugin({
    name: "ServerListIndicators",
    description: "Add online friend count or server count in the server list",
    tags: ["Servers", "Appearance"],
    authors: [Devs.Rini, EquicordDevs.Panniku],
    isVencord: true,
    settings,

    start() {
        const mode = Number(settings.store.mode) || IndicatorType.FRIEND;
        removeSlot = addServerListElement("server-list-indicators", {
            icon: mode === IndicatorType.SERVER ? "icons/Server.svg" : "icons/Friends.svg",
            label: "Server & Friend Indicators",
            tooltip: "Server & Friend Indicators",
            mode,
        });
        refreshIndicatorLabel();
    },

    stop() {
        removeSlot?.();
        removeSlot = null;
        pendingJoinRequestGuildIds.clear();
    },

    gateway: {
        READY(data) {
            syncJoinRequestsFromReady(data);
            refreshIndicatorLabel();
        },
        READY_SUPPLEMENTAL() { refreshIndicatorLabel(); },
        GUILD_CREATE(g) {
            if (g?.id) pendingJoinRequestGuildIds.delete(String(g.id));
            refreshIndicatorLabel();
        },
        GUILD_DELETE() { refreshIndicatorLabel(); },
        PRESENCE_UPDATE() { refreshIndicatorLabel(); },
        RELATIONSHIP_ADD() { refreshIndicatorLabel(); },
        RELATIONSHIP_REMOVE() { refreshIndicatorLabel(); },
        RELATIONSHIP_UPDATE() { refreshIndicatorLabel(); },
        USER_GUILD_JOIN_REQUEST_UPDATE(data) {
            const guildId = String(data?.request?.guild_id ?? data?.guild_id ?? "");
            const status = String(data?.request?.application_status ?? data?.status ?? "");
            if (guildId) {
                if (status === "APPROVED" || status === "REJECTED") pendingJoinRequestGuildIds.delete(guildId);
                else pendingJoinRequestGuildIds.add(guildId);
                refreshIndicatorLabel();
            }
        },
        USER_GUILD_JOIN_REQUEST_DELETE(data) {
            const guildId = String(data?.guild_id ?? "");
            if (guildId) {
                pendingJoinRequestGuildIds.delete(guildId);
                refreshIndicatorLabel();
            }
        },
    },
});
