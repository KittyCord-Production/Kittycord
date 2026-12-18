import { RestAPI } from "@api/RestAPI";
import { definePluginSettings } from "@api/Settings";
import { MessageStore, UserStore } from "@api/Stores";
import { Devs, EquicordDevs } from "@utils/constants";
import { log } from "@utils/Logger";
import definePlugin, { OptionType } from "@utils/types";

const settings = definePluginSettings({
    alwaysPingOnReply: {
        type: OptionType.BOOLEAN,
        description: "Always get pinged when someone replies to your messages",
        default: false,
    },
    replyPingWhitelist: {
        type: OptionType.STRING,
        description: "Comma-separated list of User IDs to always receive reply pings from",
        default: "",
        disabled: (): boolean => settings.store.alwaysPingOnReply,
    },
    replyPingBlacklist: {
        type: OptionType.STRING,
        description: "Comma-separated list of User IDs to never receive reply pings from",
        default: "",
    },
});

interface GatewayUser {
    id: string;
    username: string;
    discriminator?: string;
    global_name?: string | null;
    avatar?: string | null;
    [key: string]: unknown;
}

interface GatewayMessage {
    id?: string;
    channel_id?: string;
    author?: { id: string; };
    mentions?: GatewayUser[];
    referenced_message?: { author?: { id: string; }; } | null;
    message_reference?: { channel_id?: string; message_id?: string; };
    [key: string]: unknown;
}

const MAX_OWN_MESSAGES = 500;
let running = false;
let selfUser: GatewayUser | null = null;
const ownMessages = new Set<string>();

function getSelfUser(): GatewayUser | null {
    if (selfUser?.id) return selfUser;
    const me = UserStore.getCurrentUser();
    if (me?.id) {
        selfUser = me as GatewayUser;
        return selfUser;
    }
    return null;
}

function parseIds(raw: string): string[] {
    if (!raw) return [];
    return raw.split(",").map(id => id.trim()).filter(Boolean);
}

function rememberOwnMessage(id: string) {
    ownMessages.add(id);
    if (ownMessages.size > MAX_OWN_MESSAGES) {
        const oldest = ownMessages.values().next().value;
        if (oldest !== undefined) ownMessages.delete(oldest);
    }
}

definePlugin({
    name: "ReplyPingControl",
    description: "Control whether to always or never get pinged on message replies, with whitelist and blacklist features",
    authors: [Devs.ant0n, EquicordDevs.MrDiamond, EquicordDevs.keircn],
    tags: ["Chat", "Notifications"],
    settings,

    async start() {
        running = true;
        if (getSelfUser()) return;
        try {
            const res = await RestAPI.get<GatewayUser>("/users/@me");
            if (running && res.body?.id) selfUser = res.body;
        } catch (err) {
            log.warn(`could not fetch current user: ${err instanceof Error ? err.message : String(err)}`);
        }
    },

    stop() {
        running = false;
        selfUser = null;
        ownMessages.clear();
    },

    gateway: {
        READY(data: { user?: GatewayUser; }) {
            if (data.user?.id) selfUser = data.user;
        },
        USER_UPDATE(data: GatewayUser) {
            if (data?.id && (!selfUser || data.id === selfUser.id)) selfUser = data;
        },
        MESSAGE_CREATE(message: GatewayMessage) {
            const me = getSelfUser();
            if (me && message.author?.id === me.id && message.id) {
                rememberOwnMessage(message.id);
            }
        },
    },

    gatewayBefore: {
        MESSAGE_CREATE(message: GatewayMessage) {
            const me = getSelfUser();
            if (!me || !message.author?.id || message.author.id === me.id) return;

            const refAuthorId = message.referenced_message?.author?.id;
            const refMessageId = message.message_reference?.message_id;
            const refChannelId = message.message_reference?.channel_id ?? message.channel_id;
            let isReplyToSelf = false;
            if (refAuthorId) {
                isReplyToSelf = refAuthorId === me.id;
            } else if (refMessageId) {
                if (ownMessages.has(refMessageId)) {
                    isReplyToSelf = true;
                } else if (refChannelId) {
                    const cachedRef = MessageStore.getMessage(refChannelId, refMessageId);
                    isReplyToSelf = cachedRef?.author?.id === me.id;
                }
            }
            if (!isReplyToSelf) return;

            const authorId = message.author.id;
            const mentions = Array.isArray(message.mentions) ? message.mentions : [];
            const alreadyMentionsSelf = mentions.some(mention => mention.id === me.id);

            const blacklist = parseIds(settings.store.replyPingBlacklist);
            if (blacklist.includes(authorId)) {
                if (!alreadyMentionsSelf) return;
                return { ...message, mentions: mentions.filter(mention => mention.id !== me.id) };
            }

            const whitelist = parseIds(settings.store.replyPingWhitelist);
            const shouldPing = settings.store.alwaysPingOnReply || whitelist.includes(authorId);

            if (shouldPing) {
                if (alreadyMentionsSelf) return;
                return { ...message, mentions: [...mentions, me] };
            }

            if (!alreadyMentionsSelf) return;
            return { ...message, mentions: mentions.filter(mention => mention.id !== me.id) };
        },
    },
});
