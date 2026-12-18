import { addChatBarButton, updateChatBarButton } from "@api/ChatButtons";
import { sendBotMessage } from "@api/Commands";
import { addContextMenuItem, updateContextMenuItem } from "@api/ContextMenu";
import { definePluginSettings } from "@api/Settings";
import { ChannelStore, MessageStore, UserStore, VoiceStateStore } from "@api/Stores";
import { Devs, EquicordDevs } from "@utils/constants";
import { setSilentTyping, showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const settings = definePluginSettings({
    isEnabled: {
        type: OptionType.BOOLEAN,
        description: "Hide that you are typing",
        default: true,
        hidden: true,
        onChange: refresh,
    },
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
        description: "Hide your typing by default. Use the location lists to choose where others can or cannot see you typing.",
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
        description: "Hide your typing in these DMs, channels, or servers when Default Hidden is off. Enter comma-separated IDs.",
        default: "",
        onChange: refresh,
    },
    disabledLocations: {
        type: OptionType.STRING,
        description: "Allow others to see you typing in these DMs, channels, or servers when Default Hidden is on. Enter comma-separated IDs.",
        default: "",
        onChange: refresh,
    },
});

let lastChannelId: string | undefined;
let removeButton: (() => void) | undefined;
let removeMenus: (() => void)[] = [];
let refreshTimer: number | undefined;
const lastSentByChannel = new Map<string, number>();

function getEffectiveList(): string[] {
    const raw = settings.store.defaultHidden ? settings.store.disabledLocations : settings.store.enabledLocations;
    return (raw || "").split(",").map(id => id.trim()).filter(Boolean);
}

function isGloballyEnabled(): boolean {
    return settings.store.isEnabled && settings.store.enabledGlobally;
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
    if (removeMenus.length) {
        updateContextMenuItem("textarea-context", "silent-typing", {
            subtext: isGloballyEnabled() ? "Enabled" : "Disabled",
        });
    }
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
            showToast?.("Open Kittycord Settings > SilentTyping to edit plugin options.", "info");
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

    if (settings.store.chatContextMenu && !removeMenus.length) {
        for (const target of ["channel-context", "guild-context", "textarea-context"]) {
            removeMenus.push(addContextMenuItem(target, {
                id: "silent-typing",
                icon: "icons/Keyboard.svg",
                label: "Toggle Silent Typing",
                onClick({ channelId, guildId }) {
                    lastChannelId = channelId ?? lastChannelId;
                    if (target === "guild-context" && guildId) toggleLocation(guildId);
                    else if (target === "channel-context" && channelId) toggleLocation(channelId);
                    else toggleGlobal();
                },
            }));
        }
    } else if (!settings.store.chatContextMenu && removeMenus.length) {
        removeMenus.forEach(remove => remove());
        removeMenus = [];
    }
}

function parseBoolArg(val: string | undefined): boolean | undefined {
    if (!val) return undefined;
    const lower = val.toLowerCase();
    if (lower === "true" || lower === "on" || lower === "1") return true;
    if (lower === "false" || lower === "off" || lower === "0") return false;
    return undefined;
}

definePlugin({
    name: "SilentTyping",
    description: "Hide that you are typing",
    authors: [Devs.Ven, Devs.Rini, Devs.ImBanana, EquicordDevs.Etorix],
    isVencord: true,
    isModified: true,
    tags: ["Chat", "Privacy"],
    settings,
    start() {
        syncSlots();
        refresh();
    },
    stop() {
        clearTimeout(refreshTimer);
        refreshTimer = undefined;
        removeButton?.();
        removeButton = undefined;
        removeMenus.forEach(remove => remove());
        removeMenus = [];
        lastChannelId = undefined;
        lastSentByChannel.clear();
        setSilentTyping?.(false);
    },
    commands: [
        {
            name: "silent-typing",
            description: "Hide your typing indicator from chat.",
            usage: "[global|channel|guild] [key=true|false]",
            execute(ctx) {
                let updated = false;
                const channel = ChannelStore.getChannel(ctx.channelId);

                for (let i = 0; i < ctx.args.length; i++) {
                    const token = ctx.args[i];
                    const lower = token.toLowerCase();
                    if (lower === "global" || lower === "toggle=global") {
                        toggleGlobal();
                        updated = true;
                        continue;
                    }
                    if (lower === "channel" || lower === "toggle=channel") {
                        toggleLocation(ctx.channelId);
                        updated = true;
                        continue;
                    }
                    if (lower === "guild" || lower === "toggle=guild") {
                        if (channel?.guild_id) {
                            toggleLocation(channel.guild_id);
                            updated = true;
                        }
                        continue;
                    }
                    if (lower === "toggle" && i + 1 < ctx.args.length) {
                        const target = ctx.args[++i].toLowerCase();
                        if (target === "global") {
                            toggleGlobal();
                            updated = true;
                        } else if (target === "channel") {
                            toggleLocation(ctx.channelId);
                            updated = true;
                        } else if (target === "guild" && channel?.guild_id) {
                            toggleLocation(channel.guild_id);
                            updated = true;
                        }
                        continue;
                    }
                    let key: string;
                    let rawVal: string | undefined;
                    const eq = token.indexOf("=");
                    if (eq > 0) {
                        key = token.slice(0, eq).toLowerCase();
                        rawVal = token.slice(eq + 1);
                    } else if (i + 1 < ctx.args.length && parseBoolArg(ctx.args[i + 1]) !== undefined) {
                        key = lower;
                        rawVal = ctx.args[++i];
                    } else {
                        continue;
                    }
                    const bool = parseBoolArg(rawVal);
                    if (bool === undefined) continue;
                    switch (key) {
                        case "chat-bar-indicators":
                            settings.store.hideChatBoxTypingIndicators = bool;
                            updated = true;
                            break;
                        case "members-list-indicators":
                            settings.store.hideMembersListTypingIndicators = bool;
                            updated = true;
                            break;
                        case "dm-list-indicators":
                            settings.store.hideDmListTypingIndicators = bool;
                            updated = true;
                            break;
                        case "chat-icon":
                            settings.store.chatIcon = bool;
                            syncSlots();
                            updated = true;
                            break;
                        case "chat-context-menu":
                            settings.store.chatContextMenu = bool;
                            syncSlots();
                            updated = true;
                            break;
                        case "default-hidden":
                            settings.store.defaultHidden = bool;
                            refresh();
                            updated = true;
                            break;
                    }
                }

                sendBotMessage(ctx.channelId, {
                    content: updated
                        ? "Silent typing settings updated."
                        : "No changes made to silent typing settings.",
                });
                return { cancel: true };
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
