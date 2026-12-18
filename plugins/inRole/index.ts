import { addContextMenuItem } from "@api/ContextMenu";
import { ChannelStore, GuildStore } from "@api/Stores";
import { registerStyle } from "@api/Styles";
import { copyToClipboard } from "@utils/clipboard";
import { Devs } from "@utils/constants";
import { openModal } from "@utils/modal";
import { showToast } from "@utils/native";
import definePlugin from "@utils/types";
import { getContextMessage } from "../viewRaw/messageContext";

const INROLE_CSS = `.vc-inrole-member-list {
    max-height: 400px;
    margin-top: 10px;
    margin-bottom: 13px;
    overflow-x: hidden;
}
.vc-inrole-modal-member {
    margin: 11px 0;
}
.vc-inrole-header {
    padding-top: 15px;
}
.vc-inrole-close {
    margin-left: auto;
}`;

const channelToGuild = new Map<string, string>();
const guildRoles = new Map<string, Map<string, string>>(); // guildId -> (roleId -> roleName)
const guildMembers = new Map<string, Map<string, { name: string; roles: string[]; }>>();
const cleanups: Array<() => void> = [];

function recordMember(guildId: string, m: Record<string, any>): void {
    if (typeof m?.user?.id !== "string") return;
    let map = guildMembers.get(guildId);
    if (!map) {
        map = new Map();
        guildMembers.set(guildId, map);
    }
    map.set(m.user.id, {
        name: m.nick || m.user.global_name || m.user.username || m.user.id,
        roles: Array.isArray(m.roles) ? m.roles.map(String) : [],
    });
}

function recordGuild(g: Record<string, any>): void {
    if (typeof g?.id !== "string") return;
    if (Array.isArray(g.channels)) {
        for (const ch of g.channels) {
            if (typeof ch?.id === "string") channelToGuild.set(ch.id, g.id);
        }
    }
    if (Array.isArray(g.roles)) {
        let map = guildRoles.get(g.id);
        if (!map) {
            map = new Map();
            guildRoles.set(g.id, map);
        }
        for (const r of g.roles) {
            if (typeof r?.id === "string" && typeof r?.name === "string") map.set(r.id, r.name);
        }
    }
    if (Array.isArray(g.members)) {
        for (const m of g.members) recordMember(g.id, m);
    }
}

function hydrateFromStores(): void {
    for (const g of GuildStore.getGuilds()) recordGuild(g);
    for (const ch of ChannelStore.getChannels()) {
        if (typeof ch?.id === "string" && typeof ch?.guild_id === "string") {
            channelToGuild.set(ch.id, ch.guild_id);
        }
    }
}

function resolveGuildId(channelId?: string, explicitGuildId?: string): string | undefined {
    if (explicitGuildId) return explicitGuildId;
    if (!channelId) return undefined;
    const fromMap = channelToGuild.get(channelId);
    if (fromMap) return fromMap;
    const ch = ChannelStore.getChannel(channelId);
    if (typeof ch?.guild_id === "string") {
        channelToGuild.set(channelId, ch.guild_id);
        return ch.guild_id;
    }
    return undefined;
}

function getRolesMap(guildId: string): Map<string, string> {
    let roles = guildRoles.get(guildId);
    if (!roles) {
        const g = GuildStore.getGuild(guildId);
        if (g) recordGuild(g);
        roles = guildRoles.get(guildId);
    }
    return roles ?? new Map<string, string>();
}

function getMembersInRole(guildId: string, roleId: string): Array<{ id: string; name: string }> {
    let members = guildMembers.get(guildId);
    if (!members) {
        const g = GuildStore.getGuild(guildId);
        if (g) recordGuild(g);
        members = guildMembers.get(guildId);
    }
    if (!members) return [];
    const found: Array<{ id: string; name: string }> = [];
    for (const [uid, member] of members.entries()) {
        if (roleId === guildId || member.roles.includes(roleId)) {
            found.push({ id: uid, name: member.name });
        }
    }
    return found;
}

function showRoleMembers(guildId: string, roleId: string, useModal: boolean): void {
    const roles = getRolesMap(guildId);
    const roleName = roles.get(roleId) ?? roleId;
    const found = getMembersInRole(guildId, roleId);

    if (useModal) {
        const listChildren: Equicord.UiNode[] = found.length > 0
            ? found.map(m => ({
                type: "row",
                align: "center",
                gap: 10,
                paddingX: 10,
                paddingY: 6,
                radius: 6,
                hover: true,
                action: `copy:${m.id}`,
                children: [
                    { type: "avatar", userId: m.id, name: m.name, size: 32 },
                    {
                        type: "stack",
                        gap: 1,
                        flexGrow: 1,
                        children: [
                            { type: "text", text: m.name, size: 14, weight: 600, color: "text" },
                            { type: "text", text: m.id, size: 12, color: "muted" },
                        ],
                    },
                ],
            }))
            : [{
                type: "stack",
                align: "center",
                paddingY: 32,
                children: [{
                    type: "text",
                    text: "Looks like no online cached members with that role were found. Try scrolling down on your member list to cache more users!",
                    size: 14,
                    color: "muted",
                }],
            }];

        openModal({
            title: `Members of @${roleName} (${found.length})`,
            size: "md",
            body: {
                type: "scroll",
                id: "inrole-members",
                maxHeight: 400,
                gap: 4,
                paddingY: 4,
                children: listChildren,
            },
            onAction(action) {
                if (action.startsWith("copy:")) {
                    const uid = action.slice(5);
                    copyToClipboard?.(uid);
                    showToast?.(`Copied user ID ${uid}`, "success");
                }
            },
        });
        return;
    }

    const preview = found.length > 0
        ? found.slice(0, 12).map(m => m.name).join(", ") + (found.length > 12 ? ` (+${found.length - 12} more)` : "")
        : "none cached";
    showToast?.(`Members in @${roleName} (${found.length}): ${preview}`);
}

function openRolePickerModal(guildId: string): void {
    const roles = Array.from(getRolesMap(guildId).entries());
    if (roles.length === 0) {
        showToast?.("InRole: no cached roles found for this server.", "warning");
        return;
    }
    const roleRows: Equicord.UiNode[] = roles.map(([roleId, roleName]) => ({
        type: "row",
        align: "center",
        justify: "between",
        gap: 8,
        paddingX: 10,
        paddingY: 6,
        radius: 6,
        hover: true,
        action: `role:${roleId}`,
        children: [
            { type: "text", text: `@${roleName}`, size: 14, weight: 600, color: "text" },
            { type: "text", text: roleId, size: 12, color: "muted" },
        ],
    }));
    const modal = openModal({
        title: `Select a Role (${roles.length})`,
        size: "md",
        body: {
            type: "scroll",
            id: "inrole-role-picker",
            maxHeight: 400,
            gap: 4,
            paddingY: 4,
            children: roleRows,
        },
        onAction(action) {
            if (!action.startsWith("role:")) return;
            const roleId = action.slice(5);
            modal.close();
            showRoleMembers(guildId, roleId, true);
        },
    });
}

definePlugin({
    name: "InRole",
    description: "Know who is in a role with the role context menu or /inrole command (read plugin info!)",
    authors: [Devs.nin0dev],
    tags: ["Commands", "Roles"],

    start() {
        hydrateFromStores();
        cleanups.push(
            registerStyle("vc-inrole", INROLE_CSS),
            addContextMenuItem("dev-context", {
                id: "vc-view-inrole",
                label: "View Members in Role",
                icon: "icons/CircleInformation.svg",
                onClick(event) {
                    const guildId = resolveGuildId(event.channelId, event.guildId);
                    if (!guildId) {
                        showToast?.("InRole: select a role inside a server.", "warning");
                        return;
                    }
                    const rawRoleId = typeof event.value === "string" ? event.value.trim() : "";
                    if (/^\d{17,20}$/.test(rawRoleId)) {
                        showRoleMembers(guildId, rawRoleId, true);
                        return;
                    }
                    openRolePickerModal(guildId);
                },
            }),
            addContextMenuItem("message", {
                id: "vc-view-inrole",
                label: "View Members in Role",
                icon: "icons/CircleInformation.svg",
                async onClick(event) {
                    const guildId = resolveGuildId(event.channelId, event.guildId);
                    if (!guildId) {
                        showToast?.("InRole: only works inside a server channel.", "warning");
                        return;
                    }
                    const msg = await getContextMessage(event);
                    const content = typeof msg?.content === "string" ? msg.content : "";
                    const roleMatches = Array.from(content.matchAll(/<@&(\d+)>/g));
                    if (!roleMatches.length) {
                        showToast?.("InRole: this message does not mention a role.", "info");
                        return;
                    }
                    const roles = getRolesMap(guildId);
                    const matchedRoleId = roleMatches.map(m => m[1]).find(id => roles.has(id)) ?? roleMatches[0][1];
                    showRoleMembers(guildId, matchedRoleId, true);
                },
            }),
        );
    },

    stop() {
        for (const off of cleanups.splice(0)) off();
        channelToGuild.clear();
        guildRoles.clear();
        guildMembers.clear();
    },

    gateway: {
        READY(data: { guilds?: Record<string, any>[]; }) {
            if (Array.isArray(data?.guilds)) {
                for (const g of data.guilds) recordGuild(g);
            }
        },
        GUILD_CREATE(g: Record<string, any>) {
            recordGuild(g);
        },
        CHANNEL_CREATE(ch: Record<string, any>) {
            if (typeof ch?.id === "string" && typeof ch?.guild_id === "string") {
                channelToGuild.set(ch.id, ch.guild_id);
            }
        },
        CHANNEL_DELETE(ch: Record<string, any>) {
            if (typeof ch?.id === "string") channelToGuild.delete(ch.id);
        },
        GUILD_ROLE_CREATE(data: { guild_id?: string; role?: { id?: string; name?: string; }; }) {
            if (typeof data?.guild_id !== "string" || typeof data?.role?.id !== "string" || typeof data?.role?.name !== "string") return;
            let map = guildRoles.get(data.guild_id);
            if (!map) {
                map = new Map();
                guildRoles.set(data.guild_id, map);
            }
            map.set(data.role.id, data.role.name);
        },
        GUILD_ROLE_UPDATE(data: { guild_id?: string; role?: { id?: string; name?: string; }; }) {
            if (typeof data?.guild_id !== "string" || typeof data?.role?.id !== "string" || typeof data?.role?.name !== "string") return;
            let map = guildRoles.get(data.guild_id);
            if (!map) {
                map = new Map();
                guildRoles.set(data.guild_id, map);
            }
            map.set(data.role.id, data.role.name);
        },
        GUILD_ROLE_DELETE(data: { guild_id?: string; role_id?: string; }) {
            if (typeof data?.guild_id === "string" && typeof data?.role_id === "string") {
                guildRoles.get(data.guild_id)?.delete(data.role_id);
            }
        },
        GUILD_MEMBER_ADD(m: Record<string, any>) {
            if (typeof m?.guild_id === "string") recordMember(m.guild_id, m);
        },
        GUILD_MEMBER_UPDATE(m: Record<string, any>) {
            if (typeof m?.guild_id === "string") recordMember(m.guild_id, m);
        },
        GUILD_MEMBER_REMOVE(m: { guild_id?: string; user?: { id?: string; }; }) {
            if (typeof m?.guild_id === "string" && typeof m?.user?.id === "string") {
                guildMembers.get(m.guild_id)?.delete(m.user.id);
            }
        },
        GUILD_MEMBERS_CHUNK(chunk: { guild_id?: string; members?: Record<string, any>[]; }) {
            if (typeof chunk?.guild_id === "string" && Array.isArray(chunk.members)) {
                for (const m of chunk.members) recordMember(chunk.guild_id, m);
            }
        },
        GUILD_MEMBER_LIST_UPDATE(data: { guild_id?: string; ops?: Array<{ item?: { member?: Record<string, any>; }; items?: Array<{ member?: Record<string, any>; }>; }>; }) {
            if (typeof data?.guild_id !== "string" || !Array.isArray(data.ops)) return;
            for (const op of data.ops) {
                if (op?.item?.member) recordMember(data.guild_id, op.item.member);
                if (Array.isArray(op?.items)) {
                    for (const entry of op.items) {
                        if (entry?.member) recordMember(data.guild_id, entry.member);
                    }
                }
            }
        },
        MESSAGE_CREATE(msg: Record<string, any>) {
            if (typeof msg?.guild_id === "string" && msg?.author && msg?.member) {
                recordMember(msg.guild_id, { ...msg.member, user: msg.author });
            }
        },
    },

    commands: [
        {
            name: "inrole",
            description: "Know who is in a role",
            usage: "/inrole <role name, ID, or @role>",
            execute(ctx) {
                const raw = ctx.rawArgs.trim();
                if (!raw) {
                    showToast?.("InRole: usage: /inrole <role name, ID, or @role>", "info");
                    return { cancel: true };
                }
                const query = raw.replace(/^<@&(\d+)>$/, "$1");
                const guildId = resolveGuildId(ctx.channelId);
                if (!guildId) {
                    showToast?.("Make sure that you are in a server.");
                    return { cancel: true };
                }

                const roles = getRolesMap(guildId);
                let targetId: string | null = roles.has(query) ? query : null;
                if (!targetId) {
                    const lower = query.toLowerCase();
                    for (const [id, name] of roles) {
                        if (name.toLowerCase() === lower) {
                            targetId = id;
                            break;
                        }
                    }
                }
                if (!targetId) {
                    showToast?.(`InRole: role "${query}" not found.`);
                    return { cancel: true };
                }

                showRoleMembers(guildId, targetId, false);
                return { cancel: true };
            },
        },
    ],
});
