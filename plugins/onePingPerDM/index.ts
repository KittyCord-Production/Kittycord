import { playAudio } from "@api/AudioPlayer";
import { definePluginSettings } from "@api/Settings";
import { ChannelStore, UserStore } from "@api/Stores";
import { Devs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

const SILENT_FLAG = 1 << 12;

const settings = definePluginSettings({
    channelToAffect: {
        type: OptionType.SELECT,
        description: "Select the type of DM for the plugin to affect",
        options: [
            { label: "Both", value: "both_dms", default: true },
            { label: "User DMs", value: "user_dm" },
            { label: "Group DMs", value: "group_dm" },
        ],
    },
    allowMentions: {
        type: OptionType.BOOLEAN,
        description: "Receive audio pings for @mentions",
        default: false,
    },
    allowEveryone: {
        type: OptionType.BOOLEAN,
        description: "Receive audio pings for @everyone and @here in group DMs",
        default: false,
    },
    ignoreUsers: {
        type: OptionType.STRING,
        description: "User IDs (comma + space) whose pings should NEVER be throttled",
        restartNeeded: true,
        default: "",
    },
    alwaysPlaySound: {
        type: OptionType.BOOLEAN,
        description: "Play the message notification sound even when its disabled",
        restartNeeded: true,
        default: false,
    },
});

let selfId: string | null = null;
const dmTypes = new Map<string, number>(); // 1 = DM, 3 = Group DM
const unreadDms = new Set<string>();

function parseIgnored(): Set<string> {
    const out = new Set<string>();
    for (const part of String(settings.store.ignoreUsers ?? "").split(",")) {
        const id = part.trim();
        if (id) out.add(id);
    }
    return out;
}

function playNotificationIfForced(): void {
    if (!settings.store.alwaysPlaySound) return;
    playAudio("message1");
}

function hydrateFromStores(): void {
    const me = UserStore.getCurrentUser();
    if (typeof me?.id === "string") selfId = me.id;
    for (const ch of ChannelStore.getChannels()) {
        if (typeof ch?.id === "string" && (ch.type === 1 || ch.type === 3)) {
            dmTypes.set(ch.id, ch.type);
        }
    }
}

definePlugin({
    name: "OnePingPerDM",
    description: "If unread messages are sent by a user in DMs multiple times, you'll only receive one audio ping. Read the messages to reset the limit",
    authors: [Devs.ProffDea],
    isVencord: true,
    isModified: true,
    tags: ["Notifications", "Customisation"],
    settings,

    start() {
        hydrateFromStores();
    },

    stop() {
        selfId = null;
        dmTypes.clear();
        unreadDms.clear();
    },

    gateway: {
        READY(data: { user?: { id?: string }; private_channels?: { id?: string; type?: number }[] }) {
            if (typeof data?.user?.id === "string") selfId = data.user.id;
            dmTypes.clear();
            unreadDms.clear();
            if (Array.isArray(data?.private_channels)) {
                for (const ch of data.private_channels) {
                    if (typeof ch?.id === "string" && (ch.type === 1 || ch.type === 3)) {
                        dmTypes.set(ch.id, ch.type);
                    }
                }
            }
        },
        CHANNEL_CREATE(ch: { id?: string; type?: number }) {
            if (typeof ch?.id === "string" && (ch.type === 1 || ch.type === 3)) {
                dmTypes.set(ch.id, ch.type);
            }
        },
        CHANNEL_UPDATE(ch: { id?: string; type?: number }) {
            if (typeof ch?.id === "string" && (ch.type === 1 || ch.type === 3)) {
                dmTypes.set(ch.id, ch.type);
            }
        },
        CHANNEL_DELETE(ch: { id?: string }) {
            if (typeof ch?.id === "string") {
                dmTypes.delete(ch.id);
                unreadDms.delete(ch.id);
            }
        },
        MESSAGE_ACK(data: { channel_id?: string }) {
            if (typeof data?.channel_id === "string") unreadDms.delete(data.channel_id);
        },
    },

    gatewayBefore: {
        MESSAGE_CREATE(msg: Record<string, any>) {
            if (!msg?.channel_id || !msg?.author?.id) return;
            const currentUserId = selfId ?? (typeof UserStore.getCurrentUser()?.id === "string" ? String(UserStore.getCurrentUser()!.id) : null);
            if (currentUserId && msg.author.id === currentUserId) {
                unreadDms.delete(msg.channel_id);
                return;
            }
            const chType = dmTypes.get(msg.channel_id) ?? ChannelStore.getChannel(msg.channel_id)?.type;
            if (chType !== 1 && chType !== 3) return;
            if (chType === 1 && settings.store.channelToAffect === "group_dm") return;
            if (chType === 3 && settings.store.channelToAffect === "user_dm") return;
            if (parseIgnored().has(msg.author.id)) {
                playNotificationIfForced();
                return;
            }
            if (
                settings.store.allowMentions &&
                currentUserId &&
                Array.isArray(msg.mentions) &&
                msg.mentions.some((u: any) => u?.id === currentUserId)
            ) {
                playNotificationIfForced();
                return;
            }
            if (settings.store.allowEveryone && msg.mention_everyone) {
                playNotificationIfForced();
                return;
            }

            if (unreadDms.has(msg.channel_id)) {
                // Suppress repeat audio pings on subsequent unread DM messages.
                msg.flags = (Number(msg.flags) || 0) | SILENT_FLAG;
                return msg;
            }
            unreadDms.add(msg.channel_id);
            playNotificationIfForced();
        },
    },

    onBeforeRestRequest(req) {
        // Reset unread throttle when Phoenix sends an ack for a DM channel.
        if (req.method === "POST") {
            const m = req.url.match(/\/channels\/([^/?#]+)\/messages\/[^/?#]+\/ack(?:\?|$)/);
            if (m) unreadDms.delete(m[1]);
        }
    },
});
