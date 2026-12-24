import { isPluginEnabled } from "@api/PluginManager";
import { definePluginSettings, migratePluginSetting } from "@api/Settings";
import { UserStore } from "@api/Stores";
import { registerStyle } from "@api/Styles";
import { Devs, EquicordDevs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

migratePluginSetting("Declutter", "removeShopAboveDms", "removeShopAboveDM");
migratePluginSetting("Declutter", "removeQuestsAboveDms", "removeQuestsAboveDM");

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
        render(): Equicord.UiNode { return sectionHeader("User Profile"); },
    },
    removeAvatarDecoration: {
        type: OptionType.BOOLEAN,
        description: "Remove avatar decorations. This is/will be disabled if Decor is enabled.",
        default: false,
        restartNeeded: true,
        disabled: () => isPluginEnabled("Decor"),
    },
    removeNameplate: {
        type: OptionType.BOOLEAN,
        description: "Remove nameplates.",
        default: true,
        restartNeeded: true,
        onChange: updateStyles,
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
        onChange: updateStyles,
    },
    removeClanTag: {
        type: OptionType.BOOLEAN,
        description: "Remove clan tags.",
        default: true,
        restartNeeded: true,
        onChange: updateStyles,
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
        onChange: updateStyles,
    },
    accessibilityNotice: {
        type: OptionType.COMPONENT,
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
        render(): Equicord.UiNode { return sectionHeader("Above Friends/DMs List"); },
    },
    removeShopAboveDms: {
        type: OptionType.BOOLEAN,
        description: "Remove shops above DMs list.",
        default: false,
        restartNeeded: true,
        onChange: updateStyles,
    },
    removeQuestsAboveDms: {
        type: OptionType.BOOLEAN,
        description: "Remove quests above DMs list.",
        default: false,
        restartNeeded: true,
        onChange: updateStyles,
    },
    removeLibraryAboveDms: {
        type: OptionType.BOOLEAN,
        description: "Remove library above DMs list.",
        default: false,
        restartNeeded: true,
        onChange: updateStyles,
    },
    removeFamilyCenterAboveDms: {
        type: OptionType.BOOLEAN,
        description: "Remove family center above DMs list.",
        default: false,
        restartNeeded: true,
        onChange: updateStyles,
    },
    miscHeader: {
        type: OptionType.COMPONENT,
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
        onChange: updateStyles,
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
        onChange: updateStyles,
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
        onChange: updateStyles,
    },
    removeAccountPopoutOrbs: {
        type: OptionType.BOOLEAN,
        description: "Remove orbs from the account popout.",
        default: false,
        restartNeeded: true,
        onChange: updateStyles,
    },
    removeInvisibleWarning: {
        type: OptionType.BOOLEAN,
        description: "Remove the invisible status warning from the account popout.",
        default: false,
        restartNeeded: true,
        onChange: updateStyles,
    },
});

let removeStyle: (() => void) | undefined;

function updateStyles() {
    const options = settings.store;
    const hidden = [
        options.removeNameplate && "#dm-plate",
        options.removeClanTag && "#dm-tag, #friend-tag, #mf-tag",
        options.removeShopAboveDms && "#dm-nitro-row, #dm-shop-row, #dm-shop-row-item",
        options.removeQuestsAboveDms && "#dm-quests",
        options.removeLibraryAboveDms && "#dm-library-link",
        options.removeFamilyCenterAboveDms && "#dm-family-center-link",
        options.removeInvisibleWarning && "#acct-status-caution",
        options.removeAudioMenus && "#mute-chevron, #deafen-chevron",
        options.removeAccountPopoutBadges && options.removeAccountPopoutOrbs && "#account-inventory-menu",
        options.removeAccountPopoutBadges && "#account-badges-list-item",
        options.removeAccountPopoutOrbs && "#account-orbs-list-item",
    ].filter(Boolean);
    removeStyle?.();
    const rules = hidden.length ? [hidden.join(", ") + " { display: none; }"] : [];
    // Keep native layout nodes mounted. Removing the gift node breaks composer prepaint.
    const collapsed = "{ opacity: 0; width: 0px; max-width: 0px; pointer-events: none; }";
    if (options.removeGiftButton) rules.push("#composer-scroller > * > * > * > * > #mana-node " + collapsed);
    if (options.removeProfileFrame) {
        // The full profile draws a separate frame over the banner and outside the card.
        rules.push("#profile-modal #profile-frame-overlay { transform: translateY(-200%); }");
        rules.push("#profile-modal > * > * > #el > #el > #el { overflow: hidden; }");
    }
    if (options.removeClanTag) {
        rules.push("#member-tag, #profile-tag " + collapsed);
        for (const parent of ["#msg", "#profile-modal #el > * >"]) {
            rules.push(`${parent} #mana-tracked-hover, ${parent} #el[data-native-hover-content] ` + collapsed);
        }
    }
    if (options.removeNameplate) rules.push("#member-list #el[data-native-absolute] { opacity: 0; }");
    if (options.removeNameplate) rules.push("#account-row > #el[data-native-absolute] { opacity: 0; }");
    if (options.alwaysShowUsername) {
        const username = UserStore.getCurrentUser()?.username;
        if (username) rules.push(`#account-trigger #mana-node { content: ${JSON.stringify(username)}; }`);
    }
    removeStyle = rules.length ? registerStyle("declutter", rules.join("\n")) : undefined;
}

definePlugin({
    name: "Declutter",
    description: "Cleans up Discord by removing non-essential UI elements like profile effects, shop tabs, boosts, and more.",
    tags: ["Appearance", "Customisation"],
    authors: [EquicordDevs.Leon135, Devs.prism, Devs.Kyuuhachi, Devs.SomeAspy],
    settings,

    start() {
        if (isPluginEnabled("Decor") && settings.store.removeAvatarDecoration) settings.store.removeAvatarDecoration = false;
        updateStyles();
    },

    stop() {
        removeStyle?.();
        removeStyle = undefined;
    },

    gateway: {
        READY: updateStyles,
        USER_UPDATE: updateStyles,
    },
});
