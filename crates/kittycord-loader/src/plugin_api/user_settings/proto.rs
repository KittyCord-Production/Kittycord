use serde_json::{Value, json};

use crate::api::local_net::base64_encode;
use crate::bridge::b64_decode;

#[derive(Clone, Copy)]
enum Kind {
    Bool,
    U32,
    I32,
    U64,
    I64,
    Fixed64,
    F32,
    Str,
    Bytes,
    Enum,
    Msg(&'static [Field]),
    Map(&'static Kind, &'static Kind),
    Wrap(&'static Kind),
}

struct Field {
    name: &'static str,
    number: u32,
    kind: Kind,
    repeated: bool,
    default: &'static str,
}

const fn field(name: &'static str, number: u32, kind: Kind) -> Field {
    Field {
        name,
        number,
        kind,
        repeated: false,
        default: "",
    }
}

const fn repeated(name: &'static str, number: u32, kind: Kind) -> Field {
    Field {
        name,
        number,
        kind,
        repeated: true,
        default: "",
    }
}

const fn default(name: &'static str, number: u32, kind: Kind, default: &'static str) -> Field {
    Field {
        name,
        number,
        kind,
        repeated: false,
        default,
    }
}

const BOOL_VALUE: Kind = Kind::Wrap(&Kind::Bool);
const STRING_VALUE: Kind = Kind::Wrap(&Kind::Str);
const U32_VALUE: Kind = Kind::Wrap(&Kind::U32);
const U64_VALUE: Kind = Kind::Wrap(&Kind::U64);
const I32_VALUE: Kind = Kind::Wrap(&Kind::I32);
const I64_VALUE: Kind = Kind::Wrap(&Kind::I64);
const F32_VALUE: Kind = Kind::Wrap(&Kind::F32);

const TIMESTAMP: &[Field] = &[field("seconds", 1, Kind::I64), field("nanos", 2, Kind::I32)];

const LABS_SETTINGS: &[Field] = &[field("labs", 1, Kind::Map(&Kind::Str, &Kind::Msg(LAB_SETTINGS)))];

const LAB_SETTINGS: &[Field] = &[field("seenAt", 1, Kind::U64)];

const CONJURE_SETTINGS: &[Field] = &[field(
    "projects",
    1,
    Kind::Map(&Kind::Fixed64, &Kind::Msg(CONJURE_PROJECT_SETTINGS)),
)];

const CONJURE_PROJECT_SETTINGS: &[Field] = &[field("muted", 1, Kind::Bool), field("sidebarDismissedAt", 2, Kind::U64)];

const APP_VERSION_SETTINGS: &[Field] = &[field("isUsingOutdatedMobileVersion", 1, Kind::Bool)];

const IN_APP_FEEDBACK_SETTINGS: &[Field] = &[field(
    "inAppFeedbackStates",
    1,
    Kind::Map(&Kind::I32, &Kind::Msg(IN_APP_FEEDBACK_STATE)),
)];

const IN_APP_FEEDBACK_STATE: &[Field] = &[
    field("lastImpressionTime", 1, U64_VALUE),
    field("optOutExpiryTime", 2, U64_VALUE),
];

const ADS_SETTINGS: &[Field] = &[field("alwaysDeliver", 1, Kind::Bool)];

const ALL_APPLICATION_SETTINGS: &[Field] = &[field(
    "appSettings",
    1,
    Kind::Map(&Kind::Fixed64, &Kind::Msg(APPLICATION_SETTINGS)),
)];

const APPLICATION_SETTINGS: &[Field] = &[
    field("appDmSettings", 1, Kind::Msg(APPLICATION_DM_SETTINGS)),
    field("appSharingSettings", 2, Kind::Msg(APPLICATION_SHARING_SETTINGS)),
    field("serverWidgetUpsellDismissed", 3, Kind::Bool),
];

const APPLICATION_SHARING_SETTINGS: &[Field] = &[field("disableApplicationActivitySharing", 1, Kind::Bool)];

const APPLICATION_DM_SETTINGS: &[Field] = &[field("allowMobilePush", 2, Kind::Bool)];

const ICYMI_SETTINGS: &[Field] = &[field("feedGeneratedAt", 1, Kind::Fixed64)];

const SAFETY_SETTINGS: &[Field] = &[
    field("safetySettingsPreset", 1, Kind::Enum),
    field("ignoreProfileSpeedbumpDisabled", 2, Kind::Bool),
    field("spendingLimitSettings", 3, Kind::Msg(SPENDING_LIMIT_SETTINGS)),
    field("subscriptionPurchasesAllowed", 4, BOOL_VALUE),
    field("dmFriendsOnlyOverride", 5, BOOL_VALUE),
    field("profileVisibilityOverride", 6, Kind::Enum),
];

const SPENDING_LIMIT_SETTINGS: &[Field] = &[field("oneTimePurchaseLimit", 1, Kind::Msg(SPENDING_LIMIT))];

const SPENDING_LIMIT: &[Field] = &[field("amount", 1, Kind::U64), field("currency", 2, Kind::Str)];

const FOR_LATER_SETTINGS: &[Field] = &[field("currentTab", 1, Kind::Enum)];

const CLIPS_SETTINGS: &[Field] = &[default("allowVoiceRecording", 1, BOOL_VALUE, "true")];

const BROADCAST_SETTINGS: &[Field] = &[
    field("allowFriends", 1, BOOL_VALUE),
    repeated("allowedGuildIds", 2, Kind::Fixed64),
    repeated("allowedUserIds", 3, Kind::Fixed64),
    field("autoBroadcast", 4, BOOL_VALUE),
];

const COMMUNITIES_SETTINGS: &[Field] = &[default("disableHomeAutoNav", 1, BOOL_VALUE, "false")];

const AUDIO_SETTINGS: &[Field] = &[
    field("user", 1, Kind::Map(&Kind::Fixed64, &Kind::Msg(AUDIO_CONTEXT_SETTING))),
    field(
        "stream",
        2,
        Kind::Map(&Kind::Fixed64, &Kind::Msg(AUDIO_CONTEXT_SETTING)),
    ),
];

const AUDIO_CONTEXT_SETTING: &[Field] = &[
    field("muted", 1, Kind::Bool),
    field("volume", 2, Kind::F32),
    field("modifiedAt", 3, Kind::Fixed64),
    field("soundboardMuted", 4, Kind::Bool),
    field("soundboardMutedUntilMs", 5, Kind::Fixed64),
];

const FAVORITES: &[Field] = &[
    field(
        "favoriteChannels",
        1,
        Kind::Map(&Kind::Fixed64, &Kind::Msg(FAVORITE_CHANNEL)),
    ),
    field("muted", 2, Kind::Bool),
    field("guildVisible", 3, BOOL_VALUE),
    field("autoAddJoinedThreads", 4, Kind::Bool),
    field("pruneInactiveThreads", 5, BOOL_VALUE),
    field("pruneInactiveThreadsDays", 6, Kind::U32),
    field("pruneAllFavoritedThreads", 7, Kind::Bool),
    field("autoAddJoinedThreadsPerGuild", 8, Kind::Bool),
];

const FAVORITE_CHANNEL: &[Field] = &[
    field("nickname", 1, Kind::Str),
    field("type", 2, Kind::Enum),
    field("position", 3, Kind::U32),
    field("parentId", 4, Kind::Fixed64),
    field("channelType", 5, U32_VALUE),
    field("collapsed", 6, Kind::Bool),
];

const GUILD_FOLDERS: &[Field] = &[
    repeated("folders", 1, Kind::Msg(GUILD_FOLDER)),
    repeated("guildPositions", 2, Kind::Fixed64),
];

const GUILD_FOLDER: &[Field] = &[
    repeated("guildIds", 1, Kind::Fixed64),
    field("id", 2, I64_VALUE),
    field("name", 3, STRING_VALUE),
    field("color", 4, U64_VALUE),
];

const APPEARANCE_SETTINGS: &[Field] = &[
    field("theme", 1, Kind::Enum),
    field("developerMode", 2, Kind::Bool),
    field("clientThemeSettings", 3, Kind::Msg(CLIENT_THEME_SETTINGS)),
    field("mobileRedesignDisabled", 4, Kind::Bool),
    field("channelListLayout", 6, STRING_VALUE),
    field("messagePreviews", 7, STRING_VALUE),
    default("searchResultExactCountEnabled", 8, BOOL_VALUE, "false"),
    field("timestampHourCycle", 9, Kind::Enum),
    default("happeningNowCardsDisabled", 10, BOOL_VALUE, "false"),
    field("launchPadMode", 11, Kind::Enum),
    field("uiDensity", 12, Kind::Enum),
    field("swipeRightToLeftMode", 13, Kind::Enum),
    field("defaultGuildThemePreference", 14, Kind::Enum),
    field("darkSidebar", 15, Kind::Bool),
];

const CLIENT_THEME_SETTINGS: &[Field] = &[
    field("backgroundGradientPresetId", 2, U32_VALUE),
    field("customUserThemeSettings", 4, Kind::Msg(CUSTOM_USER_THEME_SETTINGS)),
];

const CUSTOM_USER_THEME_SETTINGS: &[Field] = &[
    repeated("colors", 1, Kind::Str),
    repeated("gradientColorStops", 2, Kind::F32),
    field("gradientAngle", 3, Kind::I32),
    field("baseMix", 4, Kind::I32),
];

const LOCALIZATION_SETTINGS: &[Field] = &[
    default("locale", 1, STRING_VALUE, "\"en-US\""),
    field("timezoneOffset", 2, I32_VALUE),
    field("timezoneName", 3, STRING_VALUE),
];

const STATUS_SETTINGS: &[Field] = &[
    field("status", 1, STRING_VALUE),
    field("customStatus", 2, Kind::Msg(CUSTOM_STATUS)),
    default("showCurrentGame", 3, BOOL_VALUE, "true"),
    field("statusExpiresAtMs", 4, Kind::Fixed64),
    field("statusCreatedAtMs", 5, U64_VALUE),
];

const CUSTOM_STATUS: &[Field] = &[
    field("text", 1, Kind::Str),
    field("emojiId", 2, Kind::Fixed64),
    field("emojiName", 3, Kind::Str),
    field("expiresAtMs", 4, Kind::Fixed64),
    field("createdAtMs", 5, Kind::Fixed64),
    field("label", 6, STRING_VALUE),
];

const GAME_LIBRARY_SETTINGS: &[Field] = &[
    default("installShortcutDesktop", 1, BOOL_VALUE, "false"),
    default("installShortcutStartMenu", 2, BOOL_VALUE, "true"),
    default("disableGamesTab", 3, BOOL_VALUE, "false"),
];

const DEBUG_SETTINGS: &[Field] = &[default("rtcPanelShowVoiceStates", 1, BOOL_VALUE, "false")];

const PRIVACY_SETTINGS: &[Field] = &[
    default("allowActivityPartyPrivacyFriends", 1, BOOL_VALUE, "true"),
    default("allowActivityPartyPrivacyVoiceChannel", 2, BOOL_VALUE, "true"),
    repeated("restrictedGuildIds", 3, Kind::Fixed64),
    field("defaultGuildsRestricted", 4, Kind::Bool),
    field("allowAccessibilityDetection", 7, Kind::Bool),
    default("detectPlatformAccounts", 8, BOOL_VALUE, "true"),
    default("passwordless", 9, BOOL_VALUE, "true"),
    default("contactSyncEnabled", 10, BOOL_VALUE, "false"),
    field("friendSourceFlags", 11, U32_VALUE),
    field("friendDiscoveryFlags", 12, U32_VALUE),
    repeated("activityRestrictedGuildIds", 13, Kind::Fixed64),
    field("defaultGuildsActivityRestricted", 14, Kind::Enum),
    repeated("activityJoiningRestrictedGuildIds", 15, Kind::Fixed64),
    repeated("messageRequestRestrictedGuildIds", 16, Kind::Fixed64),
    default("defaultMessageRequestRestricted", 17, BOOL_VALUE, "false"),
    default("dropsOptedOut", 18, BOOL_VALUE, "false"),
    field("nonSpamRetrainingOptIn", 19, BOOL_VALUE),
    default("familyCenterEnabled", 20, BOOL_VALUE, "true"),
    default("familyCenterEnabledV2", 21, BOOL_VALUE, "false"),
    field("hideLegacyUsername", 22, BOOL_VALUE),
    default("inappropriateConversationWarnings", 23, BOOL_VALUE, "true"),
    default("recentGamesEnabled", 24, BOOL_VALUE, "true"),
    field("guildsLeaderboardOptOutDefault", 25, Kind::Enum),
    default("allowGameFriendDmsInDiscord", 26, BOOL_VALUE, "true"),
    default("defaultGuildsRestrictedV2", 27, BOOL_VALUE, "false"),
    field("slayerSdkReceiveDmsInGame", 28, Kind::Enum),
    field("defaultGuildsActivityRestrictedV2", 29, Kind::Enum),
    default("quests3pDataOptedOut", 30, BOOL_VALUE, "false"),
    default("showLocalTime", 31, BOOL_VALUE, "true"),
    field("profileVisibility", 32, Kind::Enum),
    default("hideFriendRequestNotes", 33, BOOL_VALUE, "false"),
    repeated("adTopicOptOuts", 34, Kind::Enum),
    field("swpMessagePromotionOptedOut", 35, BOOL_VALUE),
    field("personalAccessOptedOut", 36, BOOL_VALUE),
    field("dmFriendsOnly", 37, BOOL_VALUE),
];

const NOTIFICATION_SETTINGS: &[Field] = &[
    default("showInAppNotifications", 1, BOOL_VALUE, "true"),
    default("notifyFriendsOnGoLive", 2, BOOL_VALUE, "false"),
    field("notificationCenterAckedBeforeId", 3, Kind::Fixed64),
    field("enableBurstReactionNotifications", 4, BOOL_VALUE),
    default("quietMode", 5, BOOL_VALUE, "false"),
    field("focusModeExpiresAtMs", 6, Kind::Fixed64),
    field("reactionNotifications", 7, Kind::Enum),
    field("gameActivityNotifications", 8, Kind::Enum),
    field("customStatusPushNotifications", 9, Kind::Enum),
    field("gameActivityExcludeSteamNotifications", 10, BOOL_VALUE),
    default("enableVoiceActivityNotifications", 11, BOOL_VALUE, "true"),
    default("enableFriendOnlineNotifications", 12, BOOL_VALUE, "true"),
    default("enableUserResurrectionNotifications", 13, BOOL_VALUE, "true"),
    default("enableFriendAnniversaryNotifications", 14, BOOL_VALUE, "true"),
    default("enableGameUpdateNotifications", 15, BOOL_VALUE, "true"),
    default("enableProfileUpdatesNotifications", 16, BOOL_VALUE, "true"),
    default("enableServerTrendingNotifications", 17, BOOL_VALUE, "true"),
    default("enableDmReplyNudgeReminders", 18, BOOL_VALUE, "true"),
    default("enableSummaryReminderNotifications", 19, BOOL_VALUE, "true"),
    field("enableGdmAllReactionNotifications", 20, BOOL_VALUE),
    default("enableFriendGamingActivityNotifications", 21, BOOL_VALUE, "true"),
    default("enableUpcomingServerEventNotifications", 22, BOOL_VALUE, "true"),
    default("enableScreenDowntimeScheduleNotifications", 23, BOOL_VALUE, "true"),
    default("notifyFriendsOnProfileUpdate", 24, BOOL_VALUE, "true"),
    default("notifyFriendsOnComeOnline", 25, BOOL_VALUE, "true"),
    field("notifyServerMembersOnGoLive", 26, BOOL_VALUE),
    field("notifyFriendsOnCustomStatusUpdate", 27, BOOL_VALUE),
    field("contextualMentionBadgeColors", 28, BOOL_VALUE),
];

const TEXT_AND_IMAGES_SETTINGS: &[Field] = &[
    field("diversitySurrogate", 1, STRING_VALUE),
    field("useRichChatInput", 2, BOOL_VALUE),
    default("useThreadSidebar", 3, BOOL_VALUE, "true"),
    field("renderSpoilers", 4, STRING_VALUE),
    repeated("emojiPickerCollapsedSections", 5, Kind::Str),
    repeated("stickerPickerCollapsedSections", 6, Kind::Str),
    default("viewImageDescriptions", 7, BOOL_VALUE, "false"),
    default("showCommandSuggestions", 8, BOOL_VALUE, "true"),
    default("inlineAttachmentMedia", 9, BOOL_VALUE, "true"),
    default("inlineEmbedMedia", 10, BOOL_VALUE, "true"),
    default("gifAutoPlay", 11, BOOL_VALUE, "true"),
    default("renderEmbeds", 12, BOOL_VALUE, "true"),
    default("renderReactions", 13, BOOL_VALUE, "true"),
    default("animateEmoji", 14, BOOL_VALUE, "true"),
    field("animateStickers", 15, U32_VALUE),
    default("enableTtsCommand", 16, BOOL_VALUE, "true"),
    default("messageDisplayCompact", 17, BOOL_VALUE, "false"),
    field("explicitContentFilter", 19, U32_VALUE),
    default("viewNsfwGuilds", 20, BOOL_VALUE, "false"),
    default("convertEmoticons", 21, BOOL_VALUE, "true"),
    default("expressionSuggestionsEnabled", 22, BOOL_VALUE, "true"),
    default("viewNsfwCommands", 23, BOOL_VALUE, "false"),
    default("useLegacyChatInput", 24, BOOL_VALUE, "false"),
    repeated("soundboardPickerCollapsedSections", 25, Kind::Str),
    field("dmSpamFilter", 26, U32_VALUE),
    field("dmSpamFilterV2", 27, Kind::Enum),
    default("includeStickersInAutocomplete", 28, BOOL_VALUE, "false"),
    field("explicitContentSettings", 29, Kind::Msg(EXPLICIT_CONTENT_SETTINGS)),
    field("keywordFilterSettings", 30, Kind::Msg(KEYWORD_FILTER_SETTINGS)),
    default("includeSoundmojiInAutocomplete", 31, BOOL_VALUE, "true"),
    field("goreContentSettings", 32, Kind::Msg(GORE_CONTENT_SETTINGS)),
    field("defaultReactionEmoji", 33, Kind::Msg(DEFAULT_REACTION_EMOJI)),
    default("showMentionSuggestions", 34, BOOL_VALUE, "true"),
    field("selfHarmContentSettings", 35, Kind::Msg(SELF_HARM_CONTENT_SETTINGS)),
    default("isCrossDmSearchEnabled", 36, BOOL_VALUE, "false"),
    field("searchProvider", 37, Kind::Enum),
    field("customSearchUrl", 38, STRING_VALUE),
    field("includeGameMentionsInAutocomplete", 39, BOOL_VALUE),
    field("inlineEmojiSuggestionsEnabled", 40, BOOL_VALUE),
    field("displayCompactAvatars", 41, BOOL_VALUE),
];

const SELF_HARM_CONTENT_SETTINGS: &[Field] = &[
    field("selfHarmContentGuilds", 1, Kind::Enum),
    field("selfHarmContentFriendDm", 2, Kind::Enum),
    field("selfHarmContentNonFriendDm", 3, Kind::Enum),
];

const DEFAULT_REACTION_EMOJI: &[Field] = &[
    field("emojiId", 1, U64_VALUE),
    field("emojiName", 2, STRING_VALUE),
    field("animated", 3, BOOL_VALUE),
    field("disableDoubleTap", 4, BOOL_VALUE),
];

const GORE_CONTENT_SETTINGS: &[Field] = &[
    field("goreContentGuilds", 1, Kind::Enum),
    field("goreContentFriendDm", 2, Kind::Enum),
    field("goreContentNonFriendDm", 3, Kind::Enum),
];

const KEYWORD_FILTER_SETTINGS: &[Field] = &[
    default("profanity", 1, BOOL_VALUE, "false"),
    default("sexualContent", 2, BOOL_VALUE, "false"),
    default("slurs", 3, BOOL_VALUE, "false"),
];

const EXPLICIT_CONTENT_SETTINGS: &[Field] = &[
    field("explicitContentGuilds", 1, Kind::Enum),
    field("explicitContentFriendDm", 2, Kind::Enum),
    field("explicitContentNonFriendDm", 3, Kind::Enum),
];

const VOICE_AND_VIDEO_SETTINGS: &[Field] = &[
    field("blur", 1, Kind::Msg(VIDEO_FILTER_BACKGROUND_BLUR)),
    field("presetOption", 2, Kind::U32),
    field("customAsset", 3, Kind::Msg(VIDEO_FILTER_ASSET)),
    default("alwaysPreviewVideo", 5, BOOL_VALUE, "false"),
    default("afkTimeout", 6, U32_VALUE, "60"),
    default("streamNotificationsEnabled", 7, BOOL_VALUE, "true"),
    default("nativePhoneIntegrationEnabled", 8, BOOL_VALUE, "true"),
    field("soundboardSettings", 9, Kind::Msg(SOUNDBOARD_SETTINGS)),
    default("disableStreamPreviews", 10, BOOL_VALUE, "false"),
    default("soundmojiVolume", 11, F32_VALUE, "100"),
];

const SOUNDBOARD_SETTINGS: &[Field] = &[field("volume", 1, Kind::F32)];

const VIDEO_FILTER_ASSET: &[Field] = &[field("id", 1, Kind::Fixed64), field("assetHash", 2, Kind::Str)];

const VIDEO_FILTER_BACKGROUND_BLUR: &[Field] = &[field("useBlur", 1, Kind::Bool)];

const USER_CONTENT_SETTINGS: &[Field] = &[
    field("dismissedContents", 1, Kind::Bytes),
    field("lastDismissedOutboundPromotionStartDate", 2, STRING_VALUE),
    field("premiumTier0ModalDismissedAt", 3, Kind::Msg(TIMESTAMP)),
    field("guildOnboardingUpsellDismissedAt", 4, Kind::Msg(TIMESTAMP)),
    field("safetyUserSentimentNoticeDismissedAt", 5, Kind::Msg(TIMESTAMP)),
    field("lastReceivedChangelogId", 6, Kind::Fixed64),
    field(
        "recurringDismissibleContentStates",
        7,
        Kind::Map(&Kind::I32, &Kind::Msg(RECURRING_DISMISSIBLE_CONTENT_STATE)),
    ),
    field("lastGiftIntentDismissedAtMs", 8, Kind::Fixed64),
    field("contextualReferralUpsellDismissalsVersion", 9, Kind::Fixed64),
];

const RECURRING_DISMISSIBLE_CONTENT_STATE: &[Field] = &[
    field("lastDismissedVersion", 1, Kind::U32),
    field("lastDismissedAtMs", 2, Kind::U64),
    field("lastDismissedObjectId", 3, Kind::U64),
    field("numTimesDismissed", 4, Kind::U32),
];

const ALL_GUILD_SETTINGS: &[Field] = &[field(
    "guilds",
    1,
    Kind::Map(&Kind::Fixed64, &Kind::Msg(GUILD_SETTINGS)),
)];

const GUILD_SETTINGS: &[Field] = &[
    field("channels", 1, Kind::Map(&Kind::Fixed64, &Kind::Msg(CHANNEL_SETTINGS))),
    field("hubProgress", 2, Kind::U32),
    field("guildOnboardingProgress", 3, Kind::U32),
    field("guildRecentsDismissedAt", 4, Kind::Msg(TIMESTAMP)),
    field("dismissedGuildContent", 5, Kind::Bytes),
    field("joinSound", 6, Kind::Msg(CUSTOM_CALL_SOUND)),
    field("mobileRedesignChannelListSettings", 7, Kind::Msg(CHANNEL_LIST_SETTINGS)),
    field("disableRaidAlertPush", 8, Kind::Bool),
    field("disableRaidAlertNag", 9, Kind::Bool),
    field(
        "customNotificationSoundConfig",
        10,
        Kind::Msg(CUSTOM_NOTIFICATION_SOUND_CONFIG),
    ),
    field("leaderboardsDisabled", 11, Kind::Bool),
    field(
        "guildDismissibleContentStates",
        12,
        Kind::Map(&Kind::I32, &Kind::Msg(GUILD_DISMISSIBLE_CONTENT_STATE)),
    ),
    field("guildThemeSourcePreference", 13, Kind::Enum),
];

const GUILD_DISMISSIBLE_CONTENT_STATE: &[Field] = &[
    field("dismissed", 1, Kind::Bool),
    field("lastDismissedVersion", 2, Kind::U32),
    field("lastDismissedAtMs", 3, Kind::U64),
    field("lastDismissedObjectId", 4, Kind::U64),
    field("numTimesDismissed", 5, Kind::U32),
];

const CHANNEL_LIST_SETTINGS: &[Field] = &[
    field("layout", 1, STRING_VALUE),
    field("messagePreviews", 2, STRING_VALUE),
];

const CUSTOM_CALL_SOUND: &[Field] = &[field("soundId", 1, Kind::Fixed64), field("guildId", 2, Kind::Fixed64)];

const CHANNEL_SETTINGS: &[Field] = &[
    field("collapsedInInbox", 1, Kind::Bool),
    field("iconEmoji", 2, Kind::Msg(CHANNEL_ICON_EMOJI)),
    field(
        "customNotificationSoundConfig",
        3,
        Kind::Msg(CUSTOM_NOTIFICATION_SOUND_CONFIG),
    ),
];

const CUSTOM_NOTIFICATION_SOUND_CONFIG: &[Field] = &[field("notificationSoundPackId", 1, STRING_VALUE)];

const CHANNEL_ICON_EMOJI: &[Field] = &[
    field("id", 1, U64_VALUE),
    field("name", 2, STRING_VALUE),
    field("color", 3, U64_VALUE),
];

const INBOX_SETTINGS: &[Field] = &[
    field("currentTab", 1, Kind::Enum),
    field("viewedTutorial", 2, Kind::Bool),
];

const VERSIONS: &[Field] = &[
    field("clientVersion", 1, Kind::U32),
    field("serverVersion", 2, Kind::U32),
    field("dataVersion", 3, Kind::U32),
];

const ROOT: &[Field] = &[
    field("versions", 1, Kind::Msg(VERSIONS)),
    field("inbox", 2, Kind::Msg(INBOX_SETTINGS)),
    field("guilds", 3, Kind::Msg(ALL_GUILD_SETTINGS)),
    field("userContent", 4, Kind::Msg(USER_CONTENT_SETTINGS)),
    field("voiceAndVideo", 5, Kind::Msg(VOICE_AND_VIDEO_SETTINGS)),
    field("textAndImages", 6, Kind::Msg(TEXT_AND_IMAGES_SETTINGS)),
    field("notifications", 7, Kind::Msg(NOTIFICATION_SETTINGS)),
    field("privacy", 8, Kind::Msg(PRIVACY_SETTINGS)),
    field("debug", 9, Kind::Msg(DEBUG_SETTINGS)),
    field("gameLibrary", 10, Kind::Msg(GAME_LIBRARY_SETTINGS)),
    field("status", 11, Kind::Msg(STATUS_SETTINGS)),
    field("localization", 12, Kind::Msg(LOCALIZATION_SETTINGS)),
    field("appearance", 13, Kind::Msg(APPEARANCE_SETTINGS)),
    field("guildFolders", 14, Kind::Msg(GUILD_FOLDERS)),
    field("favorites", 15, Kind::Msg(FAVORITES)),
    field("audioContextSettings", 16, Kind::Msg(AUDIO_SETTINGS)),
    field("communities", 17, Kind::Msg(COMMUNITIES_SETTINGS)),
    field("broadcast", 18, Kind::Msg(BROADCAST_SETTINGS)),
    field("clips", 19, Kind::Msg(CLIPS_SETTINGS)),
    field("forLater", 20, Kind::Msg(FOR_LATER_SETTINGS)),
    field("safetySettings", 21, Kind::Msg(SAFETY_SETTINGS)),
    field("icymiSettings", 22, Kind::Msg(ICYMI_SETTINGS)),
    field("applications", 23, Kind::Msg(ALL_APPLICATION_SETTINGS)),
    field("ads", 24, Kind::Msg(ADS_SETTINGS)),
    field("inAppFeedbackSettings", 25, Kind::Msg(IN_APP_FEEDBACK_SETTINGS)),
    field("appVersionSettings", 26, Kind::Msg(APP_VERSION_SETTINGS)),
    field("conjure", 27, Kind::Msg(CONJURE_SETTINGS)),
    field("labs", 28, Kind::Msg(LABS_SETTINGS)),
];

struct Record<'a> {
    number: u32,
    wire: u8,
    data: &'a [u8],
    raw: &'a [u8],
}

fn varint(buf: &mut &[u8]) -> Option<u64> {
    let mut value = 0u64;
    for shift in (0..64).step_by(7) {
        let (&byte, rest) = buf.split_first()?;
        *buf = rest;
        value |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Some(value);
        }
    }
    None
}

fn put_varint(out: &mut Vec<u8>, mut value: u64) {
    while value >= 0x80 {
        out.push(value as u8 | 0x80);
        value >>= 7;
    }
    out.push(value as u8);
}

fn put_len(out: &mut Vec<u8>, number: u32, payload: &[u8]) {
    put_varint(out, u64::from(number) << 3 | 2);
    put_varint(out, payload.len() as u64);
    out.extend_from_slice(payload);
}

fn records(mut buf: &[u8]) -> Option<Vec<Record<'_>>> {
    let mut out = Vec::new();
    while !buf.is_empty() {
        let start = buf;
        let tag = varint(&mut buf)?;
        let wire = (tag & 7) as u8;
        let len = match wire {
            0 => buf.iter().position(|b| b & 0x80 == 0)? + 1,
            1 => 8,
            2 => usize::try_from(varint(&mut buf)?).ok()?,
            5 => 4,
            _ => return None,
        };
        let data = buf.get(..len)?;
        buf = &buf[len..];
        out.push(Record {
            number: u32::try_from(tag >> 3).ok()?,
            wire,
            data,
            raw: &start[..start.len() - buf.len()],
        });
    }
    Some(out)
}

fn zero(kind: &Kind) -> Value {
    match kind {
        Kind::Bool => json!(false),
        Kind::U32 | Kind::I32 | Kind::Enum | Kind::F32 => json!(0),
        Kind::U64 | Kind::I64 | Kind::Fixed64 => json!("0"),
        Kind::Str | Kind::Bytes => json!(""),
        Kind::Msg(_) | Kind::Map(..) | Kind::Wrap(_) => Value::Null,
    }
}

fn scalar(kind: &Kind, wire: u8, mut data: &[u8]) -> Option<Value> {
    Some(match (kind, wire) {
        (Kind::Bool, 0) => json!(varint(&mut data)? != 0),
        (Kind::U32, 0) => json!(varint(&mut data)? as u32),
        (Kind::I32 | Kind::Enum, 0) => json!(varint(&mut data)? as i32),
        (Kind::U64, 0) => json!(varint(&mut data)?.to_string()),
        (Kind::I64, 0) => json!((varint(&mut data)? as i64).to_string()),
        (Kind::Fixed64, 1) => json!(u64::from_le_bytes(data.try_into().ok()?).to_string()),
        (Kind::F32, 5) => json!(f32::from_le_bytes(data.try_into().ok()?)),
        (Kind::Str, 2) => json!(String::from_utf8_lossy(data)),
        (Kind::Bytes, 2) => json!(base64_encode(data)),
        (Kind::Wrap(inner), 2) => one(inner, &records(data)?, 1).unwrap_or_else(|| zero(inner)),
        (Kind::Msg(fields), 2) => {
            let list = records(data)?;
            Value::Object(
                fields
                    .iter()
                    .filter_map(|field| {
                        let value = match field.kind {
                            Kind::Wrap(_) => one(&field.kind, &list, field.number)
                                .map_or(Value::Null, |value| json!({ "value": value })),
                            _ => value(field, &list),
                        };
                        (!value.is_null()).then(|| (field.name.to_owned(), value))
                    })
                    .collect(),
            )
        }
        _ => return None,
    })
}

fn one(kind: &Kind, list: &[Record], number: u32) -> Option<Value> {
    list.iter()
        .rev()
        .filter(|r| r.number == number)
        .find_map(|r| scalar(kind, r.wire, r.data))
}

fn value(field: &Field, list: &[Record]) -> Value {
    let found = list.iter().filter(|r| r.number == field.number);
    if let Kind::Map(key, kind) = field.kind {
        return Value::Object(
            found
                .filter_map(|r| {
                    let entry = records(r.data)?;
                    let key = match one(key, &entry, 1).unwrap_or_else(|| zero(key)) {
                        Value::String(key) => key,
                        other => other.to_string(),
                    };
                    Some((key, one(kind, &entry, 2).unwrap_or_else(|| zero(kind))))
                })
                .collect(),
        );
    }
    if field.repeated {
        let wire = match field.kind {
            Kind::Fixed64 => 1,
            Kind::F32 => 5,
            Kind::Str | Kind::Bytes | Kind::Msg(_) | Kind::Map(..) | Kind::Wrap(_) => 2,
            _ => 0,
        };
        let mut out = Vec::new();
        for record in found {
            if wire == 2 || record.wire != 2 {
                out.extend(scalar(&field.kind, record.wire, record.data));
                continue;
            }
            let mut data = record.data;
            while !data.is_empty() {
                let len = match wire {
                    1 => 8,
                    5 => 4,
                    _ => data.iter().position(|b| b & 0x80 == 0).map_or(data.len(), |i| i + 1),
                };
                let Some(item) = data.get(..len) else { break };
                out.extend(scalar(&field.kind, wire, item));
                data = &data[len..];
            }
        }
        return Value::Array(out);
    }
    one(&field.kind, list, field.number)
        .or_else(|| serde_json::from_str(field.default).ok())
        .unwrap_or_else(|| zero(&field.kind))
}

fn scalar_bytes(kind: &Kind, value: &Value) -> (u8, Vec<u8>, bool) {
    let int = match value {
        Value::Number(n) => n
            .as_i64()
            .map(i128::from)
            .or_else(|| n.as_u64().map(i128::from))
            .or_else(|| n.as_f64().map(|f| f as i128)),
        Value::String(s) => s.trim().parse().ok(),
        Value::Bool(b) => Some(i128::from(*b)),
        _ => None,
    }
    .unwrap_or(0);
    let mut out = Vec::new();
    match kind {
        Kind::Fixed64 => {
            out.extend_from_slice(&(int as u64).to_le_bytes());
            (1, out, int == 0)
        }
        Kind::F32 => {
            let float = value
                .as_f64()
                .or_else(|| value.as_str()?.trim().parse().ok())
                .unwrap_or(0.0);
            out.extend_from_slice(&(float as f32).to_le_bytes());
            (5, out, float == 0.0)
        }
        Kind::Str | Kind::Bytes => {
            let text = value.as_str().unwrap_or_default();
            let bytes = match kind {
                Kind::Bytes => b64_decode(text),
                _ => text.as_bytes().to_vec(),
            };
            put_varint(&mut out, bytes.len() as u64);
            out.extend_from_slice(&bytes);
            (2, out, bytes.is_empty())
        }
        _ => {
            put_varint(&mut out, int as i64 as u64);
            (0, out, int == 0)
        }
    }
}

fn put_value(out: &mut Vec<u8>, kind: &Kind, number: u32, value: &Value, implicit: bool) {
    match kind {
        Kind::Msg(fields) => {
            let Some(object) = value.as_object() else { return };
            let mut payload = Vec::new();
            for field in fields.iter() {
                if let Some(value) = object.get(field.name) {
                    put_field(&mut payload, field, value);
                }
            }
            put_len(out, number, &payload);
        }
        Kind::Wrap(inner) => {
            if value.is_null() {
                return;
            }
            let mut payload = Vec::new();
            put_value(&mut payload, inner, 1, value.get("value").unwrap_or(value), true);
            put_len(out, number, &payload);
        }
        Kind::Map(..) => {}
        _ => {
            let (wire, bytes, zero) = scalar_bytes(kind, value);
            if implicit && zero {
                return;
            }
            put_varint(out, u64::from(number) << 3 | u64::from(wire));
            out.extend_from_slice(&bytes);
        }
    }
}

fn put_field(out: &mut Vec<u8>, field: &Field, value: &Value) {
    if let Kind::Map(key, kind) = field.kind {
        for (k, v) in value.as_object().into_iter().flatten() {
            let mut entry = Vec::new();
            put_value(&mut entry, key, 1, &json!(k), false);
            put_value(&mut entry, kind, 2, v, false);
            put_len(out, field.number, &entry);
        }
        return;
    }
    let items = value.as_array().map(Vec::as_slice).unwrap_or_default();
    match field.kind {
        _ if !field.repeated => put_value(
            out,
            &field.kind,
            field.number,
            value,
            !matches!(field.kind, Kind::Msg(_)),
        ),
        Kind::Str | Kind::Bytes | Kind::Msg(_) | Kind::Wrap(_) => {
            for item in items {
                put_value(out, &field.kind, field.number, item, false);
            }
        }
        _ => {
            let packed: Vec<u8> = items
                .iter()
                .flat_map(|item| scalar_bytes(&field.kind, item).1)
                .collect();
            if !packed.is_empty() {
                put_len(out, field.number, &packed);
            }
        }
    }
}

fn setting(group: &str, name: &str) -> Option<(&'static Field, &'static Field)> {
    let group = ROOT.iter().find(|f| f.name == group)?;
    let Kind::Msg(fields) = group.kind else { return None };
    Some((group, fields.iter().find(|f| f.name == name)?))
}

fn splice(list: &[Record], number: u32, with: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut placed = false;
    for record in list {
        if record.number != number {
            out.extend_from_slice(record.raw);
        } else if !placed {
            out.extend_from_slice(with);
            placed = true;
        }
    }
    if !placed {
        out.extend_from_slice(with);
    }
    out
}

pub fn list() -> Vec<Value> {
    ROOT.iter()
        .flat_map(|group| match group.kind {
            Kind::Msg(fields) => fields
                .iter()
                .map(|f| json!({ "group": group.name, "name": f.name }))
                .collect(),
            _ => Vec::new(),
        })
        .collect()
}

pub fn get(proto: &[u8], group: &str, name: &str) -> Option<Value> {
    let (group, setting) = setting(group, name)?;
    let payload: Vec<u8> = records(proto)
        .unwrap_or_default()
        .iter()
        .filter(|r| r.number == group.number && r.wire == 2)
        .flat_map(|r| r.data.iter().copied())
        .collect();
    Some(value(setting, &records(&payload).unwrap_or_default()))
}

pub fn set(proto: &[u8], group: &str, name: &str, value: &Value) -> Option<(Vec<u8>, Vec<u8>)> {
    let (group, setting) = setting(group, name)?;
    let root = records(proto)?;
    let payload: Vec<u8> = root
        .iter()
        .filter(|r| r.number == group.number && r.wire == 2)
        .flat_map(|r| r.data.iter().copied())
        .collect();
    let mut encoded = Vec::new();
    put_field(&mut encoded, setting, value);
    let mut patch = Vec::new();
    put_len(
        &mut patch,
        group.number,
        &splice(&records(&payload)?, setting.number, &encoded),
    );
    Some((splice(&root, group.number, &patch), patch))
}

pub fn merge(proto: &[u8], update: &[u8]) -> Option<Vec<u8>> {
    let changed = records(update)?;
    let mut out: Vec<u8> = records(proto)
        .unwrap_or_default()
        .iter()
        .filter(|r| !changed.iter().any(|c| c.number == r.number))
        .flat_map(|r| r.raw.iter().copied())
        .collect();
    out.extend_from_slice(update);
    Some(out)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{get, merge, put_len, put_varint, records, set};

    fn int(number: u32, value: u64) -> Vec<u8> {
        let mut out = Vec::new();
        put_varint(&mut out, u64::from(number) << 3);
        put_varint(&mut out, value);
        out
    }

    fn fixed(number: u32, bytes: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        put_varint(&mut out, u64::from(number) << 3 | if bytes.len() == 8 { 1 } else { 5 });
        out.extend_from_slice(bytes);
        out
    }

    fn msg(number: u32, parts: &[Vec<u8>]) -> Vec<u8> {
        let mut out = Vec::new();
        put_len(&mut out, number, &parts.concat());
        out
    }

    fn text(number: u32, value: &str) -> Vec<u8> {
        let mut out = Vec::new();
        put_len(&mut out, number, value.as_bytes());
        out
    }

    fn sample() -> Vec<u8> {
        [
            int(99, 7),
            msg(
                11,
                &[
                    msg(1, &[text(1, "online")]),
                    msg(2, &[text(1, "hi"), fixed(2, &123u64.to_le_bytes())]),
                    int(50, 1),
                ],
            ),
            msg(6, &[msg(17, &[int(1, 1)])]),
            msg(13, &[int(1, 2), int(2, 1)]),
            msg(
                14,
                &[
                    msg(
                        1,
                        &[
                            msg(1, &[[1u64.to_le_bytes(), 2u64.to_le_bytes()].concat()]),
                            msg(3, &[text(1, "f")]),
                        ],
                    ),
                    msg(2, &[5u64.to_le_bytes().to_vec()]),
                ],
            ),
            msg(12, &[msg(2, &[int(1, -60i64 as u64)])]),
            msg(
                16,
                &[msg(
                    1,
                    &[
                        fixed(1, &42u64.to_le_bytes()),
                        msg(2, &[int(1, 1), fixed(2, &50f32.to_le_bytes())]),
                    ],
                )],
            ),
            msg(5, &[msg(10, &[])]),
        ]
        .concat()
    }

    #[test]
    fn decodes_settings() {
        let proto = sample();
        assert_eq!(get(&proto, "status", "status"), Some(json!("online")));
        assert_eq!(
            get(&proto, "status", "customStatus"),
            Some(json!({ "text": "hi", "emojiId": "123", "emojiName": "", "expiresAtMs": "0", "createdAtMs": "0" }))
        );
        assert_eq!(get(&proto, "status", "showCurrentGame"), Some(json!(true)));
        assert_eq!(get(&proto, "status", "statusExpiresAtMs"), Some(json!("0")));
        assert_eq!(get(&proto, "textAndImages", "messageDisplayCompact"), Some(json!(true)));
        assert_eq!(get(&proto, "textAndImages", "renderEmbeds"), Some(json!(true)));
        assert_eq!(get(&proto, "textAndImages", "diversitySurrogate"), Some(json!(null)));
        assert_eq!(
            get(&proto, "textAndImages", "emojiPickerCollapsedSections"),
            Some(json!([]))
        );
        assert_eq!(get(&proto, "appearance", "theme"), Some(json!(2)));
        assert_eq!(get(&proto, "appearance", "developerMode"), Some(json!(true)));
        assert_eq!(get(&proto, "appearance", "mobileRedesignDisabled"), Some(json!(false)));
        assert_eq!(
            get(&proto, "guildFolders", "folders"),
            Some(json!([{ "guildIds": ["1", "2"], "name": { "value": "f" } }]))
        );
        assert_eq!(get(&proto, "guildFolders", "guildPositions"), Some(json!(["5"])));
        assert_eq!(get(&proto, "localization", "timezoneOffset"), Some(json!(-60)));
        assert_eq!(get(&proto, "localization", "locale"), Some(json!("en-US")));
        assert_eq!(
            get(&proto, "audioContextSettings", "user"),
            Some(
                json!({ "42": { "muted": true, "volume": 50.0, "modifiedAt": "0", "soundboardMuted": false, "soundboardMutedUntilMs": "0" } })
            )
        );
        assert_eq!(
            get(&proto, "voiceAndVideo", "disableStreamPreviews"),
            Some(json!(false))
        );
        assert_eq!(get(&proto, "status", "nope"), None);
        assert_eq!(get(&proto, "nope", "status"), None);
        assert_eq!(get(&[0xff], "status", "status"), Some(json!(null)));
    }

    #[test]
    fn update_keeps_unknown_fields() {
        let proto = sample();
        let (next, patch) = set(&proto, "status", "status", &json!("dnd")).unwrap();
        assert_eq!(get(&next, "status", "status"), Some(json!("dnd")));
        assert_eq!(
            get(&next, "status", "customStatus"),
            get(&proto, "status", "customStatus")
        );
        let expected = msg(
            11,
            &[
                msg(1, &[text(1, "dnd")]),
                msg(2, &[text(1, "hi"), fixed(2, &123u64.to_le_bytes())]),
                int(50, 1),
            ],
        );
        assert_eq!(patch, expected);
        let root = records(&next).unwrap();
        let old = records(&proto).unwrap();
        assert_eq!(root.len(), old.len());
        for (a, b) in root.iter().zip(&old) {
            assert_eq!(a.number, b.number);
            if a.number != 11 {
                assert_eq!(a.raw, b.raw);
            }
        }
        assert_eq!(root[1].raw, expected.as_slice());
    }

    #[test]
    fn update_round_trips_every_kind() {
        let cases = [
            ("appearance", "developerMode", json!(true)),
            ("appearance", "theme", json!(4)),
            ("textAndImages", "messageDisplayCompact", json!(false)),
            ("textAndImages", "renderEmbeds", json!(false)),
            ("textAndImages", "emojiPickerCollapsedSections", json!(["a", "b"])),
            ("voiceAndVideo", "disableStreamPreviews", json!(true)),
            ("voiceAndVideo", "afkTimeout", json!(600)),
            ("voiceAndVideo", "soundmojiVolume", json!(25.5)),
            ("status", "showCurrentGame", json!(false)),
            ("status", "statusExpiresAtMs", json!("18446744073709551615")),
            ("status", "statusCreatedAtMs", json!("1700000000000")),
            (
                "status",
                "customStatus",
                json!({ "text": "away", "emojiId": "0", "emojiName": "x", "expiresAtMs": "5", "createdAtMs": "0", "label": { "value": "l" } }),
            ),
            ("localization", "timezoneOffset", json!(-300)),
            ("privacy", "restrictedGuildIds", json!(["1", "2", "3"])),
            ("privacy", "adTopicOptOuts", json!([1])),
            (
                "guildFolders",
                "folders",
                json!([{ "guildIds": ["9"], "id": { "value": "-4" }, "color": { "value": "255" } }]),
            ),
            ("userContent", "dismissedContents", json!("AQID")),
            ("labs", "labs", json!({ "x": { "seenAt": "3" } })),
            (
                "guilds",
                "guilds",
                json!({ "10": { "channels": {}, "hubProgress": 1, "guildOnboardingProgress": 0, "dismissedGuildContent": "", "disableRaidAlertPush": false, "disableRaidAlertNag": false, "leaderboardsDisabled": false, "guildDismissibleContentStates": { "-1": { "dismissed": true, "lastDismissedVersion": 0, "lastDismissedAtMs": "0", "lastDismissedObjectId": "0", "numTimesDismissed": 0 } }, "guildThemeSourcePreference": 0 } }),
            ),
        ];
        for (group, name, value) in cases {
            let (next, patch) = set(&sample(), group, name, &value).unwrap();
            assert_eq!(get(&next, group, name), Some(value.clone()), "{group}.{name}");
            assert_eq!(get(&patch, group, name), Some(value), "{group}.{name} patch");
        }
        let (next, _) = set(&sample(), "status", "status", &json!(null)).unwrap();
        assert_eq!(get(&next, "status", "status"), Some(json!(null)));
        assert!(set(&sample(), "status", "nope", &json!(1)).is_none());
        assert!(set(&[0xff], "status", "status", &json!("dnd")).is_none());
    }

    #[test]
    fn merge_replaces_only_sent_groups() {
        let update = msg(11, &[msg(1, &[text(1, "idle")])]);
        let merged = merge(&sample(), &update).unwrap();
        assert_eq!(get(&merged, "status", "status"), Some(json!("idle")));
        assert_eq!(get(&merged, "status", "customStatus"), Some(json!(null)));
        assert_eq!(get(&merged, "appearance", "developerMode"), Some(json!(true)));
        assert!(records(&merged).unwrap().iter().any(|r| r.number == 99));
    }
}
