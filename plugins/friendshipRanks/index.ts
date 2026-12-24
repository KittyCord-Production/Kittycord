import { BadgePosition } from "@api/Badges";
import { addMessageDecoration } from "@api/MessageDecorations";
import { definePluginSettings } from "@api/Settings";
import { RelationshipStore } from "@api/Stores";
import { SITE_URL } from "@utils/branding";
import { Devs, EquicordDevs } from "@utils/constants";
import { openModal } from "@utils/modal";
import definePlugin, { OptionType } from "@utils/types";

const settings = definePluginSettings({
    showFriendsInChat: {
        type: OptionType.BOOLEAN,
        description: "Show a friend icon on messages from friends.",
        default: false,
        onChange() {
            syncFriendBadges();
        },
    },
});

interface RankInfo {
    title: string;
    description: string;
    requirement: number;
    iconSrc: string;
}

const RANKS: RankInfo[] = [
    {
        title: "Sprout",
        description: "Your friendship is just starting",
        requirement: 0,
        iconSrc: `${SITE_URL}/assets/plugins/friendshipRanks/sprout.png`,
    },
    {
        title: "Blooming",
        description: "Your friendship is getting there! (1 Month)",
        requirement: 30,
        iconSrc: `${SITE_URL}/assets/plugins/friendshipRanks/blooming.png`,
    },
    {
        title: "Burning",
        description: "Your friendship has reached terminal velocity (3 Months)",
        requirement: 90,
        iconSrc: `${SITE_URL}/assets/plugins/friendshipRanks/burning.png`,
    },
    {
        title: "Fighter",
        description: "Your friendship is strong (6 Months)",
        requirement: 182.5,
        iconSrc: `${SITE_URL}/assets/plugins/friendshipRanks/fighter.png`,
    },
    {
        title: "Star",
        description: "Your friendship has been going on for a WHILE (1 Year)",
        requirement: 365,
        iconSrc: `${SITE_URL}/assets/plugins/friendshipRanks/star.png`,
    },
    {
        title: "Royal",
        description: "Your friendship has gone through thick and thin- a whole 2 years!",
        requirement: 730,
        iconSrc: `${SITE_URL}/assets/plugins/friendshipRanks/royal.png`,
    },
    {
        title: "Besties",
        description: "How do you even manage this??? (5 Years)",
        requirement: 1826.25,
        iconSrc: `${SITE_URL}/assets/plugins/friendshipRanks/besties.png`,
    },
];

function daysSince(dateString: string): number {
    return Math.floor((Date.now() - new Date(dateString).getTime()) / 86_400_000);
}

const cleanups: (() => void)[] = [];
let started = false;

function openRankModal(rank: RankInfo): void {
    openModal({
        title: rank.title,
        size: "sm",
        body: {
            type: "stack",
            gap: 8,
            align: "center",
            children: [
                { type: "image", src: rank.iconSrc, size: 48, radius: 0 },
                { type: "text", text: rank.description },
            ],
        },
    });
}

function shouldShowBadge(userId: string, requirement: number, index: number): boolean {
    const rel = RelationshipStore.getRelationship(userId);
    if (rel?.type !== 1) return false;

    const days = daysSince(rel.since);

    if (RANKS[index + 1] == null) return days > requirement;

    return days > requirement && days < RANKS[index + 1].requirement;
}

function syncFriendBadges(): void {
    while (cleanups.length) cleanups.pop()?.();
    if (!started) return;
    for (const rel of RelationshipStore.getFriends()) {
        if (!rel?.id) continue;
        const friendId = String(rel.id);
        if (settings.store.showFriendsInChat) {
            cleanups.push(
                addMessageDecoration(
                    `friendship-rank-icon-${friendId}`,
                    {
                        icon: "icons/Friends.svg",
                        label: "Friend",
                        tooltip: "Friend",
                        iconOnly: true,
                        authorId: friendId,
                    },
                    friendId,
                ),
            );
        }
    }
}

definePlugin({
    name: "FriendshipRanks",
    description: "Adds badges showcasing how long you have been friends with a user for",
    tags: ["Friends"],
    authors: [Devs.Samwich, EquicordDevs.lucabeyer],
    settings,

    userProfileBadges: RANKS.map((rank, index) => ({
        id: `friendship_ranks_badge_${index}`,
        description: rank.title,
        iconSrc: rank.iconSrc,
        style: "round" as const,
        position: BadgePosition.END,
        onClick: () => openRankModal(rank),
        shouldShow: ({ userId }) => shouldShowBadge(userId, rank.requirement, index),
    })),

    start() {
        started = true;
        syncFriendBadges();
    },

    stop() {
        started = false;
        while (cleanups.length) cleanups.pop()?.();
    },

    gateway: {
        READY() {
            syncFriendBadges();
        },
        RELATIONSHIP_ADD() {
            syncFriendBadges();
        },
        RELATIONSHIP_UPDATE() {
            syncFriendBadges();
        },
        RELATIONSHIP_REMOVE() {
            syncFriendBadges();
        },
    },
});
