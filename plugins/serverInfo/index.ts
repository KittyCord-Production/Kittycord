import { addContextMenuItem } from "@api/ContextMenu";
import { RestAPI } from "@api/RestAPI";
import { definePluginSettings } from "@api/Settings";
import { ChannelStore, GuildStore, RelationshipStore, UserStore, sql } from "@api/Stores";
import { Devs, EquicordDevs } from "@utils/constants";
import { openModal, showAlert } from "@utils/modal";
import definePlugin, { OptionType } from "@utils/types";
import { timestampFromSnowflake } from "../shared/snowflake";

import { guildArgs, MEMBERS_SQL, MUTUAL_SQL, mutualArgs, parseMembers, parseMutual, parseRelationships, RELATIONSHIPS_SQL, type CachedUser } from "./logic";

const VERIFICATION_LEVELS = ["None", "Low", "Medium", "High", "Highest"] as const;

const settings = definePluginSettings({
    sorting: {
        type: OptionType.SELECT,
        description: "Username or if applicable Display Name",
        options: [
            { label: "Username", value: "username" },
            { label: "Display Name", value: "displayname", default: true },
            { label: "Dont Sort", value: "none" },
        ],
    },
});

const cleanups: (() => void)[] = [];
const ignoredUserIds = new Set<string>();

function syncRelationship(rel: Record<string, any>) {
    const id = rel?.id ? String(rel.id) : "";
    if (!id) return;
    if (rel.user_ignored) ignoredUserIds.add(id);
    else ignoredUserIds.delete(id);
}

function getIgnoredRelationships(): Record<string, any>[] {
    const result: Record<string, any>[] = [];
    for (const id of ignoredUserIds) {
        const rel = RelationshipStore.getRelationship(id);
        if (rel) result.push(rel);
        else result.push({ id });
    }
    return result;
}

function safeFormatDateTime(d: Date): string {
    try {
        return d.toLocaleString();
    } catch {
        return d.toISOString();
    }
}

function sortUsers(users: Record<string, any>[]): Record<string, any>[] {
    if (settings.store.sorting === "none") return users;
    const byUsername = settings.store.sorting === "username";
    const key = (user: Record<string, any>) =>
        String((byUsername ? user.username : user.global_name || user.username) || user.id || "");
    return [...users].sort((left, right) => key(left).localeCompare(key(right)));
}

function formatUserName(user: Record<string, any>): string {
    return String(user.global_name || user.username || user.id || "");
}

function resolveUser(id: string, cached: CachedUser | null): Record<string, any> {
    return UserStore.getUser(id) ?? cached ?? { id };
}

type LoadState = "loading" | "ready" | "error";

async function openGuildInfoModal(guildId: string): Promise<void> {
    const cachedGuild = GuildStore.getGuild(guildId);
    const isSnowflake = /^\d{17,20}$/.test(guildId);
    if (!cachedGuild && !/^\d+$/.test(guildId)) {
        showAlert("Server Info", `Invalid server ID: ${guildId}`);
        return;
    }

    let guild: Record<string, any>;
    if (cachedGuild) {
        guild = cachedGuild;
    } else {
        const result = await RestAPI.get({ url: `/guilds/${guildId}`, query: { with_counts: true } }).catch(() => undefined);
        if (!result?.body) {
            showAlert("Server Info", `Could not load server ${guildId}.`);
            return;
        }
        guild = result.body;
    }

    let ownerId = guild.owner_id ? String(guild.owner_id) : "";
    let owner = ownerId ? UserStore.getUser(ownerId) : undefined;

    const memberIds = new Set<string>();
    let friendsList: Record<string, any>[] = [];
    let blockedList: Record<string, any>[] = [];
    let ignoredList: Record<string, any>[] = [];
    let mutualMembers: Array<{ user: Record<string, any>; count: number; }> = [];
    let membersState: LoadState = "loading";
    let relationshipsState: LoadState = "loading";
    let mutualState: LoadState = "loading";
    const currentUser = UserStore.getCurrentUser();
    const meId = currentUser?.id ? String(currentUser.id) : "";

    type TabId = "info" | "friends" | "mutual" | "blocked" | "ignored";
    let currentTab: TabId = "info";

    const statField = (label: string, value: string): Equicord.UiNode => ({
        type: "stack",
        gap: 2,
        flexGrow: 1,
        children: [
            { type: "text", text: label, size: 12, weight: 600, color: "muted" },
            { type: "text", text: value, size: 14, color: "text" },
        ],
    });

    const renderMessage = (text: string, color = "muted"): Equicord.UiNode => ({
        type: "stack",
        align: "center",
        paddingY: 36,
        children: [{ type: "text", text, size: 14, color }],
    });

    const renderLoaded = (state: LoadState, render: () => Equicord.UiNode): Equicord.UiNode => {
        if (state === "loading") return renderMessage("Loading users.");
        if (state === "error") return renderMessage("Could not read the server cache.", "danger");
        return render();
    };

    const tabLabel = (label: string, state: LoadState, count: number): string =>
        state === "ready" ? `${label} (${count})` : label;

    const renderUserList = (users: Record<string, any>[], emptyText: string, extra?: (u: Record<string, any>) => string): Equicord.UiNode => {
        if (!users.length) return renderMessage(emptyText);
        return {
            type: "scroll",
            id: `si-users-${currentTab}`,
            height: 340,
            gap: 4,
            paddingY: 4,
            children: users.map(u => {
                const uid = String(u.id ?? "");
                const uname = formatUserName(u);
                const sub = extra ? extra(u) : (u.username && u.username !== uname ? `@${u.username}` : uid);
                return {
                    type: "row",
                    align: "center",
                    gap: 10,
                    paddingX: 10,
                    paddingY: 6,
                    radius: 6,
                    hover: true,
                    children: [
                        { type: "avatar", userId: uid, name: uname, size: 32 },
                        {
                            type: "stack",
                            gap: 1,
                            flexGrow: 1,
                            children: [
                                { type: "text", text: uname, size: 14, weight: 600, color: "text" },
                                { type: "text", text: sub, size: 12, color: "muted" },
                            ],
                        },
                    ],
                };
            }),
        };
    };

    const buildBody = (): Equicord.UiNode => {
        const ownerName = owner?.global_name || owner?.username || ownerId || "Unknown";
        const createdAt = isSnowflake
            ? new Date(timestampFromSnowflake(guildId))
            : null;
        const joinedAtRaw = cachedGuild?.joined_at ?? guild.joined_at;
        const joinedAt = joinedAtRaw ? new Date(joinedAtRaw) : null;
        const vanity = guild.vanity_url_code ?? cachedGuild?.vanity_url_code;
        const locale = guild.preferred_locale ?? cachedGuild?.preferred_locale ?? "-";
        const verificationLevel = VERIFICATION_LEVELS[guild.verification_level ?? cachedGuild?.verification_level] ?? "?";
        const boostCount = guild.premium_subscription_count ?? cachedGuild?.premium_subscription_count ?? 0;
        const boostTier = guild.premium_tier ?? cachedGuild?.premium_tier ?? 0;
        const channels = ChannelStore.getChannels(guildId);
        const roles: Record<string, any>[] = guild.roles ?? cachedGuild?.roles ?? [];
        const tabContent: Equicord.UiNode = currentTab === "info"
            ? {
                type: "scroll",
                id: "si-info-scroll",
                height: 340,
                gap: 12,
                paddingY: 6,
                children: [
                    ...(guild.description
                        ? [{ type: "text", text: String(guild.description), size: 13, color: "muted" } as Equicord.UiNode]
                        : []),
                    {
                        type: "row",
                        align: "center",
                        gap: 10,
                        padding: 10,
                        radius: 8,
                        background: "surface",
                        border: true,
                        children: [
                            { type: "avatar", userId: ownerId, name: ownerName, size: 36 },
                            {
                                type: "stack",
                                gap: 2,
                                flexGrow: 1,
                                children: [
                                    { type: "text", text: "Server Owner", size: 12, weight: 600, color: "muted" },
                                    { type: "text", text: ownerId ? `${ownerName} (${ownerId})` : ownerName, size: 14, weight: 600, color: "text" },
                                ],
                            },
                        ],
                    },
                    {
                        type: "row",
                        gap: 16,
                        children: [
                            statField("Created At", createdAt ? safeFormatDateTime(createdAt) : "-"),
                            statField("Joined At", joinedAt && !Number.isNaN(joinedAt.getTime()) ? safeFormatDateTime(joinedAt) : "-"),
                        ],
                    },
                    {
                        type: "row",
                        gap: 16,
                        children: [
                            statField("Vanity Link", vanity ? `discord.gg/${vanity}` : "-"),
                            statField("Preferred Locale", String(locale)),
                        ],
                    },
                    {
                        type: "row",
                        gap: 16,
                        children: [
                            statField("Verification Level", String(verificationLevel)),
                            statField("Server Boosts", `${boostCount} (Level ${boostTier})`),
                        ],
                    },
                    {
                        type: "row",
                        gap: 16,
                        children: [
                            statField("Channels", String(channels.length)),
                            statField("Roles", String(Math.max(0, roles.length - 1))),
                        ],
                    },
                ],
            }
            : currentTab === "friends"
                ? renderLoaded(relationshipsState, () => renderUserList(friendsList, "No friends in this server."))
                : currentTab === "mutual"
                    ? renderLoaded(mutualState, () => renderUserList(
                        mutualMembers.map(m => ({ ...m.user, _mutualCount: m.count })),
                        "No cached mutual members in this server.",
                        u => `${u._mutualCount} mutual servers`,
                    ))
                    : currentTab === "blocked"
                        ? renderLoaded(relationshipsState, () => renderUserList(blockedList, "No blocked users in this server."))
                        : renderLoaded(membersState, () => renderUserList(ignoredList, "No ignored users in this server."));

        return {
            type: "stack",
            gap: 12,
            children: [
                {
                    type: "tabs",
                    active: currentTab,
                    action: "tab",
                    items: [
                        { id: "info", label: "Server Info" },
                        { id: "friends", label: tabLabel("Friends", relationshipsState, friendsList.length) },
                        { id: "mutual", label: tabLabel("Mutual Users", mutualState, mutualMembers.length) },
                        { id: "blocked", label: tabLabel("Blocked Users", relationshipsState, blockedList.length) },
                        { id: "ignored", label: tabLabel("Ignored Users", membersState, ignoredList.length) },
                    ],
                },
                tabContent,
            ],
        };
    };

    let modal: Equicord.CustomModalHandle | null = null;
    const redraw = () => modal?.update({ body: buildBody() });
    const memberArgs = guildArgs(guildId);

    const loadMembers = async () => {
        try {
            const rows = await sql(MEMBERS_SQL, memberArgs);
            for (const id of parseMembers(rows)) memberIds.add(id);
            ignoredList = sortUsers(
                getIgnoredRelationships()
                    .filter(rel => memberIds.has(String(rel.id)))
                    .map(rel => UserStore.getUser(String(rel.id)) ?? rel.user ?? rel),
            );
            membersState = "ready";
        } catch {
            membersState = "error";
        }
        redraw();
    };

    const loadRelationships = async () => {
        try {
            const rows = await sql(RELATIONSHIPS_SQL, memberArgs);
            const entries = parseRelationships(rows);
            friendsList = sortUsers(entries.filter(entry => entry.type === 1).map(entry => resolveUser(entry.id, entry.user)));
            blockedList = sortUsers(entries.filter(entry => entry.type === 2).map(entry => resolveUser(entry.id, entry.user)));
            relationshipsState = "ready";
        } catch {
            relationshipsState = "error";
        }
        redraw();
    };

    const loadMutual = async () => {
        try {
            const rows = await sql(MUTUAL_SQL, mutualArgs(guildId, meId));
            mutualMembers = parseMutual(rows)
                .map(entry => ({ user: resolveUser(entry.id, entry.user), count: entry.count }))
                .sort((a, b) => b.count - a.count);
            mutualState = "ready";
        } catch {
            mutualState = "error";
        }
        redraw();
    };

    modal = openModal({
        title: String(guild.name || guildId),
        size: "lg",
        body: buildBody(),
        onAction(action) {
            if (action.startsWith("tab:")) {
                const next = action.slice(4) as TabId;
                if (next !== currentTab) {
                    currentTab = next;
                    modal?.update({ body: buildBody() });
                }
            }
        },
        onClose() {
            modal = null;
        },
    });

    const loadOwner = async () => {
        const id = ownerId;
        if (!id || owner || !/^\d+$/.test(id)) return;
        const ownerRes = await RestAPI.get({ url: `/users/${id}/profile` }).catch(() => undefined);
        if (ownerId !== id) return;
        owner = ownerRes?.body?.user ?? ownerRes?.body;
        if (owner) modal?.update({ body: buildBody() });
    };

    const refreshGuild = async () => {
        if (!cachedGuild) return;
        const result = await RestAPI.get({ url: `/guilds/${guildId}`, query: { with_counts: true } }).catch(() => undefined);
        if (!modal || !result?.body) return;
        guild = result.body;
        const nextOwnerId = guild.owner_id ? String(guild.owner_id) : "";
        if (nextOwnerId !== ownerId) {
            ownerId = nextOwnerId;
            owner = ownerId ? UserStore.getUser(ownerId) : undefined;
            void loadOwner();
        }
        modal?.update({ title: String(guild.name || guildId), body: buildBody() });
    };

    void loadMembers();
    void loadRelationships();
    void loadMutual();
    void refreshGuild();
    void loadOwner();
}

definePlugin({
    name: "ServerInfo",
    description: "Allows you to view info about a server",
    tags: ["Servers", "Utility"],
    authors: [Devs.Ven, Devs.Nuckyz, EquicordDevs.Z1xus],
    isVencord: true,
    isModified: true,
    settings,

    start() {
        const openForEvent = async (event: Equicord.UiClickEvent) => {
            const guildId = event.guildId
                || (event.channelId && ChannelStore.getChannel(event.channelId)?.guild_id)
                || "";
            if (!guildId) {
                showAlert("Server Info", "No server selected.");
                return;
            }
            await openGuildInfoModal(guildId);
        };
        for (const navId of ["guild-context", "guild-header-popout"] as const) {
            cleanups.push(
                addContextMenuItem(navId, {
                    id: "vc-server-info",
                    label: "Server Info",
                    after: ["Privacy Settings", "Edit Server Profile", "Notification Settings"],
                    onClick: openForEvent,
                }),
            );
        }
    },

    stop() {
        while (cleanups.length) cleanups.pop()?.();
        ignoredUserIds.clear();
    },

    gateway: {
        READY(data: { relationships?: Record<string, any>[]; }) {
            ignoredUserIds.clear();
            if (Array.isArray(data?.relationships)) {
                for (const rel of data.relationships) syncRelationship(rel);
            }
        },
        RELATIONSHIP_ADD(rel: Record<string, any>) {
            syncRelationship(rel);
        },
        RELATIONSHIP_UPDATE(rel: Record<string, any>) {
            syncRelationship(rel);
        },
        RELATIONSHIP_REMOVE(rel: { id?: string; }) {
            if (rel?.id) ignoredUserIds.delete(String(rel.id));
        },
    },
});
