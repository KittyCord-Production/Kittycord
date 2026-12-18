import { definePluginSettings } from "@api/Settings";
import { RelationshipStore, SelectedChannelStore, UserStore } from "@api/Stores";
import { Devs } from "@utils/constants";
import { openExternal } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const settings = definePluginSettings({
    regex: {
        type: OptionType.STRING,
        description: "Regex to trigger on",
        default: "hop on (?:fortnite|fn)",
    },
    url: {
        type: OptionType.STRING,
        description: "URL to open",
        default: "com.epicgames.launcher://apps/fn%3A4fe75bbc5a674f4f9b356b5c90567da5%3AFortnite?action=launch&silent=true",
    },
});

let selfId: string | null = null;
let activeChannelId: string | null = null;

function isBlockedUser(userId?: string): boolean {
    if (!userId) return false;
    const rel = RelationshipStore.getRelationship(userId);
    if (rel && Number(rel.type) === 2) return true;
    return RelationshipStore.getBlocked().some(r => String(r?.id ?? r?.user?.id ?? "") === userId);
}

definePlugin({
    name: "HopOn",
    description: "Hop on! Opens a configurable URL when a message matches a custom regex in the current channel.",
    authors: [Devs.ImLvna],
    tags: ["Fun"],
    settings,

    start() {
        const me = UserStore.getCurrentUser();
        if (typeof me?.id === "string") selfId = me.id;
    },

    stop() {
        selfId = null;
        activeChannelId = null;
    },

    onBeforeMessageSend(channelId) {
        if (channelId) activeChannelId = channelId;
    },

    onBeforeRestRequest(req) {
        if (req.method === "GET") {
            const m = req.url.match(/^\/channels\/(\d+)\/messages(?:\?|$)/);
            if (m && !/[?&]limit=1(?:&|$)/.test(req.url)) activeChannelId = m[1];
        } else if (req.method === "POST") {
            const m = req.url.match(/^\/channels\/(\d+)\/(?:messages\/\d+\/ack|typing)(?:\?|$)/);
            if (m) activeChannelId = m[1];
        }
    },

    gateway: {
        READY(data: { user?: { id?: string; }; }) {
            if (typeof data?.user?.id === "string") selfId = data.user.id;
        },
        // Retained as a test-compatible fallback; live Phoenix resolves active channel via stores.activeChannelId?.().
        CHANNEL_SELECT(data: { channelId?: string; channel_id?: string; }) {
            const cid = data?.channelId ?? data?.channel_id;
            if (typeof cid === "string" && cid) activeChannelId = cid;
        },
        CHANNEL_DELETE(data: { id?: string; }) {
            if (data?.id && String(data.id) === activeChannelId) activeChannelId = null;
        },
        MESSAGE_CREATE(msg: { channel_id?: string; author?: { id?: string; bot?: boolean; }; content?: string; }) {
            if (!msg?.content || typeof msg.content !== "string") return;
            const channelId = msg.channel_id ? String(msg.channel_id) : "";
            const currentChannelId =
                SelectedChannelStore.getChannelId() || activeChannelId;
            if (!channelId || !currentChannelId || channelId !== currentChannelId) return;
            const authorId = msg.author?.id ? String(msg.author.id) : "";
            const myId = selfId || (UserStore.getCurrentUser()?.id ? String(UserStore.getCurrentUser()?.id) : "");
            if (myId && authorId === myId) return;
            if (isBlockedUser(authorId)) return;

            const pattern = settings.store.regex.trim();
            const targetUrl = settings.store.url.trim();
            if (!pattern || !targetUrl) return;
            try {
                if (new RegExp(pattern, "i").test(msg.content)) {
                    openExternal?.(targetUrl);
                }
            } catch {
                // Invalid user regex.
            }
        },
    },
});
