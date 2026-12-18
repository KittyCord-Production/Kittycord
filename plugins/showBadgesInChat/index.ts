import { definePluginSettings } from "@api/Settings";
import { Devs, EquicordDevs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

type BadgeGroupKey =
    | "EquicordDonor"
    | "EquicordContributor"
    | "VencordDonor"
    | "VencordContributor"
    | "DiscordProfile"
    | "DiscordNitro";

interface BadgeGroupMeta {
    key: BadgeGroupKey;
    label: string;
    showKey:
        | "showEquicordDonor"
        | "showEquicordContributor"
        | "showVencordDonor"
        | "showVencordContributor"
        | "showDiscordProfile"
        | "showDiscordNitro";
    posKey:
        | "EquicordDonorPosition"
        | "EquicordContributorPosition"
        | "VencordDonorPosition"
        | "VencordContributorPosition"
        | "DiscordProfilePosition"
        | "DiscordNitroPosition";
}

const BADGE_GROUPS: readonly BadgeGroupMeta[] = [
    { key: "EquicordDonor", label: "Kittycord Donor badges", showKey: "showEquicordDonor", posKey: "EquicordDonorPosition" },
    { key: "EquicordContributor", label: "Kittycord Contributor badge", showKey: "showEquicordContributor", posKey: "EquicordContributorPosition" },
    { key: "VencordDonor", label: "Kittycord Donor badges", showKey: "showVencordDonor", posKey: "VencordDonorPosition" },
    { key: "VencordContributor", label: "Kittycord Contributor badge", showKey: "showVencordContributor", posKey: "VencordContributorPosition" },
    { key: "DiscordProfile", label: "Discord Profile badges", showKey: "showDiscordProfile", posKey: "DiscordProfilePosition" },
    { key: "DiscordNitro", label: "Discord Nitro badge", showKey: "showDiscordNitro", posKey: "DiscordNitroPosition" },
];

function getSortedBadgeGroups(): BadgeGroupMeta[] {
    return [...BADGE_GROUPS].sort((a, b) => Number(settings.store[a.posKey] ?? 0) - Number(settings.store[b.posKey] ?? 0));
}

function moveBadgeGroup(key: BadgeGroupKey, delta: -1 | 1): void {
    const ordered = getSortedBadgeGroups();
    const idx = ordered.findIndex(g => g.key === key);
    const target = idx + delta;
    if (idx < 0 || target < 0 || target >= ordered.length) return;
    const [moved] = ordered.splice(idx, 1);
    ordered.splice(target, 0, moved);
    ordered.forEach((group, position) => {
        settings.store[group.posKey] = position;
    });
}

const settings = definePluginSettings({
    showEquicordDonor: {
        type: OptionType.BOOLEAN,
        description: "Enable to show Kittycord Donor badges in chat.",
        hidden: true,
        default: true,
    },
    EquicordDonorPosition: {
        type: OptionType.NUMBER,
        description: "The position of the Kittycord Donor badges.",
        hidden: true,
        default: 0,
    },
    showEquicordContributor: {
        type: OptionType.BOOLEAN,
        description: "Enable to show Kittycord Contributor badges in chat.",
        hidden: true,
        default: true,
    },
    EquicordContributorPosition: {
        type: OptionType.NUMBER,
        description: "The position of the Kittycord Contributor badge.",
        hidden: true,
        default: 1,
    },
    showVencordDonor: {
        type: OptionType.BOOLEAN,
        description: "Enable to show Kittycord donor badges in chat.",
        hidden: true,
        default: true,
    },
    VencordDonorPosition: {
        type: OptionType.NUMBER,
        description: "The position of the Kittycord Donor badges.",
        hidden: true,
        default: 4,
    },
    showVencordContributor: {
        type: OptionType.BOOLEAN,
        description: "Enable to show Kittycord contributor badges in chat.",
        hidden: true,
        default: true,
    },
    VencordContributorPosition: {
        type: OptionType.NUMBER,
        description: "The position of the Kittycord Contributor badge.",
        hidden: true,
        default: 5,
    },
    showDiscordProfile: {
        type: OptionType.BOOLEAN,
        description: "Enable to show Discord profile badges in chat.",
        hidden: true,
        default: true,
    },
    DiscordProfilePosition: {
        type: OptionType.NUMBER,
        description: "The position of the Discord profile badges.",
        hidden: true,
        default: 6,
    },
    showDiscordNitro: {
        type: OptionType.BOOLEAN,
        description: "Enable to show Discord Nitro badges in chat.",
        hidden: true,
        default: true,
    },
    DiscordNitroPosition: {
        type: OptionType.NUMBER,
        description: "The position of the Discord Nitro badge.",
        hidden: true,
        default: 7,
    },
    badgeSettings: {
        type: OptionType.COMPONENT,
        description: "Setup badge layout and visibility",
        render(): Equicord.UiNode {
            const ordered = getSortedBadgeGroups();
            return {
                type: "stack",
                gap: 6,
                children: [
                    {
                        type: "text",
                        text: "Toggle and reorder badge categories displayed beside message authors in chat.",
                        color: "muted",
                    },
                    ...ordered.map((group, index): Equicord.UiNode => ({
                        type: "row",
                        gap: 6,
                        justify: "between",
                        children: [
                            {
                                type: "switch",
                                id: `toggle-${group.key}`,
                                label: group.label,
                                value: Boolean(settings.store[group.showKey]),
                                action: `toggle:${group.key}`,
                            },
                            {
                                type: "row",
                                gap: 4,
                                children: [
                                    {
                                        type: "button",
                                        id: `up-${group.key}`,
                                        label: "Up",
                                        tooltip: `Move ${group.label} up`,
                                        icon: "icons/ChevronSmallUp.svg",
                                        size: "small",
                                        variant: "secondary",
                                        disabled: index === 0,
                                        action: `up:${group.key}`,
                                    },
                                    {
                                        type: "button",
                                        id: `down-${group.key}`,
                                        label: "Down",
                                        tooltip: `Move ${group.label} down`,
                                        icon: "icons/ChevronSmallDown.svg",
                                        size: "small",
                                        variant: "secondary",
                                        disabled: index === ordered.length - 1,
                                        action: `down:${group.key}`,
                                    },
                                ],
                            },
                        ],
                    })),
                ],
            };
        },
        onAction(action: string) {
            const [verb, key] = action.split(":") as [string, BadgeGroupKey | undefined];
            const group = BADGE_GROUPS.find(g => g.key === key);
            if (!group) return;
            if (verb === "toggle") settings.store[group.showKey] = !settings.store[group.showKey];
            else if (verb === "up") moveBadgeGroup(group.key, -1);
            else if (verb === "down") moveBadgeGroup(group.key, 1);
        },
    },
});

definePlugin({
    name: "ShowBadgesInChat",
    description: "Shows the message author's badges beside their name in chat.",
    tags: ["Appearance", "Chat"],
    authors: [Devs.Inbestigator, EquicordDevs.KrystalSkull],
    settings,
});
