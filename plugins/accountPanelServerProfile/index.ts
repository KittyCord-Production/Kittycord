import { addContextMenuItem, updateContextMenuItem } from "@api/ContextMenu";
import { RestAPI } from "@api/RestAPI";
import { definePluginSettings } from "@api/Settings";
import { ChannelStore, GuildStore, UserStore } from "@api/Stores";
import { Devs } from "@utils/constants";
import { showAlert } from "@utils/modal";
import { showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const MENU_VIEW_ID = "vc-ap-view-alternate-popout";
const MENU_PRIORITIZE_ID = "vc-ap-prioritize-server-profile";

function syncUi(): void {
    const prioritize = settings.store.prioritizeServerProfile;
    updateContextMenuItem("account", MENU_VIEW_ID, {
        label: prioritize ? "View Account Profile" : "View Server Profile",
        icon: prioritize ? "icons/UserCircle.svg" : "icons/UserSquare.svg",
    });
    updateContextMenuItem("account", MENU_PRIORITIZE_ID, {
        label: `Prioritize Server Profile: ${prioritize ? "On" : "Off"}`,
        checked: prioritize,
    });
}

const settings = definePluginSettings({
    prioritizeServerProfile: {
        type: OptionType.BOOLEAN,
        description: "Prioritize Server Profile when left clicking your account panel",
        default: false,
        onChange: syncUi,
    },
});

const cleanups: (() => void)[] = [];

function openAccountProfile(me: Record<string, any>): void {
    const displayName = me.global_name || me.username || me.id;
    const lines = [
        `Display Name: ${displayName}`,
        me.username ? `Username: @${me.username}` : null,
        `User ID: ${me.id}`,
        me.bio ? `Bio: ${me.bio}` : null,
        `Prioritize Server Profile: ${settings.store.prioritizeServerProfile ? "On" : "Off"}`,
    ].filter((line): line is string => Boolean(line));
    showAlert(`Account Profile — ${displayName}`, lines.join("\n"));
}

async function openServerProfile(event: Equicord.UiClickEvent): Promise<void> {
    const me = UserStore.getCurrentUser();
    const guildId = event.guildId || (event.channelId ? ChannelStore.getChannel(event.channelId)?.guild_id : undefined) || "";
    const guild = guildId ? GuildStore.getGuild(String(guildId)) : undefined;

    if (!me?.id) {
        showToast?.("Account information is not loaded yet.", "warning");
        return;
    }

    if (!guild) {
        openAccountProfile(me);
        return;
    }

    const members: any[] = Array.isArray(guild.members) ? guild.members : [];
    let member: Record<string, any> | undefined = members.find(m => String(m?.user?.id ?? m?.user_id ?? "") === String(me.id));

    try {
        const res = await RestAPI.get<Record<string, any>>({
            url: `/users/@me/guilds/${guild.id}/member`,
        });
        if (res.ok && res.body) {
            member = { ...(member ?? {}), ...res.body };
        }
    } catch {
        // Fall back to cached guild member data
    }

    const rolesMap = new Map<string, string>();
    for (const r of Array.isArray(guild.roles) ? guild.roles : []) {
        if (r?.id) rolesMap.set(String(r.id), String(r.name ?? r.id));
    }
    const roleIds: string[] = Array.isArray(member?.roles) ? member.roles.map(String) : [];
    const roleNames = roleIds.map(id => rolesMap.get(id) ?? id);

    const lines = [
        `Server: ${guild.name || guild.id}`,
        `Display Name: ${member?.nick || me.global_name || me.username || me.id}`,
        member?.nick ? `Nickname: ${member.nick}` : "Nickname: (none)",
        member?.joined_at ? `Joined: ${String(member.joined_at).slice(0, 10)}` : null,
        member?.premium_since ? `Boosting Since: ${String(member.premium_since).slice(0, 10)}` : null,
        member?.bio ? `Server Bio: ${member.bio}` : null,
        `Roles (${roleNames.length}): ${roleNames.length ? roleNames.join(", ") : "None"}`,
    ].filter((line): line is string => Boolean(line));

    showAlert(`Server Profile — ${guild.name || guild.id}`, lines.join("\n"));
}

definePlugin({
    name: "AccountPanelServerProfile",
    description: "Right click your account panel in the bottom left to view your profile in the current server",
    tags: ["Appearance", "Servers"],
    authors: [Devs.Nuckyz, Devs.relitrix],
    isVencord: true,
    settings,

    start() {
        const prioritize = settings.store.prioritizeServerProfile;
        cleanups.push(
            addContextMenuItem("account", {
                icon: prioritize ? "icons/UserCircle.svg" : "icons/UserSquare.svg",
                id: MENU_VIEW_ID,
                label: prioritize ? "View Account Profile" : "View Server Profile",
                onClick(event) {
                    if (settings.store.prioritizeServerProfile) {
                        const me = UserStore.getCurrentUser();
                        if (!me?.id) {
                            showToast?.("Account information is not loaded yet.", "warning");
                            return;
                        }
                        openAccountProfile(me);
                    } else {
                        void openServerProfile(event);
                    }
                },
            }),
            addContextMenuItem("account", {
                icon: "icons/Settings.svg",
                id: MENU_PRIORITIZE_ID,
                label: `Prioritize Server Profile: ${prioritize ? "On" : "Off"}`,
                checked: prioritize,
                onClick() {
                    settings.store.prioritizeServerProfile = !settings.store.prioritizeServerProfile;
                    syncUi();
                    showToast?.(
                        `Prioritize Server Profile ${settings.store.prioritizeServerProfile ? "enabled" : "disabled"}.`,
                        "info",
                    );
                },
            }),
        );
    },

    stop() {
        while (cleanups.length) cleanups.pop()?.();
    },
});
