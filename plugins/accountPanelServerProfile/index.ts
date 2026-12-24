import { RestAPI } from "@api/RestAPI";
import { definePluginSettings } from "@api/Settings";
import { ChannelStore, GuildStore, SelectedChannelStore, UserStore } from "@api/Stores";
import { Devs } from "@utils/constants";
import { showAlert } from "@utils/modal";
import definePlugin, { OptionType } from "@utils/types";

const settings = definePluginSettings({
    prioritizeServerProfile: {
        type: OptionType.BOOLEAN,
        description: "Prioritize Server Profile when left clicking your account panel",
        default: false,
    },
});

function openAccountProfile(me: Record<string, any>): void {
    const displayName = me.global_name || me.username || me.id;
    const lines = [
        `Display Name: ${displayName}`,
        me.username ? `Username: @${me.username}` : null,
        `User ID: ${me.id}`,
        me.bio ? `Bio: ${me.bio}` : null,
    ].filter((line): line is string => Boolean(line));
    showAlert(`Account Profile: ${displayName}`, lines.join("\n"));
}

async function openServerProfile(guildId: string): Promise<void> {
    const me = UserStore.getCurrentUser();
    const guild = GuildStore.getGuild(guildId);

    if (!me?.id) return;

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
    } catch { }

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

    showAlert(`Server Profile: ${guild.name || guild.id}`, lines.join("\n"));
}

definePlugin({
    name: "AccountPanelServerProfile",
    description: "Right click your account panel in the bottom left to view your profile in the current server",
    tags: ["Appearance", "Servers"],
    authors: [Devs.Nuckyz, Devs.relitrix],
    isVencord: true,
    settings,

    contextMenus: {
        account(children) {
            const { prioritizeServerProfile } = settings.store;
            const channelId = SelectedChannelStore.getChannelId();
            const guildId: string | undefined = channelId ? ChannelStore.getChannel(channelId)?.guild_id : undefined;
            children.push([
                {
                    id: "vc-ap-view-alternate-popout",
                    label: prioritizeServerProfile ? "View Account Profile" : "View Server Profile",
                    disabled: guildId == null,
                    onClick() {
                        const me = UserStore.getCurrentUser();
                        if (settings.store.prioritizeServerProfile) {
                            if (me?.id) openAccountProfile(me);
                        } else if (guildId) {
                            void openServerProfile(guildId);
                        }
                    },
                },
                {
                    id: "vc-ap-prioritize-server-profile",
                    label: "Prioritize Server Profile",
                    checked: prioritizeServerProfile,
                    onClick: () => settings.store.prioritizeServerProfile = !prioritizeServerProfile,
                },
            ]);
        },
    },
});
