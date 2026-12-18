import { addContextMenuItem } from "@api/ContextMenu";
import { RestAPI } from "@api/RestAPI";
import { definePluginSettings } from "@api/Settings";
import { ChannelStore, GuildStore, PermissionStore, UserStore } from "@api/Stores";
import { copyToClipboard } from "@utils/clipboard";
import { Devs, PermissionsBits } from "@utils/constants";
import { confirmAction, openModal, showAlert } from "@utils/modal";
import { openExternal, showToast } from "@utils/native";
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

function withRoleTarget(
    event: Equicord.UiClickEvent,
    actionTitle: string,
    onRole: (target: RoleTarget) => void | Promise<void>,
): void {
    const guildId = event.guildId || (event.channelId && ChannelStore.getChannel(event.channelId)?.guild_id);
    if (!guildId) {
        showToast?.("Open a server first to select a role.", "info");
        return;
    }
    const guild = GuildStore.getGuild(String(guildId));
    if (!guild) {
        showToast?.("Could not load server roles.", "warning");
        return;
    }
    const roles: Record<string, any>[] = Array.isArray(guild.roles)
        ? [...guild.roles]
            .filter(r => r && r.id != null)
            .sort((a, b) => Number(b?.position ?? 0) - Number(a?.position ?? 0))
        : [];
    if (event.value && /^\d+$/.test(event.value)) {
        const role = roles.find(item => String(item.id) === event.value);
        if (!role) {
            showToast?.("Could not find the selected role.", "warning");
            return;
        }
        void onRole({ guild, guildId: String(guildId), role });
        return;
    }

    if (!roles.length) {
        showToast?.("No roles cached for this server.", "warning");
        return;
    }

    const options = roles.map(r => {
        const hex = formatRoleColor(r);
        return {
            label: `${String(r.name || r.id)}${hex ? ` (${hex})` : ""}`,
            value: String(r.id),
        };
    });
    let selectedRoleId = options[0].value;
    const renderBody = (): Equicord.UiNode => ({
        type: "stack",
        gap: 8,
        children: [
            {
                type: "text",
                text: `Select a role in ${guild.name || guildId}:`,
                color: "muted",
            },
            {
                type: "select",
                id: "brc-role-select",
                value: selectedRoleId,
                options,
                action: "select-role",
            },
        ],
    });

    const modal = openModal({
        title: actionTitle,
        size: "sm",
        body: renderBody(),
        footer: [
            { id: "brc-cancel", label: "Cancel", variant: "secondary", action: "cancel" },
            { id: "brc-confirm", label: actionTitle, variant: "primary", action: "confirm" },
        ],
        onAction(action, value) {
            if (action === "select-role" && typeof value === "string" && value) {
                selectedRoleId = value;
                modal.update({ body: renderBody() });
                return;
            }
            if (action === "cancel") {
                modal.close();
                return;
            }
            if (action === "confirm") {
                const role = roles.find(r => String(r.id) === selectedRoleId);
                modal.close();
                if (role) {
                    void onRole({ guild, guildId: String(guildId), role });
                }
            }
        },
    });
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
                render: ({ guildId }) => guildId && PermissionStore.can(PermissionsBits.MANAGE_ROLES, GuildStore.getGuild(guildId)) ? {} : null,
                onClick(event) {
                    withRoleTarget(event, "Edit Role", target => {
                        if (!PermissionStore.can(PermissionsBits.MANAGE_ROLES, target.guild)) return;
                        openExternal?.(`discord://-/guilds/${target.guildId}/roles/${target.role.id}`);
                    });
                },
            }),
            addContextMenuItem("dev-context", {
                icon: "icons/PaintPalette.svg",
                id: "vc-copy-role-color",
                label: "Copy Role Color",
                onClick(event) {
                    withRoleTarget(event, "Copy Role Color", target => {
                        const { role } = target;
                        const hex = formatRoleColor(role);
                        if (!hex) {
                            showToast?.("This role has no custom color.", "info");
                            return;
                        }
                        if (copyToClipboard?.(hex)) {
                            showToast?.(`Copied role color ${hex} (${role.name}).`, "success");
                        }
                    });
                },
            }),
            addContextMenuItem("dev-context", {
                icon: "icons/Image.svg",
                id: "vc-view-role-icon",
                label: "View Role Icon",
                onClick(event) {
                    withRoleTarget(event, "View Role Icon", target => {
                        const { role: withIcon } = target;
                        if (!withIcon.icon) {
                            showToast?.("This role has no icon.", "info");
                            return;
                        }
                        const fmt = settings.store.roleIconFileFormat || "png";
                        const iconUrl = `https://cdn.discordapp.com/role-icons/${withIcon.id}/${withIcon.icon}.${fmt}?size=512`;
                        copyToClipboard?.(iconUrl);
                        showToast?.(`Copied icon URL for role ${withIcon.name || withIcon.id}.`, "success");
                        confirmAction({
                            title: `Role Icon — ${withIcon.name || withIcon.id}`,
                            body: `Role icon URL (${fmt}) copied to clipboard:\n${iconUrl}`,
                            confirmText: "Open in Browser",
                            onConfirm() {
                                openExternal?.(iconUrl);
                            },
                        });
                    });
                },
            }),
            addContextMenuItem("dev-context", {
                icon: "icons/User.svg",
                id: "vc-view-role-members",
                label: "View Role Members",
                onClick(event) {
                    withRoleTarget(event, "View Role Members", async target => {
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
                        } catch {
                            // Fall back to locally cached guild members.
                        }

                        const names = [...cachedById.values()].sort((a, b) => a.localeCompare(b));
                        const shown = names.slice(0, 100);
                        const suffix = names.length > 100 ? `\n...and ${names.length - 100} more` : "";
                        showAlert(
                            `Role Members — ${target.role.name} (${names.length})`,
                            shown.length ? `${shown.join("\n")}${suffix}` : "No members found for this role.",
                        );
                    });
                },
            }),
        );
    },

    stop() {
        while (cleanups.length) cleanups.pop()?.();
    },
});
