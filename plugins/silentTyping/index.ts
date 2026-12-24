import { addChatBarButton, updateChatBarButton } from "@api/ChatButtons";
import { ApplicationCommandInputType, ApplicationCommandOptionType, findOption, sendBotMessage } from "@api/Commands";
import { findGroupChildrenByChildId } from "@api/ContextMenu";
import { definePluginSettings } from "@api/Settings";
import { ChannelStore, MessageStore, UserStore, VoiceStateStore } from "@api/Stores";
import { Devs, EquicordDevs } from "@utils/constants";
import { openModal } from "@utils/modal";
import { setSilentTyping } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const settings = definePluginSettings({
    enabledGlobally: {
        type: OptionType.BOOLEAN,
        description: "Toggle functionality of your own typing indicator globally.",
        default: true,
        onChange: refresh,
    },
    hideChatBoxTypingIndicators: {
        type: OptionType.BOOLEAN,
        description: "Hide other users' typing indicators from above the chat bar.",
        default: false,
    },
    hideMembersListTypingIndicators: {
        type: OptionType.BOOLEAN,
        description: "Hide other users' typing indicators from the members list.",
        default: false,
    },
    hideDmListTypingIndicators: {
        type: OptionType.BOOLEAN,
        description: "Hide typing indicators on conversations in the Direct Messages list.",
        default: false,
    },
    chatIcon: {
        type: OptionType.BOOLEAN,
        description: "Show an icon in the chat bar for modifying the plugin on the go.",
        default: true,
        onChange: syncSlots,
    },
    chatIconLeftClickAction: {
        type: OptionType.SELECT,
        description: "What to do when left clicking the chat icon.",
        options: [
            { label: "Toggle Typing Globally", value: "global" },
            { label: "Toggle Typing in Channel", value: "channel", default: true },
            { label: "Toggle Typing in Guild", value: "guild" },
            { label: "Open Plugin Settings", value: "settings" },
        ],
    },
    chatIconMiddleClickAction: {
        type: OptionType.SELECT,
        description: "What to do when middle clicking the chat icon.",
        options: [
            { label: "Toggle Typing Globally", value: "global" },
            { label: "Toggle Typing in Channel", value: "channel" },
            { label: "Toggle Typing in Guild", value: "guild" },
            { label: "Open Plugin Settings", value: "settings", default: true },
        ],
    },
    chatIconRightClickAction: {
        type: OptionType.SELECT,
        description: "What to do when right clicking the chat icon.",
        options: [
            { label: "Toggle Typing Globally", value: "global", default: true },
            { label: "Toggle Typing in Channel", value: "channel" },
            { label: "Toggle Typing in Guild", value: "guild" },
            { label: "Open Plugin Settings", value: "settings" },
        ],
    },
    chatContextMenu: {
        type: OptionType.BOOLEAN,
        description: "Show a dropdown in the chat context menu to modify plugin settings on the go.",
        default: true,
        onChange: syncSlots,
    },
    defaultHidden: {
        type: OptionType.BOOLEAN,
        description: "If enabled, the plugin will hide your typing from others in any DMs/channels/guilds not listed in \"Disabled Locations\" below. If disabled, the plugin will show your typing to others for any DMs/channels/guilds not listed in \"Enabled Locations\" below.",
        default: true,
        onChange: refresh,
    },
    alwaysEnableInActiveVoiceChat: {
        type: OptionType.BOOLEAN,
        description: "Always allow your typing indicator to show when typing in a voice channel you are connected to.",
        default: false,
        onChange: refresh,
    },
    temporaryEnableThresholdServers: {
        type: OptionType.NUMBER,
        description: "Temporarily allow your typing indicator to show for this many seconds after sending a message in a server channel. If the typing indicator is already visible in the channel, this setting will have no effect.",
        default: 0,
        onChange: refresh,
    },
    temporaryEnableThresholdDirectMessages: {
        type: OptionType.NUMBER,
        description: "Temporarily allow your typing indicator to show for this many seconds after sending a message in a DM or Group DM. If the typing indicator is already visible in the channel, this setting will have no effect.",
        default: 0,
        onChange: refresh,
    },
    enabledLocations: {
        type: OptionType.STRING,
        description: "Enable functionality for these IDs. Accepts a comma separated list of DM IDs, channel IDs, and guild IDs. Only used if \"Default Hidden\" is disabled.",
        default: "",
        onChange: refresh,
    },
    disabledLocations: {
        type: OptionType.STRING,
        description: "Disable functionality for these IDs. Accepts a comma separated list of DM IDs, channel IDs, and guild IDs. Only used if \"Default Hidden\" is enabled.",
        default: "",
        onChange: refresh,
    },
});

let lastChannelId: string | undefined;
let removeButton: (() => void) | undefined;
let refreshTimer: number | undefined;
const lastSentByChannel = new Map<string, number>();

function getEffectiveList(): string[] {
    const raw = settings.store.defaultHidden ? settings.store.disabledLocations : settings.store.enabledLocations;
    return (raw || "").split(",").map(id => id.trim()).filter(Boolean);
}

function isGloballyEnabled(): boolean {
    return settings.store.enabledGlobally;
}

function isImplicitlyAllowed(channelId?: string): 0 | 1 | 2 {
    if (!channelId) return 0;
    const channel = ChannelStore.getChannel(channelId);
    const me = UserStore.getCurrentUser()?.id;
    if (settings.store.alwaysEnableInActiveVoiceChat && me && VoiceStateStore.getVoiceStateForUser(me)?.channel_id === channelId) {
        return 1;
    }

    const threshold = channel?.guild_id
        ? settings.store.temporaryEnableThresholdServers
        : settings.store.temporaryEnableThresholdDirectMessages;
    if (threshold <= 0 || !me) return 0;

    const trackedTs = lastSentByChannel.get(channelId);
    if (trackedTs !== undefined && Date.now() < trackedTs + threshold * 1000) {
        return 2;
    }

    const recent = MessageStore.getMessages(channelId, 50).some(message => {
        if (message.author?.id !== me) return false;
        const ts = typeof message.timestamp === "number" ? message.timestamp : Date.parse(message.timestamp);
        return Number.isFinite(ts) && Date.now() < ts + threshold * 1000;
    });
    return recent ? 2 : 0;
}

function isExplicitlyDisallowed(channelId?: string): boolean {
    if (!isGloballyEnabled()) return false;
    const channel = channelId ? ChannelStore.getChannel(channelId) : undefined;
    const guildId = channel?.guild_id;
    const effective = getEffectiveList();

    if (settings.store.defaultHidden) {
        return !(guildId && effective.includes(guildId)) && !(channelId && effective.includes(channelId));
    }
    return Boolean((guildId && effective.includes(guildId)) || (channelId && effective.includes(channelId)));
}

function typingHidden(channelId?: string): boolean {
    return isExplicitlyDisallowed(channelId) && isImplicitlyAllowed(channelId) === 0;
}

function blockTyping(channelId: string): boolean {
    lastChannelId = channelId;
    const hidden = typingHidden(channelId);
    if (removeButton) updateChatBarButton("silent-typing", buttonState());
    return hidden;
}

function buttonState() {
    const channel = lastChannelId ? ChannelStore.getChannel(lastChannelId) : undefined;
    const effective = getEffectiveList();
    const disallowed = isExplicitlyDisallowed(lastChannelId);
    const implicit = isImplicitlyAllowed(lastChannelId);
    const active = disallowed && implicit === 0;
    const location = channel?.guild_id && effective.includes(channel.guild_id)
        ? "Guild"
        : lastChannelId && effective.includes(lastChannelId)
            ? "Channel"
            : "Global";

    const tooltip = isGloballyEnabled()
        ? implicit === 1
            ? "Typing Always Visible In The Connected Voice Channel Chat"
            : implicit === 2
                ? "Typing Temporarily Visible In This Channel Due To A Recent Message"
                : disallowed
                    ? `Typing Hidden (${location})`
                    : `Typing Visible (${location})`
        : "Typing Visible (Global)";

    return {
        icon: "icons/Keyboard.svg",
        active,
        color: active ? "danger" : "default",
        tooltip,
    };
}

function refresh() {
    const {
        defaultHidden,
        alwaysEnableInActiveVoiceChat,
        temporaryEnableThresholdServers,
        temporaryEnableThresholdDirectMessages,
    } = settings.store;
    const enabled = isGloballyEnabled();
    const hideAll = enabled
        && defaultHidden
        && !getEffectiveList().length
        && !alwaysEnableInActiveVoiceChat
        && !temporaryEnableThresholdServers
        && !temporaryEnableThresholdDirectMessages;
    setSilentTyping?.(hideAll, enabled && !hideAll);
    if (removeButton) updateChatBarButton("silent-typing", buttonState());
}

function toggleGlobal() {
    settings.store.enabledGlobally = !settings.store.enabledGlobally;
    refresh();
}

function toggleLocation(id: string) {
    const ids = getEffectiveList();
    const idx = ids.indexOf(id);
    if (idx >= 0) ids.splice(idx, 1);
    else ids.push(id);
    if (settings.store.defaultHidden) {
        settings.store.disabledLocations = ids.join(", ");
    } else {
        settings.store.enabledLocations = ids.join(", ");
    }
    refresh();
}

function performAction(action: string, channelId?: string, guildId?: string) {
    lastChannelId = channelId ?? lastChannelId;
    switch (action) {
        case "global":
            toggleGlobal();
            break;
        case "channel":
            if (channelId) toggleLocation(channelId);
            else toggleGlobal();
            break;
        case "guild": {
            const id = guildId ?? (channelId && ChannelStore.getChannel(channelId)?.guild_id);
            if (id) toggleLocation(id);
            break;
        }
        case "settings":
            openModal({ title: "SilentTyping", size: "lg", body: { type: "plugin_settings", name: "SilentTyping" } });
            break;
    }
}

function syncSlots() {
    if (settings.store.chatIcon && !removeButton) {
        removeButton = addChatBarButton("silent-typing", {
            ...buttonState(),
            onClick: ({ channelId, guildId }) => performAction(settings.store.chatIconLeftClickAction, channelId, guildId),
            onAuxClick: ({ channelId, guildId }) => performAction(settings.store.chatIconMiddleClickAction, channelId, guildId),
            onContextMenu: ({ channelId, guildId }) => performAction(settings.store.chatIconRightClickAction, channelId, guildId),
        });
    } else if (!settings.store.chatIcon && removeButton) {
        removeButton();
        removeButton = undefined;
    }
}

definePlugin({
    name: "SilentTyping",
    description: "Hide that you are typing",
    authors: [Devs.Ven, Devs.Rini, Devs.ImBanana, EquicordDevs.Etorix],
    isVencord: true,
    isModified: true,
    tags: ["Chat", "Privacy"],
    settings,
    contextMenus: {
        "textarea-context"(children) {
            if (!settings.store.chatContextMenu) return;
            const group = findGroupChildrenByChildId("submit-button", children);
            if (!group) return;
            const idx = group.findIndex(c => c?.id === "submit-button");
            group.splice(idx >= 0 ? idx : 0, 0, {
                id: "vc-silent-typing",
                label: "Silent Typing",
                children: [
                    { id: "vc-silent-typing-enabled", label: "Enabled", checked: settings.store.enabledGlobally, onClick: toggleGlobal },
                    { id: "vc-silent-typing-chat-bar-indicators", label: "Chat Bar Indicators", checked: settings.store.hideChatBoxTypingIndicators, onClick: () => settings.store.hideChatBoxTypingIndicators = !settings.store.hideChatBoxTypingIndicators },
                    { id: "vc-silent-typing-members-list-indicators", label: "Members List Indicators", checked: settings.store.hideMembersListTypingIndicators, onClick: () => settings.store.hideMembersListTypingIndicators = !settings.store.hideMembersListTypingIndicators },
                    { id: "vc-silent-typing-dm-list-indicators", label: "DM List Indicators", checked: settings.store.hideDmListTypingIndicators, onClick: () => settings.store.hideDmListTypingIndicators = !settings.store.hideDmListTypingIndicators },
                    { id: "vc-silent-typing-chat-icon", label: "Chat Icon", checked: settings.store.chatIcon, onClick: () => settings.store.chatIcon = !settings.store.chatIcon },
                    { id: "vc-silent-typing-default", label: "Default Hidden", checked: settings.store.defaultHidden, onClick: () => settings.store.defaultHidden = !settings.store.defaultHidden },
                ],
            });
        },
    },
    start() {
        syncSlots();
        refresh();
    },
    stop() {
        clearTimeout(refreshTimer);
        refreshTimer = undefined;
        removeButton?.();
        removeButton = undefined;
        lastChannelId = undefined;
        lastSentByChannel.clear();
        setSilentTyping?.(false);
    },
    commands: [
        {
            name: "silent-typing",
            description: "Hide your typing indicator from chat.",
            inputType: ApplicationCommandInputType.BUILT_IN,
            options: [
                {
                    name: "toggle",
                    description: "Toggle functionality globally, for the channel, or for the guild.",
                    required: false,
                    type: ApplicationCommandOptionType.STRING,
                    choices: [
                        { name: "Global", label: "Global", value: "global" },
                        { name: "Channel", label: "Channel", value: "channel" },
                        { name: "Guild", label: "Guild", value: "guild" },
                    ],
                },
                {
                    name: "chat-bar-indicators",
                    description: "Hide other users' typing indicators from above the chat bar.",
                    required: false,
                    type: ApplicationCommandOptionType.BOOLEAN,
                },
                {
                    name: "members-list-indicators",
                    description: "Hide other users' typing indicators from the members list.",
                    required: false,
                    type: ApplicationCommandOptionType.BOOLEAN,
                },
                {
                    name: "dm-list-indicators",
                    description: "Hide typing indicators on conversations in the Direct Messages list.",
                    required: false,
                    type: ApplicationCommandOptionType.BOOLEAN,
                },
                {
                    name: "chat-icon",
                    description: "Show an icon in the chat bar for toggling the plugin on the go.",
                    required: false,
                    type: ApplicationCommandOptionType.BOOLEAN,
                },
                {
                    name: "chat-context-menu",
                    description: "Show a dropdown in the chat context menu to toggle plugin settings on the go.",
                    required: false,
                    type: ApplicationCommandOptionType.BOOLEAN,
                },
                {
                    name: "default-hidden",
                    description: "Whether to hide typing in DMs/channels/guilds by default or not.",
                    required: false,
                    type: ApplicationCommandOptionType.BOOLEAN,
                },
            ],
            execute(args, ctx) {
                let updated = false;
                const location = findOption<string>(args, "toggle");
                if (typeof location === "string") {
                    updated = true;
                    if (location === "global") toggleGlobal();
                    else {
                        const locationId = location === "guild" ? ctx.channel.guild_id : ctx.channel.id;
                        if (locationId) toggleLocation(locationId);
                    }
                }

                const booleans: [string, "hideMembersListTypingIndicators" | "hideDmListTypingIndicators" | "chatIcon" | "chatContextMenu" | "defaultHidden"][] = [
                    ["members-list-indicators", "hideMembersListTypingIndicators"],
                    ["dm-list-indicators", "hideDmListTypingIndicators"],
                    ["chat-icon", "chatIcon"],
                    ["chat-context-menu", "chatContextMenu"],
                    ["default-hidden", "defaultHidden"],
                ];
                for (const [option, key] of booleans) {
                    const value = findOption<boolean>(args, option);
                    if (typeof value !== "boolean") continue;
                    updated = true;
                    settings.store[key] = value;
                }
                syncSlots();
                refresh();

                sendBotMessage(ctx.channel.id, {
                    content: updated ? "Silent typing settings updated." : "No changes made to silent typing settings.",
                });
            },
        },
    ],
    onBeforeRestRequest(request) {
        if (request.method !== "POST") return;
        const channelId = /^\/channels\/(\d+)\/typing(?:\?|$)/.exec(request.url)?.[1];
        if (channelId && blockTyping(channelId)) return { cancel: true };
    },
    gatewayBefore: {
        "equicord:typing-before"(data) {
            if (typeof data?.channel_id !== "string" || blockTyping(data.channel_id)) return false;
            return { allow: true };
        },
        TYPING_START(data) {
            const { hideChatBoxTypingIndicators, hideMembersListTypingIndicators, hideDmListTypingIndicators } = settings.store;
            if (data?.guild_id) {
                if (hideChatBoxTypingIndicators || hideMembersListTypingIndicators) return false;
            } else {
                if (hideChatBoxTypingIndicators || hideDmListTypingIndicators) return false;
            }
        },
    },
    gateway: {
        VOICE_STATE_UPDATE(state) {
            if (!settings.store.alwaysEnableInActiveVoiceChat) return;
            if (state?.user_id === UserStore.getCurrentUser()?.id) refresh();
        },
        MESSAGE_CREATE(message) {
            if (message.author?.id !== UserStore.getCurrentUser()?.id) return;
            if (typeof message.channel_id === "string") {
                const ts = typeof message.timestamp === "number"
                    ? message.timestamp
                    : message.timestamp
                        ? Date.parse(message.timestamp)
                        : Date.now();
                lastSentByChannel.set(message.channel_id, Number.isFinite(ts) ? ts : Date.now());
            }
            const threshold = message.guild_id
                ? settings.store.temporaryEnableThresholdServers
                : settings.store.temporaryEnableThresholdDirectMessages;
            if (threshold > 0) {
                refresh();
                clearTimeout(refreshTimer);
                refreshTimer = setTimeout(refresh, threshold * 1000 + 25);
            }
        },
    },
});
