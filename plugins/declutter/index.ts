import { definePluginSettings } from "@api/Settings";
import { Devs, EquicordDevs } from "@utils/constants";
import { getDebugInfo } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

function isDecorEnabled(): boolean {
    try {
        return Boolean(getDebugInfo?.()?.enabledPlugins?.includes("Decor"));
    } catch {
        return false;
    }
}

function sectionHeader(title: string): Equicord.UiNode {
    return {
        type: "stack",
        gap: 4,
        children: [
            { type: "divider" },
            { type: "heading", title },
        ],
    };
}

const settings = definePluginSettings({
    userProfileHeader: {
        type: OptionType.COMPONENT,
        description: "User Profile",
        render(): Equicord.UiNode { return sectionHeader("User Profile"); },
    },
    removeAvatarDecoration: {
        type: OptionType.BOOLEAN,
        description: "Remove avatar decorations. This is/will be disabled if Decor is enabled.",
        default: false,
        restartNeeded: true,
        onChange() {
            decorActive = isDecorEnabled();
        },
        disabled: () => isDecorEnabled(),
    },
    removeNameplate: {
        type: OptionType.BOOLEAN,
        description: "Remove nameplates.",
        default: true,
        restartNeeded: true,
    },
    removeProfileEffect: {
        type: OptionType.BOOLEAN,
        description: "Remove profile animation effects on open.",
        default: true,
        restartNeeded: true,
    },
    removeProfileFrame: {
        type: OptionType.BOOLEAN,
        description: "Remove profile frames.",
        default: true,
        restartNeeded: true,
    },
    removeClanTag: {
        type: OptionType.BOOLEAN,
        description: "Remove clan tags.",
        default: true,
        restartNeeded: true,
    },
    removeDisplayNameStyles: {
        type: OptionType.BOOLEAN,
        description: "Remove animated/styled display names in the member list.",
        default: true,
        restartNeeded: true,
    },
    alwaysShowUsername: {
        type: OptionType.BOOLEAN,
        description: "Always show username instead of status.",
        default: true,
        restartNeeded: true,
    },
    accessibilityNotice: {
        type: OptionType.COMPONENT,
        description: "Accessibility notice",
        render(): Equicord.UiNode {
            return {
                type: "notice",
                icon: "icons/CircleInformation.svg",
                color: "info",
                text: "Discord already has a built-in username style option in Accessibility settings.",
            };
        },
    },
    friendsListHeader: {
        type: OptionType.COMPONENT,
        description: "Above Friends/DMs List",
        render(): Equicord.UiNode { return sectionHeader("Above Friends/DMs List"); },
    },
    removeShopAboveDms: {
        type: OptionType.BOOLEAN,
        description: "Remove shops above DMs list.",
        default: false,
        restartNeeded: true,
    },
    removeQuestsAboveDms: {
        type: OptionType.BOOLEAN,
        description: "Remove quests above DMs list.",
        default: false,
        restartNeeded: true,
    },
    removeLibraryAboveDms: {
        type: OptionType.BOOLEAN,
        description: "Remove library above DMs list.",
        default: false,
        restartNeeded: true,
    },
    removeFamilyCenterAboveDms: {
        type: OptionType.BOOLEAN,
        description: "Remove family center above DMs list.",
        default: false,
        restartNeeded: true,
    },
    miscHeader: {
        type: OptionType.COMPONENT,
        description: "Misc",
        render(): Equicord.UiNode { return sectionHeader("Misc"); },
    },
    removeServerBoostInfo: {
        type: OptionType.BOOLEAN,
        description: "Remove server boost info above channel list.",
        default: true,
        restartNeeded: true,
    },
    removeBillingSettings: {
        type: OptionType.BOOLEAN,
        description: "Remove billing settings.",
        default: true,
        restartNeeded: true,
    },
    removeGiftButton: {
        type: OptionType.BOOLEAN,
        description: "Remove gift button.",
        default: true,
        restartNeeded: true,
    },
    removeUnavailableEmojiPicker: {
        type: OptionType.BOOLEAN,
        description: "Remove unavailable categories from the emoji picker.",
        default: true,
        restartNeeded: true,
    },
    removeAudioMenus: {
        type: OptionType.BOOLEAN,
        description: "Remove menus next to mute and deafen buttons.",
        default: true,
        restartNeeded: true,
    },
    removeButtonTooltips: {
        type: OptionType.BOOLEAN,
        description: "Remove button tooltips.",
        default: false,
        restartNeeded: true,
    },
    removeAccountPopoutBadges: {
        type: OptionType.BOOLEAN,
        description: "Remove badges from the account popout.",
        default: false,
        restartNeeded: true,
    },
    removeAccountPopoutOrbs: {
        type: OptionType.BOOLEAN,
        description: "Remove orbs from the account popout.",
        default: false,
        restartNeeded: true,
    },
    removeInvisibleWarning: {
        type: OptionType.BOOLEAN,
        description: "Remove the invisible status warning from the account popout.",
        default: false,
        restartNeeded: true,
    },
});

let decorActive = false;

function declutterUser(user: any): boolean {
    if (!user || typeof user !== "object") return false;
    let changed = false;

    if (settings.store.removeAvatarDecoration && !decorActive && user.avatar_decoration_data) {
        user.avatar_decoration_data = null;
        changed = true;
    }
    if (settings.store.removeNameplate && user.collectibles?.nameplate) {
        user.collectibles = { ...user.collectibles, nameplate: null };
        changed = true;
    }
    if (settings.store.removeProfileFrame) {
        if (user.profile_frame) {
            user.profile_frame = null;
            changed = true;
        }
        if (user.collectibles?.profile_frame) {
            user.collectibles = { ...user.collectibles, profile_frame: null };
            changed = true;
        }
    }
    if (settings.store.removeClanTag) {
        if (user.clan) {
            user.clan = null;
            changed = true;
        }
        if (user.primary_guild) {
            user.primary_guild = null;
            changed = true;
        }
    }
    if (settings.store.removeDisplayNameStyles && user.display_name_styles) {
        user.display_name_styles = null;
        changed = true;
    }
    if (settings.store.removeProfileEffect) {
        if (user.profile_effect) {
            user.profile_effect = null;
            changed = true;
        }
        if (user.collectibles?.profile_effect) {
            user.collectibles = { ...user.collectibles, profile_effect: null };
            changed = true;
        }
    }
    return changed;
}

function declutterMember(member: any): boolean {
    if (!member || typeof member !== "object") return false;
    let changed = false;
    if (member.user && declutterUser(member.user)) changed = true;
    if (settings.store.removeAvatarDecoration && !decorActive && member.avatar_decoration_data) {
        member.avatar_decoration_data = null;
        changed = true;
    }
    if (settings.store.removeNameplate && member.collectibles?.nameplate) {
        member.collectibles = { ...member.collectibles, nameplate: null };
        changed = true;
    }
    if (settings.store.removeProfileFrame && member.collectibles?.profile_frame) {
        member.collectibles = { ...member.collectibles, profile_frame: null };
        changed = true;
    }
    if (settings.store.removeDisplayNameStyles && member.display_name_styles) {
        member.display_name_styles = null;
        changed = true;
    }
    return changed;
}

function declutterGuild(guild: any): boolean {
    if (!guild || typeof guild !== "object") return false;
    let changed = false;
    if (settings.store.removeServerBoostInfo && guild.premium_progress_bar_enabled) {
        guild.premium_progress_bar_enabled = false;
        changed = true;
    }
    if (Array.isArray(guild.members)) {
        for (const m of guild.members) {
            if (declutterMember(m)) changed = true;
        }
    }
    return changed;
}

function declutterPayload(data: any, event: string): boolean {
    if (!data || typeof data !== "object") return false;
    let changed = false;

    if (event === "READY") {
        if (declutterUser(data.user)) changed = true;
        if (Array.isArray(data.users)) {
            for (const u of data.users) if (declutterUser(u)) changed = true;
        }
        if (Array.isArray(data.guilds)) {
            for (const g of data.guilds) if (declutterGuild(g)) changed = true;
        }
        return changed;
    }

    if (event === "GUILD_CREATE" || event === "GUILD_UPDATE") {
        return declutterGuild(data);
    }

    if (event === "MESSAGE_CREATE" || event === "MESSAGE_UPDATE") {
        if (declutterUser(data.author)) changed = true;
        if (declutterMember(data.member)) changed = true;
        if (Array.isArray(data.mentions)) {
            for (const u of data.mentions) if (declutterUser(u)) changed = true;
        }
        return changed;
    }

    if (event === "GUILD_MEMBER_ADD" || event === "GUILD_MEMBER_UPDATE") {
        return declutterMember(data);
    }

    if (event === "GUILD_MEMBERS_CHUNK" && Array.isArray(data.members)) {
        for (const m of data.members) if (declutterMember(m)) changed = true;
        return changed;
    }

    if (event === "READY_SUPPLEMENTAL") {
        if (Array.isArray(data.merged_members)) {
            for (const list of data.merged_members) {
                if (Array.isArray(list)) {
                    for (const m of list) if (declutterMember(m)) changed = true;
                }
            }
        }
        return changed;
    }

    if (event === "GUILD_MEMBER_LIST_UPDATE" && Array.isArray(data.ops)) {
        for (const op of data.ops) {
            if (op?.item?.member && declutterMember(op.item.member)) changed = true;
            if (Array.isArray(op?.items)) {
                for (const item of op.items) {
                    if (item?.member && declutterMember(item.member)) changed = true;
                }
            }
        }
        return changed;
    }

    if (event === "USER_UPDATE" || event === "PRESENCE_UPDATE") {
        if (declutterUser(data.user ?? data)) changed = true;
        return changed;
    }

    return false;
}

definePlugin({
    name: "Declutter",
    description: "Cleans up Discord by removing non-essential UI elements like profile effects, shop tabs, boosts, and more.",
    tags: ["Appearance", "Customisation"],
    authors: [EquicordDevs.Leon135, Devs.prism, Devs.Kyuuhachi, Devs.SomeAspy],
    settings,

    start() {
        decorActive = isDecorEnabled();
        if (decorActive && settings.store.removeAvatarDecoration) {
            settings.store.removeAvatarDecoration = false;
        }
    },

    stop() {
        decorActive = false;
    },

    gatewayBefore: {
        READY(data) { if (declutterPayload(data, "READY")) return data; },
        READY_SUPPLEMENTAL(data) { if (declutterPayload(data, "READY_SUPPLEMENTAL")) return data; },
        GUILD_CREATE(data) { if (declutterPayload(data, "GUILD_CREATE")) return data; },
        GUILD_UPDATE(data) { if (declutterPayload(data, "GUILD_UPDATE")) return data; },
        MESSAGE_CREATE(data) { if (declutterPayload(data, "MESSAGE_CREATE")) return data; },
        MESSAGE_UPDATE(data) { if (declutterPayload(data, "MESSAGE_UPDATE")) return data; },
        GUILD_MEMBER_ADD(data) { if (declutterPayload(data, "GUILD_MEMBER_ADD")) return data; },
        GUILD_MEMBER_UPDATE(data) { if (declutterPayload(data, "GUILD_MEMBER_UPDATE")) return data; },
        GUILD_MEMBERS_CHUNK(data) { if (declutterPayload(data, "GUILD_MEMBERS_CHUNK")) return data; },
        GUILD_MEMBER_LIST_UPDATE(data) { if (declutterPayload(data, "GUILD_MEMBER_LIST_UPDATE")) return data; },
        USER_UPDATE(data) { if (declutterPayload(data, "USER_UPDATE")) return data; },
        PRESENCE_UPDATE(data) { if (declutterPayload(data, "PRESENCE_UPDATE")) return data; },
    },
});
