import { findGroupChildrenByChildId, NavContextMenuPatchCallback } from "@api/ContextMenu";
import { addProfileSection } from "@api/ProfileSections";
import { RestAPI } from "@api/RestAPI";
import { definePluginSettings } from "@api/Settings";
import { ChannelStore, GuildStore, UserStore } from "@api/Stores";
import { Devs } from "@utils/constants";
import { openModal, showAlert } from "@utils/modal";
import definePlugin, { OptionType } from "@utils/types";

const PermissionsSortOrder = {
    HighestRole: 0,
    LowestRole: 1,
} as const;

interface PermissionSpec {
    key: string;
    title: string;
    description: string;
}

// Discord Bitwise Permission Flags with Discord's exact human-readable titles and descriptions.
const PERMISSION_SPECS: Record<number, PermissionSpec> = {
    0: { key: "CREATE_INSTANT_INVITE", title: "Create Invite", description: "Allows members to invite new people to this server." },
    1: { key: "KICK_MEMBERS", title: "Kick, Approve, and Reject Members", description: "Allows members to remove other members from this server." },
    2: { key: "BAN_MEMBERS", title: "Ban Members", description: "Allows members to permanently ban and delete the message history of other members from this server." },
    3: { key: "ADMINISTRATOR", title: "Administrator", description: "Members with this permission will have every permission and will also bypass all channel specific permissions or restrictions." },
    4: { key: "MANAGE_CHANNELS", title: "Manage Channels", description: "Allows members to create, edit, or delete channels." },
    5: { key: "MANAGE_GUILD", title: "Manage Server", description: "Allows members to change this server's name, switch regions, view all invites, add apps to this server and create and update AutoMod rules." },
    6: { key: "ADD_REACTIONS", title: "Add Reactions", description: "Allows members to add new emoji reactions to a message." },
    7: { key: "VIEW_AUDIT_LOG", title: "View Audit Log", description: "Allows members to view a record of who made which changes in this server." },
    8: { key: "PRIORITY_SPEAKER", title: "Priority Speaker", description: "Allows members to be more easily heard in voice channels." },
    9: { key: "STREAM", title: "Video", description: "Allows members to share their video, screen share, or stream a game in this server." },
    10: { key: "VIEW_CHANNEL", title: "View Channels", description: "Allows members to view channels by default (excluding private channels)." },
    11: { key: "SEND_MESSAGES", title: "Send Messages and Create Posts", description: "Allows members to send messages in text channels and create posts in forum channels." },
    12: { key: "SEND_TTS_MESSAGES", title: "Send Text-to-Speech Messages", description: "Allows members to send text-to-speech messages by starting a message with /tts." },
    13: { key: "MANAGE_MESSAGES", title: "Manage Messages", description: "Allows members to delete messages by other members or pin any message." },
    14: { key: "EMBED_LINKS", title: "Embed Links", description: "Allows links that members share to show embedded content in text channels." },
    15: { key: "ATTACH_FILES", title: "Attach Files", description: "Allows members to upload files or media in text channels." },
    16: { key: "READ_MESSAGE_HISTORY", title: "Read Message History", description: "Allows members to read previous messages sent in channels." },
    17: { key: "MENTION_EVERYONE", title: "Mention @everyone, @here, and All Roles", description: "Allows members to use @everyone (everyone in the server) or @here (only online members in that channel)." },
    18: { key: "USE_EXTERNAL_EMOJIS", title: "Use External Emoji", description: "Allows members to use emoji from other servers, if they're a Discord Nitro member." },
    19: { key: "VIEW_GUILD_INSIGHTS", title: "View Server Insights", description: "Allows members to view Server Insights, which shows data on community growth, engagement, and more." },
    20: { key: "CONNECT", title: "Connect", description: "Allows members to join voice channels and hear others." },
    21: { key: "SPEAK", title: "Speak", description: "Allows members to talk in voice channels." },
    22: { key: "MUTE_MEMBERS", title: "Mute Members", description: "Allows members to mute other members in voice channels for everyone." },
    23: { key: "DEAFEN_MEMBERS", title: "Deafen Members", description: "Allows members to deafen other members in voice channels, which means they won't be able to speak or hear others." },
    24: { key: "MOVE_MEMBERS", title: "Move Members", description: "Allows members to disconnect or move other members between voice channels that the member with this permission has access to." },
    25: { key: "USE_VAD", title: "Use Voice Activity", description: "Allows members to speak in voice channels by simply talking." },
    26: { key: "CHANGE_NICKNAME", title: "Change Nickname", description: "Allows members to change their own nickname, a custom name for just this server." },
    27: { key: "MANAGE_NICKNAMES", title: "Manage Nicknames", description: "Allows members to change the nicknames of other members." },
    28: { key: "MANAGE_ROLES", title: "Manage Roles", description: "Allows members to create new roles and edit or delete roles lower than their highest role." },
    29: { key: "MANAGE_WEBHOOKS", title: "Manage Webhooks", description: "Allows members to create, edit, or delete webhooks, which can post messages from other apps or sites into this server." },
    30: { key: "MANAGE_GUILD_EXPRESSIONS", title: "Manage Expressions", description: "Allows members to edit or remove custom emoji, stickers, and sounds in this server." },
    31: { key: "USE_APPLICATION_COMMANDS", title: "Use Application Commands", description: "Allows members to use commands from applications, including slash commands and context menu commands." },
    32: { key: "REQUEST_TO_SPEAK", title: "Request to Speak", description: "Allows requesting to speak in Stage channels." },
    33: { key: "MANAGE_EVENTS", title: "Manage Events", description: "Allows members to edit and cancel events." },
    34: { key: "MANAGE_THREADS", title: "Manage Threads and Posts", description: "Allows members to rename, delete, close, and turn on slow mode for threads and posts." },
    35: { key: "CREATE_PUBLIC_THREADS", title: "Create Public Threads", description: "Allows members to create threads that everyone in a channel can view." },
    36: { key: "CREATE_PRIVATE_THREADS", title: "Create Private Threads", description: "Allows members to create invite-only threads." },
    37: { key: "USE_EXTERNAL_STICKERS", title: "Use External Stickers", description: "Allows members to use stickers from other servers, if they're a Discord Nitro member." },
    38: { key: "SEND_MESSAGES_IN_THREADS", title: "Send Messages in Threads and Posts", description: "Allows members to send messages in threads and in posts on forum channels." },
    39: { key: "USE_EMBEDDED_ACTIVITIES", title: "Use Activities", description: "Allows members to use Activities in this server." },
    40: { key: "MODERATE_MEMBERS", title: "Timeout Members", description: "When you put a user in timeout they will not be able to send messages in chat, reply within threads, react to messages, or speak in voice or Stage channels." },
    41: { key: "VIEW_CREATOR_MONETIZATION_ANALYTICS", title: "View Creator Monetization Insights", description: "Allows members to view role subscription insights." },
    42: { key: "USE_SOUNDBOARD", title: "Use Soundboard", description: "Allows members to send sounds from server soundboard." },
    43: { key: "CREATE_GUILD_EXPRESSIONS", title: "Create Expressions", description: "Allows members to add custom emoji, stickers, and sounds in this server." },
    44: { key: "CREATE_EVENTS", title: "Create Events", description: "Allows members to create events." },
    45: { key: "USE_EXTERNAL_SOUNDS", title: "Use External Sounds", description: "Allows members to use sounds from other servers, if they're a Discord Nitro member." },
    46: { key: "SEND_VOICE_MESSAGES", title: "Send Voice Messages", description: "Allows members to send voice messages." },
    48: { key: "SET_VOICE_CHANNEL_STATUS", title: "Set Voice Channel Status", description: "Allows members to create and edit voice channel statuses." },
    49: { key: "SEND_POLLS", title: "Create Polls", description: "Allows members to create polls." },
    50: { key: "USE_EXTERNAL_APPS", title: "Use External Apps", description: "Allows apps that members have added to their accounts to post public responses in this server." },
    51: { key: "PIN_MESSAGES", title: "Pin Messages", description: "Allows members to pin or unpin any message." },
    52: { key: "BYPASS_SLOWMODE", title: "Bypass Slowmode", description: "Allows members to send messages without being affected by slowmode." },
};

const PERMISSION_BITS = Object.keys(PERMISSION_SPECS).map(k => Number(k));

const ALL_PERMISSIONS = PERMISSION_BITS.reduce((mask, bit) => mask | (1n << BigInt(bit)), 0n);

interface Role {
    id: string;
    name: string;
    position: number;
    permissions: string;
    color?: number;
    unicode_emoji?: string | null;
}

interface Overwrite {
    id: string;
    type: number;
    allow: string;
    deny: string;
}

interface PermissionEntry {
    kind: "role" | "member" | "owner";
    id?: string;
    name: string;
    colorHex: string;
    unicodeEmoji?: string;
    permissions?: bigint;
    overwriteAllow?: bigint;
    overwriteDeny?: bigint;
}

function bits(value: unknown): bigint {
    return /^\d+$/.test(String(value)) ? BigInt(String(value)) : 0n;
}

function roleColorHex(color?: number): string {
    if (typeof color === "number" && color > 0) {
        return `#${color.toString(16).padStart(6, "0")}`;
    }
    return "#99aab5";
}

function truncate(text: string, max: number): string {
    return text.length > max ? `${text.slice(0, max - 1)}…` : text;
}

const settings = definePluginSettings({
    permissionsSortOrder: {
        description: "The sort method used for defining which role grants an user a certain permission",
        type: OptionType.SELECT,
        options: [
            { label: "Highest Role", value: PermissionsSortOrder.HighestRole, default: true },
            { label: "Lowest Role", value: PermissionsSortOrder.LowestRole },
        ],
    },
});

const cleanups: (() => void)[] = [];

function sortRoles(roles: Role[]): Role[] {
    const lowestFirst = Number(settings.store.permissionsSortOrder) === PermissionsSortOrder.LowestRole;
    return [...roles].sort((left, right) =>
        lowestFirst ? left.position - right.position : right.position - left.position,
    );
}

function sortPermissionOverwrites(overwrites: Overwrite[], roles: Role[]): Overwrite[] {
    const positions = new Map(roles.map(role => [role.id, role.position]));
    return [...overwrites].sort((a, b) => {
        if (a.type !== b.type) return a.type - b.type;
        if (a.type === 0 && b.type === 0) {
            return (positions.get(b.id) ?? -Infinity) - (positions.get(a.id) ?? -Infinity);
        }
        return 0;
    });
}

function openRolesAndUsersPermissionsModal(entries: PermissionEntry[], header: string): void {
    let selectedIndex = 0;

    const buildBody = (): Equicord.UiNode => {
        const selected = entries[selectedIndex];
        if (!selected) {
            return {
                type: "stack",
                align: "center",
                paddingY: 48,
                children: [
                    { type: "text", text: "No permissions to display!", size: 16, weight: 500, color: "muted" },
                ],
            };
        }

        const sidebarItems: Equicord.UiNode[] = entries.map((entry, idx) => {
            const isActive = idx === selectedIndex;
            const rowChildren: Equicord.UiNode[] = [];
            if (entry.kind === "role" || entry.kind === "owner") {
                rowChildren.push({ type: "dot", color: entry.colorHex, size: 12 });
                if (entry.unicodeEmoji) {
                    rowChildren.push({ type: "text", text: entry.unicodeEmoji, size: 14 });
                }
            } else {
                rowChildren.push({ type: "avatar", userId: entry.id, name: entry.name, size: 20 });
            }
            rowChildren.push({
                type: "text",
                text: entry.kind === "owner" ? "@owner" : truncate(entry.name, 20),
                size: 14,
                weight: isActive ? 600 : 400,
                color: "text",
                flexGrow: entry.kind === "owner" ? 0 : 1,
            });
            if (entry.kind === "owner") rowChildren.push({ type: "icon", icon: "icons/Crown.svg", size: 18 });
            return {
                type: "row",
                align: "center",
                gap: 8,
                paddingX: 10,
                paddingY: 7,
                radius: 6,
                active: isActive,
                hover: true,
                action: `select:${idx}`,
                children: rowChildren,
            };
        });

        const permRows: Equicord.UiNode[] = [];
        for (const bitIdx of PERMISSION_BITS) {
            const bit = 1n << BigInt(bitIdx);
            const spec = PERMISSION_SPECS[bitIdx];
            if (!spec) continue;
            let state: "allowed" | "denied" | "default" = "default";
            if (selected.permissions !== undefined) {
                state = (selected.permissions & bit) === bit ? "allowed" : "denied";
            } else {
                if (selected.overwriteAllow !== undefined && (selected.overwriteAllow & bit) === bit) {
                    state = "allowed";
                } else if (selected.overwriteDeny !== undefined && (selected.overwriteDeny & bit) === bit) {
                    state = "denied";
                }
            }
            if (state === "default") continue;

            permRows.push({
                type: "row",
                align: "center",
                gap: 12,
                paddingY: 11,
                borderBottom: true,
                children: [
                    { type: "perm_icon", state },
                    { type: "text", text: spec.title, size: 14, color: "text", flexGrow: 1 },
                    { type: "info_icon", id: `perm-${bitIdx}`, tooltip: spec.description },
                ],
            });
        }

        return {
            type: "row",
            align: "stretch",
            gap: 0,
            height: 480,
            children: [
                {
                    type: "scroll",
                    id: "pv-sidebar",
                    width: 215,
                    height: 480,
                    gap: 2,
                    paddingY: 4,
                    paddingX: 4,
                    children: sidebarItems,
                },
                { type: "divider", vertical: true, height: 480 },
                {
                    type: "scroll",
                    id: "pv-perms",
                    flexGrow: 1,
                    height: 480,
                    gap: 0,
                    paddingX: 16,
                    children: permRows,
                },
            ],
        };
    };

    const modal = openModal({
        title: `${header} Permissions`,
        size: "xl",
        body: buildBody(),
        onAction(action) {
            if (action.startsWith("select:")) {
                const idx = Number(action.slice(7));
                if (Number.isInteger(idx) && idx >= 0 && idx < entries.length && idx !== selectedIndex) {
                    selectedIndex = idx;
                    modal.update({ body: buildBody() });
                }
            }
        },
    });
}

function openUserPermissionsModal(memberRoles: Role[], isOwner: boolean, entries: PermissionEntry[], header: string): void {
    const buildBody = (): Equicord.UiNode => {
        const highestFirst = Number(settings.store.permissionsSortOrder) === PermissionsSortOrder.HighestRole;
        const userRoles = sortRoles(memberRoles);
        const granted: { title: string; roleName: string; colorHex: string; position: number; }[] = [];
        if (isOwner) granted.push({ title: "Server Owner", roleName: "Owner", colorHex: "#99aab5", position: Infinity });
        for (const bitIdx of PERMISSION_BITS) {
            const bit = 1n << BigInt(bitIdx);
            const role = userRoles.find(r => (bits(r.permissions) & bit) === bit);
            if (role) granted.push({ title: PERMISSION_SPECS[bitIdx].title, roleName: role.name, colorHex: roleColorHex(role.color), position: role.position });
        }
        granted.sort((a, b) => b.position - a.position);

        return {
            type: "stack",
            gap: 12,
            children: [
                {
                    type: "row",
                    justify: "end",
                    gap: 8,
                    children: [
                        { type: "button", id: "pv-sort", label: "", tooltip: `Sorting by ${highestFirst ? "Highest Role" : "Lowest Role"}`, icon: highestFirst ? "icons/ArrowSmallUp.svg" : "icons/ArrowSmallDown.svg", variant: "secondary", size: "small", action: "sort" },
                        { type: "button", id: "pv-details", label: "", tooltip: "Role Details", icon: "icons/MoreHorizontal.svg", variant: "secondary", size: "small", action: "details" },
                    ],
                },
                {
                    type: "row",
                    wrap: true,
                    gap: 4,
                    children: granted.map(({ title, roleName, colorHex }) => ({
                        type: "row",
                        align: "center",
                        gap: 4,
                        paddingX: 6,
                        paddingY: 2,
                        radius: 4,
                        border: true,
                        children: [
                            { type: "dot", color: colorHex, size: 12 },
                            { type: "text", text: title, size: 12, weight: 500, color: "text" },
                            { type: "info_icon", tooltip: `Granted By ${roleName}` },
                        ],
                    })),
                },
            ],
        };
    };

    const modal = openModal({
        title: "Permissions",
        size: "md",
        body: buildBody(),
        onAction(action) {
            if (action === "sort") {
                settings.store.permissionsSortOrder = Number(settings.store.permissionsSortOrder) === PermissionsSortOrder.HighestRole
                    ? PermissionsSortOrder.LowestRole
                    : PermissionsSortOrder.HighestRole;
                modal.update({ body: buildBody() });
            } else if (action === "details") {
                modal.close();
                openRolesAndUsersPermissionsModal(entries, header);
            }
        },
    });
}

async function showPermissions(event: Equicord.UiClickEvent, scope: "guild" | "channel" | "user" | "profile") {
    const channel = event.channelId
        ? ChannelStore.getChannel(event.channelId) ?? await RestAPI.get(`/channels/${event.channelId}`).then(res => res.body).catch(() => undefined)
        : undefined;
    const guildId = event.guildId || channel?.guild_id;
    if (!guildId) {
        showAlert("Permissions Viewer", "Select a server, server channel, or server member.");
        return;
    }

    const cachedGuild = GuildStore.getGuild(guildId);
    const guild = cachedGuild?.roles?.length
        ? cachedGuild
        : await RestAPI.get(`/guilds/${guildId}`).then(res => res.body).catch(() => cachedGuild);
    const roles: Role[] = Array.isArray(guild?.roles) ? [...guild.roles].sort((a: Role, b: Role) => b.position - a.position) : [];
    const isThread = channel?.type === 10 || channel?.type === 11 || channel?.type === 12;
    const permissionChannel = isThread && channel?.parent_id
        ? ChannelStore.getChannel(channel.parent_id)
            ?? await RestAPI.get(`/channels/${channel.parent_id}`).then(res => res.body).catch(() => undefined)
        : channel;
    const overwrites: Overwrite[] = Array.isArray(permissionChannel?.permission_overwrites)
        ? sortPermissionOverwrites(permissionChannel.permission_overwrites, roles)
        : [];

    if (scope === "channel") {
        const entries: PermissionEntry[] = overwrites.map(item => {
            if (item.type === 0) {
                const role = roles.find(r => r.id === item.id);
                return {
                    kind: "role",
                    id: item.id,
                    name: role?.name ?? "Unknown Role",
                    colorHex: roleColorHex(role?.color),
                    unicodeEmoji: role?.unicode_emoji || undefined,
                    overwriteAllow: bits(item.allow),
                    overwriteDeny: bits(item.deny),
                };
            }
            const cachedMember = guild?.members?.find((m: any) => m?.user?.id === item.id || m?.user_id === item.id);
            const u = UserStore.getUser(item.id) ?? cachedMember?.user;
            const label = u?.username
                ?? cachedMember?.nick
                ?? "Unknown User";
            return {
                kind: "member",
                id: item.id,
                name: label,
                colorHex: "#99aab5",
                overwriteAllow: bits(item.allow),
                overwriteDeny: bits(item.deny),
            };
        });
        openRolesAndUsersPermissionsModal(entries, channel?.name || event.channelId || guildId);
        return;
    }

    if (scope === "user" || scope === "profile") {
        const userId = event.userId;
        if (!userId) return;
        const cachedMember = guild?.members?.find((member: any) => member?.user?.id === userId || member?.user_id === userId);
        let member = cachedMember;
        if (!member) {
            const profile = await RestAPI.get({
                url: `/users/${userId}/profile`,
                query: { guild_id: guildId },
            }).then(res => res.body).catch(() => undefined);
            if (profile?.guild_member) {
                member = {
                    ...profile.guild_member,
                    user: profile.guild_member.user ?? profile.user,
                };
            }
        }
        const isOwner = guild?.owner_id === userId;
        if (!member && !isOwner) {
            showAlert("Permissions Viewer", "Could not load this server member.");
            return;
        }
        const assigned = new Set<string>(member?.roles ?? []);
        const memberRoles = roles.filter(role => role.id === guildId || assigned.has(role.id));
        const user = UserStore.getUser(userId) ?? member?.user;
        const header = member?.nick || user?.username || userId;
        const entries: PermissionEntry[] = memberRoles.map(role => ({
            kind: "role",
            id: role.id,
            name: role.name,
            colorHex: roleColorHex(role.color),
            unicodeEmoji: role.unicode_emoji || undefined,
            permissions: bits(role.permissions),
        }));
        if (isOwner) {
            entries.push({
                kind: "owner",
                name: "@owner",
                colorHex: "#99aab5",
                permissions: ALL_PERMISSIONS,
            });
        }
        if (scope === "profile") openUserPermissionsModal(memberRoles, isOwner, entries, header);
        else openRolesAndUsersPermissionsModal(entries, header);
        return;
    }

    const entries: PermissionEntry[] = roles.map(role => ({
        kind: "role",
        id: role.id,
        name: role.name,
        colorHex: roleColorHex(role.color),
        unicodeEmoji: role.unicode_emoji || undefined,
        permissions: bits(role.permissions),
    }));
    openRolesAndUsersPermissionsModal(entries, guild?.name || guildId);
}

function makeContextMenuPatch(childId: string | string[], scope: "guild" | "channel" | "user"): NavContextMenuPatchCallback {
    return (children, context) => {
        const { channelId, guildId, userId } = context;
        if (scope === "guild" && !guildId) return;
        if (scope === "user" && (!userId || !guildId)) return;
        if (scope === "channel" && (!channelId || !guildId && ChannelStore.getChannel(channelId))) return;
        const item = {
            id: "perm-viewer-permissions",
            label: "View Permissions",
            onClick: (event: Equicord.UiClickEvent) => void showPermissions({ ...event, ...context }, scope),
        };
        const group = findGroupChildrenByChildId(childId, children);
        if (group) group.push(item);
        else children.splice(-1, 0, [item]);
    };
}

const guildContextMenuPatch = makeContextMenuPatch("privacy", "guild");

definePlugin({
    name: "PermissionsViewer",
    description: "View the permissions a user or channel has, and the roles of a server",
    tags: ["Servers", "Roles", "Utility"],
    authors: [Devs.Nuckyz, Devs.Ven],
    isVencord: true,
    settings,

    contextMenus: {
        "user-context": makeContextMenuPatch("roles", "user"),
        "channel-context": makeContextMenuPatch(["mute-channel", "unmute-channel"], "channel"),
        "guild-context": guildContextMenuPatch,
        "guild-header-popout": guildContextMenuPatch,
    },

    start() {
        cleanups.push(
            addProfileSection("vc-profile-view-perms", {
                location: "roles",
                iconOnly: true,
                icon: "icons/Shield.svg",
                label: "View Permissions",
                tooltip: "View Permissions",
                onClick: event => void showPermissions(event, "profile"),
            }),
        );
    },

    stop() {
        while (cleanups.length) cleanups.pop()?.();
    },
});
