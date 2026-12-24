import { addContextMenuItem } from "@api/ContextMenu";
import { definePluginSettings } from "@api/Settings";
import * as Storage from "@api/Storage";
import { ChannelStore, GuildStore } from "@api/Stores";
import { EquicordDevs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

const HIDDEN_ROLES_KEY = "hidden-role-ids";

const cleanups: (() => void)[] = [];

const settings = definePluginSettings({
    showBots: {
        type: OptionType.BOOLEAN,
        description: "Whether to show the highest role on bots.",
        default: false,
    },
    useRoleColor: {
        type: OptionType.BOOLEAN,
        description: "Use the role's color for the icon.",
        default: true,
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
}

function roleColorHex(color: unknown): string | undefined {
    const num = Number(color);
    if (Number.isFinite(num) && num > 0) {
        return `#${Math.trunc(num).toString(16).padStart(6, "0")}`;
    }
    return undefined;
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

definePlugin({
    name: "ShowRolesInChat",
    description: "Shows a user's highest role next to their name in chat messages. Hide/show specific roles in their context menu (right-click).",
    tags: ["Appearance", "Chat", "Roles", "Servers"],
    authors: [EquicordDevs.lucabeyer],
    settings,

    start() {
        cleanups.push(
            addContextMenuItem("dev-context", {
                icon: "icons/EyeSlash.svg",
                id: "vc-toggle-role-chat",
                label: "Hide Role in Chat",
                render({ roleId }) {
                    if (!roleId) return null;
                    return {
                        label: getHiddenRoleIds().includes(roleId) ? "Show Role in Chat" : "Hide Role in Chat",
                        onClick: () => toggleRole(roleId),
                    };
                },
            }),
        );
    },

    stop() {
        while (cleanups.length) cleanups.pop()?.();
    },

    renderMessageDecoration({ message, channel }) {
        const author = message.author;
        if (!author?.id || (author.bot && !settings.store.showBots)) return null;
        const guildId = channel?.guild_id ?? message.guild_id ?? ChannelStore.getChannel(message.channel_id)?.guild_id;
        if (!guildId) return null;
        const hidden = new Set(getHiddenRoleIds());
        const highest = getGuildMemberRoles(String(author.id), String(guildId), message.member).roles.find(r => !hidden.has(String(r?.id)));
        if (!highest) return null;
        return {
            type: "row",
            gap: 4,
            align: "center",
            children: [
                { type: "icon", icon: "icons/ShieldUser.svg", size: 14, color: settings.store.useRoleColor ? (roleColorHex(highest.color) ?? "default") : "default" },
                { type: "text", text: String(highest.name || highest.id), size: 12, weight: 600 },
            ],
        };
    },
});
