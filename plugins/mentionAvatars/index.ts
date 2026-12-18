import { definePluginSettings } from "@api/Settings";
import { GuildStore, UserStore } from "@api/Stores";
import { registerStyle } from "@api/Styles";
import { getCachedUser } from "@api/Users";
import { Devs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";
import { getContextMessage } from "../viewRaw/messageContext";

const STYLE_ID = "mention-avatars";
const STYLE_CSS = `
.vc-mentionAvatars-icon {
    vertical-align: middle;
    width: 1em !important;
    height: 1em;
    margin: 0 4px 0.2rem 2px;
    box-sizing: border-box;
}
.vc-mentionAvatars-role-icon {
    margin: 0 2px 0.2rem 4px;
}
.vc-gp-owner .vc-mentionAvatars-icon {
    display: none;
}
`;

let removeStyle: (() => void) | null = null;

const settings = definePluginSettings({
    showAtSymbol: {
        displayName: "Show @ Symbol",
        type: OptionType.BOOLEAN,
        description: "Whether the the @ symbol should be displayed on user mentions",
        default: true,
    },
});

function defaultAvatarIndex(userId: string): number {
    if (!/^\d+$/.test(userId)) return 0;
    try {
        return Number((BigInt(userId) >> 22n) % 6n);
    } catch {
        return 0;
    }
}

function avatarUrlFor(userId: string, mentionObj?: Record<string, any>, guildId?: string): { name: string; url: string } {
    const cached = UserStore.getUser(userId);
    const nativeUser = getCachedUser(userId);
    const name = String(
        mentionObj?.member?.nick
        || mentionObj?.global_name
        || mentionObj?.username
        || cached?.global_name
        || cached?.username
        || nativeUser?.globalName
        || nativeUser?.username
        || userId,
    );
    const guildAvatar = guildId && mentionObj?.member?.avatar ? String(mentionObj.member.avatar) : null;
    if (guildAvatar && guildId) {
        return {
            name,
            url: `https://cdn.discordapp.com/guilds/${guildId}/users/${userId}/avatars/${guildAvatar}.${guildAvatar.startsWith("a_") ? "gif" : "png"}?size=256`,
        };
    }
    const hash = mentionObj?.avatar
        ? String(mentionObj.avatar)
        : (cached?.avatar ? String(cached.avatar) : (nativeUser?.avatar ?? null));
    const url = hash
        ? `https://cdn.discordapp.com/avatars/${userId}/${hash}.${hash.startsWith("a_") ? "gif" : "png"}?size=256`
        : `https://cdn.discordapp.com/embed/avatars/${defaultAvatarIndex(userId)}.png`;
    return { name, url };
}

function roleIconFor(roleId: string, guildId?: string): { name: string; url: string | null } {
    const guild = guildId ? GuildStore.getGuild(guildId) : undefined;
    const roles: Record<string, any>[] = Array.isArray(guild?.roles) ? guild.roles : [];
    const role = roles.find(r => String(r?.id) === roleId);
    const name = String(role?.name || roleId);
    const url = role?.icon
        ? `https://cdn.discordapp.com/role-icons/${roleId}/${role.icon}.webp?size=24&quality=lossless`
        : null;
    return { name, url };
}

definePlugin({
    name: "MentionAvatars",
    description: "Shows user avatars and role icons inside mentions",
    tags: ["Appearance", "Customisation"],
    authors: [Devs.Ven, Devs.SerStars],
    isVencord: true,
    settings,

    start() {
        removeStyle = registerStyle(STYLE_ID, STYLE_CSS);
    },

    stop() {
        removeStyle?.();
        removeStyle = null;
    },
});
