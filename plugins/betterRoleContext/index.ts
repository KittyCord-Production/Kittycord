import { addContextMenuItem } from "@api/ContextMenu";
import { RestAPI } from "@api/RestAPI";
import { definePluginSettings } from "@api/Settings";
import { ChannelStore, GuildStore, PermissionStore, UserStore } from "@api/Stores";
import { copyToClipboard } from "@utils/clipboard";
import { Devs, PermissionsBits } from "@utils/constants";
import { openModal } from "@utils/modal";
import { openExternal } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const settings = definePluginSettings({
    roleIconFileFormat: {
        type: OptionType.SELECT,
        description: "File format to use when viewing role icons",
        options: [
            { label: "png", value: "png", default: true },
            { label: "webp", value: "webp" },
            { label: "jpg", value: "jpg" },
        ],
    },
});

const cleanups: (() => void)[] = [];

interface RoleTarget {
    guild: Record<string, any>;
    guildId: string;
    role: Record<string, any>;
}

function roleTarget({ roleId, guildId, channelId }: Equicord.ContextMenuContext): RoleTarget | undefined {
    if (!roleId) return;
    guildId ||= channelId && ChannelStore.getChannel(channelId)?.guild_id;
    const guild = guildId && GuildStore.getGuild(guildId);
    const role = guild && Array.isArray(guild.roles) && guild.roles.find((r: any) => String(r.id) === roleId);
    if (guildId && guild && role) return { guild, guildId, role };
}

function formatRoleColor(role: Record<string, any>): string | null {
    const num = Number(role?.color || role?.colors?.primary_color || 0);
    if (!Number.isFinite(num) || num <= 0) return null;
    return `#${(num & 0xffffff).toString(16).padStart(6, "0")}`;
}

definePlugin({
    name: "BetterRoleContext",
    description: "Adds options to copy role color / edit role / view role icon when right clicking roles in the user profile or in the member list",
    tags: ["Roles", "Appearance"],
    authors: [Devs.Ven, Devs.goodbee, Devs.nightmaresan],
    isVencord: true,
    settings,

    start() {
        cleanups.push(
            addContextMenuItem("dev-context", {
                icon: "icons/Pencil.svg",
                id: "vc-edit-role",
                label: "Edit Role",
                render(context) {
                    const target = roleTarget(context);
                    if (!target || !PermissionStore.can(PermissionsBits.MANAGE_ROLES, target.guild)) return null;
                    return {
                        onClick() {
                            openExternal?.(`discord://-/guilds/${target.guildId}/roles/${target.role.id}`);
                        },
                    };
                },
            }),
            addContextMenuItem("dev-context", {
                icon: "icons/PaintPalette.svg",
                id: "vc-copy-role-color",
                label: "Copy Role Color",
                render(context) {
                    const target = roleTarget(context);
                    if (!target) return null;
                    const { role } = target;
                    const hex = formatRoleColor(role);
                    if (!hex) return null;
                    return {
                        onClick() {
                            copyToClipboard?.(hex);
                        },
                    };
                },
            }),
            addContextMenuItem("dev-context", {
                icon: "icons/Image.svg",
                id: "vc-view-role-icon",
                label: "View Role Icon",
                render(context) {
                    const target = roleTarget(context);
                    if (!target?.role.icon) return null;
                    return {
                        onClick() {
                            const { role } = target;
                            const url = `https://cdn.discordapp.com/role-icons/${role.id}/${role.icon}.${settings.store.roleIconFileFormat}`;
                            openModal({
                                body: { type: "image", src: url, width: 128, height: 128 },
                                footer: [{ label: "Open in Browser", variant: "secondary", action: "open" }],
                                onAction: action => action === "open" && openExternal?.(url),
                            });
                        },
                    };
                },
            }),
            addContextMenuItem("dev-context", {
                icon: "icons/User.svg",
                id: "vc-view-role-members",
                label: "View Role Members",
                render(context) {
                    const target = roleTarget(context);
                    if (!target) return null;
                    return {
                        async onClick() {
                            const members: Record<string, any>[] = Array.isArray(target.guild.members) ? target.guild.members : [];
                            const cachedById = new Map<string, string>();
                            for (const m of members) {
                                const uid = String(m?.user?.id ?? m?.user_id ?? "");
                                if (!uid) continue;
                                const label = m.nick || m.user?.global_name || m.user?.username || uid;
                                if (String(target.role.id) === target.guildId || (Array.isArray(m.roles) && m.roles.map(String).includes(String(target.role.id)))) {
                                    cachedById.set(uid, label);
                                }
                            }

                            try {
                                const res = await RestAPI.get<string[]>({
                                    url: `/guilds/${target.guildId}/roles/${target.role.id}/member-ids`,
                                });
                                if (res.ok && Array.isArray(res.body)) {
                                    for (const rawId of res.body) {
                                        const uid = String(rawId);
                                        if (!cachedById.has(uid)) {
                                            const u = UserStore.getUser(uid);
                                            cachedById.set(uid, u?.global_name || u?.username || uid);
                                        }
                                    }
                                }
                            } catch {}

                            const rows = [...cachedById].sort((a, b) => a[1].localeCompare(b[1]));
                            openModal({
                                title: `${target.role.name} (${rows.length})`,
                                body: {
                                    type: "scroll", maxHeight: 380,
                                    children: rows.map(([userId, name]) => ({ type: "user_mention", userId, name })),
                                },
                            });
                        },
                    };
                },
            }),
        );
    },

    stop() {
        while (cleanups.length) cleanups.pop()?.();
    },
});
