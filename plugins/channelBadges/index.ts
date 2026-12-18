import { definePluginSettings } from "@api/Settings";
import { registerStyle, unregisterStyle } from "@api/Styles";
import { Devs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

const STYLE_ID = "channel-badges";
const CHANNEL_BADGES_CSS = `
.channel-badge {
    margin-left: 0.2rem;
    padding: 2px 8px;
    border-radius: 20px;
    font-size: 12px;
    font-weight: bold;
    display: inline-block;
    color: var(--white);
    order: 2;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
    text-align: center;
}
.badge-container { display: flex; gap: 0.1rem; align-items: center; margin-left: 0.2rem; order: 2; }
.channel-badge-text, .channel-badge-rules, .channel-badge-stage, .channel-badge-media, .channel-badge-forum { background-color: #5865f2; }
.channel-badge-voice { background-color: #3ba55d; }
.channel-badge-category { background-color: #4f545c; }
.channel-badge-directory, .channel-badge-announcement, .channel-badge-announcement-channel { background-color: #faa61a; }
.channel-badge-thread, .channel-badge-public-thread, .channel-badge-announcement-thread, .channel-badge-private-thread { background-color: #7289da; }
.channel-badge-nsfw { background-color: #e91e63; }
.channel-badge-locked { background-color: #b9bbbe; }
.channel-badge-unknown { background-color: #747f8d; }
`.trim();

const settings = definePluginSettings({
    oneBadgePerChannel: { type: OptionType.BOOLEAN, default: false, description: "Show only one badge per channel", restartNeeded: true },
    showTextBadge: { type: OptionType.BOOLEAN, default: true, description: "Show Text badge", restartNeeded: true },
    showVoiceBadge: { type: OptionType.BOOLEAN, default: true, description: "Show Voice badge", restartNeeded: true },
    showCategoryBadge: { type: OptionType.BOOLEAN, default: true, description: "Show Category badge", restartNeeded: true },
    showDirectoryBadge: { type: OptionType.BOOLEAN, default: true, description: "Show Directory badge", restartNeeded: true },
    showAnnouncementThreadBadge: { type: OptionType.BOOLEAN, default: true, description: "Show Announcement Thread badge", restartNeeded: true },
    showPublicThreadBadge: { type: OptionType.BOOLEAN, default: true, description: "Show Public Thread badge", restartNeeded: true },
    showPrivateThreadBadge: { type: OptionType.BOOLEAN, default: true, description: "Show Private Thread badge", restartNeeded: true },
    showStageBadge: { type: OptionType.BOOLEAN, default: true, description: "Show Stage badge", restartNeeded: true },
    showAnnouncementBadge: { type: OptionType.BOOLEAN, default: true, description: "Show Announcement badge", restartNeeded: true },
    showForumBadge: { type: OptionType.BOOLEAN, default: true, description: "Show Forum badge", restartNeeded: true },
    showMediaBadge: { type: OptionType.BOOLEAN, default: true, description: "Show Media badge", restartNeeded: true },
    showNSFWBadge: { type: OptionType.BOOLEAN, default: true, description: "Show NSFW badge", restartNeeded: true },
    showLockedBadge: { type: OptionType.BOOLEAN, default: true, description: "Show Locked badge", restartNeeded: true },
    showRulesBadge: { type: OptionType.BOOLEAN, default: true, description: "Show Rules badge", restartNeeded: true },
    showUnknownBadge: { type: OptionType.BOOLEAN, default: true, description: "Show Unknown badge", restartNeeded: true },

    textBadgeLabel: { type: OptionType.STRING, default: "Text", description: "Text badge label", restartNeeded: true },
    voiceBadgeLabel: { type: OptionType.STRING, default: "Voice", description: "Voice badge label", restartNeeded: true },
    categoryBadgeLabel: { type: OptionType.STRING, default: "Category", description: "Category badge label", restartNeeded: true },
    announcementBadgeLabel: { type: OptionType.STRING, default: "News", description: "Announcement badge label", restartNeeded: true },
    announcementThreadBadgeLabel: { type: OptionType.STRING, default: "News Thread", description: "Announcement Thread badge label", restartNeeded: true },
    publicThreadBadgeLabel: { type: OptionType.STRING, default: "Thread", description: "Public Thread badge label", restartNeeded: true },
    privateThreadBadgeLabel: { type: OptionType.STRING, default: "Private Thread", description: "Private Thread badge label", restartNeeded: true },
    stageBadgeLabel: { type: OptionType.STRING, default: "Stage", description: "Stage badge label", restartNeeded: true },
    directoryBadgeLabel: { type: OptionType.STRING, default: "Directory", description: "Directory badge label", restartNeeded: true },
    forumBadgeLabel: { type: OptionType.STRING, default: "Forum", description: "Forum badge label", restartNeeded: true },
    mediaBadgeLabel: { type: OptionType.STRING, default: "Media", description: "Media badge label", restartNeeded: true },
    nsfwBadgeLabel: { type: OptionType.STRING, default: "NSFW", description: "NSFW badge label", restartNeeded: true },
    lockedBadgeLabel: { type: OptionType.STRING, default: "Locked", description: "Locked badge label", restartNeeded: true },
    rulesBadgeLabel: { type: OptionType.STRING, default: "Rules", description: "Rules badge label", restartNeeded: true },
    unknownBadgeLabel: { type: OptionType.STRING, default: "Unknown", description: "Unknown badge label", restartNeeded: true },

    textBadgeColor: { type: OptionType.STRING, default: "", description: "Text badge color", restartNeeded: true },
    voiceBadgeColor: { type: OptionType.STRING, default: "", description: "Voice badge color", restartNeeded: true },
    categoryBadgeColor: { type: OptionType.STRING, default: "", description: "Category badge color", restartNeeded: true },
    announcementBadgeColor: { type: OptionType.STRING, default: "", description: "Announcement badge color", restartNeeded: true },
    announcementThreadBadgeColor: { type: OptionType.STRING, default: "", description: "Announcement Thread badge color", restartNeeded: true },
    publicThreadBadgeColor: { type: OptionType.STRING, default: "", description: "Public Thread badge color", restartNeeded: true },
    privateThreadBadgeColor: { type: OptionType.STRING, default: "", description: "Private Thread badge color", restartNeeded: true },
    stageBadgeColor: { type: OptionType.STRING, default: "", description: "Stage badge color", restartNeeded: true },
    directoryBadgeColor: { type: OptionType.STRING, default: "", description: "Directory badge color", restartNeeded: true },
    forumBadgeColor: { type: OptionType.STRING, default: "", description: "Forum badge color", restartNeeded: true },
    mediaBadgeColor: { type: OptionType.STRING, default: "", description: "Media badge color", restartNeeded: true },
    nsfwBadgeColor: { type: OptionType.STRING, default: "", description: "NSFW badge color", restartNeeded: true },
    lockedBadgeColor: { type: OptionType.STRING, default: "", description: "Locked badge color", restartNeeded: true },
    rulesBadgeColor: { type: OptionType.STRING, default: "", description: "Rules badge color", restartNeeded: true },
    unknownBadgeColor: { type: OptionType.STRING, default: "", description: "Unknown badge color", restartNeeded: true },
});

const cleanups: (() => void)[] = [];

definePlugin({
    name: "ChannelBadges",
    description: "Adds badges to channels based on their type",
    tags: ["Appearance", "Customisation", "Servers"],
    authors: [Devs.creations, Devs.thororen],
    settings,

    start() {
        registerStyle(STYLE_ID, CHANNEL_BADGES_CSS);
    },

    stop() {
        while (cleanups.length) cleanups.pop()?.();
        unregisterStyle(STYLE_ID);
    },
});
