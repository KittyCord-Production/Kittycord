import { addContextMenuItem } from "@api/ContextMenu";
import { addMessageDecoration } from "@api/MessageDecorations";
import { definePluginSettings } from "@api/Settings";
import * as Storage from "@api/Storage";
import { ChannelStore, GuildStore } from "@api/Stores";
import { EquicordDevs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

const HIDDEN_ROLES_KEY = "hidden-role-ids";
const MAX_MESSAGE_DECOS = 200;

let running = false;
const cleanups: (() => void)[] = [];
const messageDecoCleanups = new Map<string, () => void>();
const trackedMessages = new Map<string, { guildId: string; authorId: string; isBot: boolean; memberRoles?: string[] }>();

const settings = definePluginSettings({
    showBots: {
        type: OptionType.BOOLEAN,
        description: "Whether to show the highest role on bots.",
        default: false,
        onChange: () => refreshTrackedDecorations(),
    },
    useRoleColor: {
        type: OptionType.BOOLEAN,
        description: "Use the role's color for the icon.",
        default: true,
        onChange: () => refreshTrackedDecorations(),
    },
    excludedRoles: {
        type: OptionType.CUSTOM,
        default: [] as string[],
        hidden: true,
    },
});

function getHiddenRoleIds(): string[] {
    const fromSetting = Array.isArray(settings.store.excludedRoles) ? settings.store.excludedRoles.map(String) : [];
    const fromLegacy = Storage.get<string[]>(HIDDEN_ROLES_KEY, []);
    const legacyList = Array.isArray(fromLegacy) ? fromLegacy.map(String) : [];
    if (legacyList.length && !fromSetting.length) {
        settings.store.excludedRoles = legacyList;
        Storage.delete(HIDDEN_ROLES_KEY);
        return legacyList;
    }
    return fromSetting;
}

function setHiddenRoleIds(ids: string[]): void {
    settings.store.excludedRoles = [...new Set(ids.map(String))];
    refreshTrackedDecorations();
}

function roleColorHex(color: unknown): string | undefined {
    const num = Number(color);
    if (Number.isFinite(num) && num > 0) {
        return `#${Math.trunc(num).toString(16).padStart(6, "0")}`;
    }
    return undefined;
}

function removeMessageDeco(messageId: string, forget = true): void {
    const dispose = messageDecoCleanups.get(messageId);
    if (dispose) {
        dispose();
        messageDecoCleanups.delete(messageId);
    }
    if (forget) trackedMessages.delete(messageId);
}

function clearAllMessageDecos(): void {
    for (const dispose of messageDecoCleanups.values()) dispose();
    messageDecoCleanups.clear();
    trackedMessages.clear();
}

function renderMessageRole(
    messageId: string,
    guildId: string,
    authorId: string,
    isBot: boolean,
    fallbackMember?: Record<string, any>,
): void {
    if (!running || !messageId || !guildId || !authorId) return;

    const memberRoles = Array.isArray(fallbackMember?.roles) ? fallbackMember.roles.map(String) : undefined;
    if (trackedMessages.has(messageId)) {
        trackedMessages.delete(messageId);
    } else if (trackedMessages.size >= MAX_MESSAGE_DECOS) {
        const oldest = trackedMessages.keys().next().value;
        if (oldest !== undefined) removeMessageDeco(oldest, true);
    }
    trackedMessages.set(messageId, { guildId, authorId, isBot, memberRoles });

    removeMessageDeco(messageId, false);
    if (isBot && !settings.store.showBots) return;

    const { roles } = getGuildMemberRoles(authorId, guildId, memberRoles ? { roles: memberRoles } : fallbackMember);
    const hidden = new Set(getHiddenRoleIds());
    const highest = roles.find(r => !hidden.has(String(r?.id)));
    if (!highest) return;

    while (messageDecoCleanups.size >= MAX_MESSAGE_DECOS) {
        const oldest = messageDecoCleanups.keys().next().value;
        if (oldest !== undefined) removeMessageDeco(oldest, true);
        else break;
    }

    const roleName = String(highest.name || highest.id);
    const color = settings.store.useRoleColor ? (roleColorHex(highest.color) ?? "default") : "default";
    const remove = addMessageDecoration(
        `show-roles-in-chat-${messageId}`,
        {
            icon: "icons/Shield.svg",
            label: roleName,
            text: roleName,
            tooltip: `Role: ${roleName}`,
            color,
            messageId,
            authorId,
        },
        messageId,
    );
    messageDecoCleanups.set(messageId, remove);
}

function refreshTrackedDecorations(): void {
    if (!running) return;
    for (const [messageId, info] of [...trackedMessages.entries()]) {
        renderMessageRole(
            messageId,
            info.guildId,
            info.authorId,
            info.isBot,
            info.memberRoles ? { roles: info.memberRoles } : undefined,
        );
    }
}

function toggleRole(roleId: string): boolean {
    const hidden = getHiddenRoleIds();
    const isHidden = hidden.includes(roleId);
    if (isHidden) {
        setHiddenRoleIds(hidden.filter(id => id !== roleId));
        return false;
    }
    setHiddenRoleIds([...hidden, roleId]);
    return true;
}

function compareRoles(a: any, b: any): number {
    const posDiff = Number(b?.position ?? 0) - Number(a?.position ?? 0);
    if (posDiff !== 0) return posDiff;
    try {
        const aId = BigInt(a?.id ?? 0);
        const bId = BigInt(b?.id ?? 0);
        return aId < bId ? -1 : aId > bId ? 1 : 0;
    } catch {
        return 0;
    }
}

function getGuildMemberRoles(
    userId: string,
    guildId?: string,
    fallbackMember?: Record<string, any>,
): { guild?: Record<string, any>; roles: any[]; } {
    const guild = guildId ? GuildStore.getGuild(guildId) : undefined;
    if (!guild) return { roles: [] };
    const members: any[] = Array.isArray(guild.members) ? guild.members : [];
    const member = members.find(m => String(m?.user?.id ?? m?.user_id ?? "") === userId) ?? fallbackMember;
    const roleIds = new Set<string>(Array.isArray(member?.roles) ? member.roles.map(String) : []);
    const roles = (Array.isArray(guild.roles) ? guild.roles : [])
        .filter((r: any) => roleIds.has(String(r?.id)) && String(r?.id) !== String(guildId))
        .sort(compareRoles);
    return { guild, roles };
}

function handleToggleRoleMenuClick(event: Equicord.UiClickEvent): void {
    const guildId = event.guildId || (event.channelId ? ChannelStore.getChannel(event.channelId)?.guild_id : undefined);
    const guild = guildId ? GuildStore.getGuild(String(guildId)) : undefined;
    const roleId = event.target && /^\d{17,20}$/.test(event.target) ? event.target : "";
    if (!roleId || !Array.isArray(guild?.roles) || !guild.roles.some((r: any) => String(r?.id) === roleId)) return;
    toggleRole(roleId);
}

definePlugin({
    name: "ShowRolesInChat",
    description: "Shows a user's highest role next to their name in chat messages. Hide/show specific roles in their context menu (right-click).",
    tags: ["Appearance", "Chat", "Roles", "Servers"],
    authors: [EquicordDevs.lucabeyer],
    settings,

    start() {
        running = true;
        cleanups.push(
            addContextMenuItem("dev-context", {
                icon: "icons/EyeSlash.svg",
                id: "vc-toggle-role-chat",
                label: "Hide Role in Chat",
                onClick: handleToggleRoleMenuClick,
            }),
            addContextMenuItem("guild-settings-role-context", {
                icon: "icons/EyeSlash.svg",
                id: "vc-toggle-role-chat-settings",
                label: "Hide Role in Chat",
                onClick: handleToggleRoleMenuClick,
            }),
        );
    },

    stop() {
        running = false;
        clearAllMessageDecos();
        while (cleanups.length) cleanups.pop()?.();
    },

    gateway: {
        MESSAGE_CREATE(msg: Record<string, any>) {
            const messageId = typeof msg?.id === "string" ? msg.id : "";
            const authorId = typeof msg?.author?.id === "string" ? msg.author.id : "";
            const guildId = typeof msg?.guild_id === "string"
                ? msg.guild_id
                : (typeof msg?.channel_id === "string" ? ChannelStore.getChannel(msg.channel_id)?.guild_id : undefined);
            if (!messageId || !authorId || !guildId) return;
            renderMessageRole(messageId, String(guildId), authorId, Boolean(msg?.author?.bot), msg?.member);
        },
        MESSAGE_DELETE(data: { id?: string }) {
            if (typeof data?.id === "string") removeMessageDeco(data.id, true);
        },
        MESSAGE_DELETE_BULK(data: { ids?: string[] }) {
            if (!Array.isArray(data?.ids)) return;
            for (const id of data.ids) {
                if (typeof id === "string") removeMessageDeco(id, true);
            }
        },
    },
});
