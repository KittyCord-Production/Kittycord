import { RestAPI } from "@api/RestAPI";
import { definePluginSettings } from "@api/Settings";
import { ChannelStore, MessageStore, UserStore } from "@api/Stores";
import { EquicordDevs } from "@utils/constants";
import { showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const settings = definePluginSettings({
    timePeriod: {
        type: OptionType.NUMBER,
        description: "The duration of bursts (in seconds).",
        default: 3,
    },
    shouldMergeWithAttachment: {
        type: OptionType.BOOLEAN,
        description: "Should the message be merged if the last message has an attachment?",
        default: false,
    },
    useSpace: {
        type: OptionType.BOOLEAN,
        description: "Whether to add a space between messages when merging instead of new lines.",
        default: false,
    },
});

interface LastMessage {
    id: string;
    authorId: string;
    content: string;
    hasAttachments: boolean;
    timestampMs: number;
    type?: number;
}

interface ChannelMeta {
    isGroupDM: boolean;
    name?: string;
}

let selfId: string | null = null;
const lastByChannel = new Map<string, LastMessage>();
const channelMeta = new Map<string, ChannelMeta>();

function recordChannel(ch: Record<string, any>): void {
    if (!ch || typeof ch.id !== "string") return;
    channelMeta.set(ch.id, {
        isGroupDM: ch.type === 3,
        name: typeof ch.name === "string" ? ch.name : undefined,
    });
}

function getChannelMeta(channelId: string): ChannelMeta | undefined {
    const cached = channelMeta.get(channelId);
    if (cached) return cached;
    const storeCh = ChannelStore.getChannel(channelId);
    if (!storeCh) return undefined;
    return {
        isGroupDM: storeCh.type === 3,
        name: typeof storeCh.name === "string" ? storeCh.name : undefined,
    };
}

function getLastMessage(channelId: string): LastMessage | undefined {
    const cached = lastByChannel.get(channelId);
    if (cached) return cached;
    const list = MessageStore.getMessages(channelId);
    if (!Array.isArray(list) || list.length === 0) return undefined;
    let latest: Record<string, any> | undefined;
    let latestTs = -Infinity;
    for (const item of list) {
        if (!item?.id || !item?.author?.id) continue;
        const ts = typeof item.timestamp === "string" ? Date.parse(item.timestamp) : NaN;
        const rank = Number.isFinite(ts) ? ts : 0;
        if (!latest || rank >= latestTs) {
            latest = item;
            latestTs = rank;
        }
    }
    if (!latest) return undefined;
    const entry: LastMessage = {
        id: String(latest.id),
        authorId: String(latest.author.id),
        content: typeof latest.content === "string" ? latest.content : "",
        hasAttachments: Array.isArray(latest.attachments) && latest.attachments.length > 0,
        timestampMs: Number.isFinite(latestTs) ? latestTs : Date.now(),
        type: typeof latest.type === "number" ? latest.type : undefined,
    };
    lastByChannel.set(channelId, entry);
    return entry;
}

definePlugin({
    name: "MessageBurst",
    description: "Merges messages sent within a time period with your previous sent message if no one else sends a message before you.",
    authors: [EquicordDevs.port22exposed],
    tags: ["Chat"],
    settings,

    start() {
        lastByChannel.clear();
        channelMeta.clear();
        const me = UserStore.getCurrentUser();
        selfId = typeof me?.id === "string" ? me.id : null;
    },

    stop() {
        lastByChannel.clear();
        channelMeta.clear();
        selfId = null;
    },

    gateway: {
        READY(data: { user?: { id?: string }; private_channels?: Record<string, any>[] }) {
            if (typeof data?.user?.id === "string") selfId = data.user.id;
            if (Array.isArray(data?.private_channels)) {
                for (const ch of data.private_channels) recordChannel(ch);
            }
        },
        CHANNEL_CREATE(ch: Record<string, any>) {
            recordChannel(ch);
        },
        CHANNEL_UPDATE(ch: Record<string, any>) {
            recordChannel(ch);
        },
        MESSAGE_CREATE(msg: Record<string, any>) {
            if (typeof msg?.channel_id !== "string" || typeof msg?.id !== "string" || typeof msg?.author?.id !== "string") {
                return;
            }
            const ts = typeof msg.timestamp === "string" ? Date.parse(msg.timestamp) : Date.now();
            lastByChannel.set(msg.channel_id, {
                id: msg.id,
                authorId: msg.author.id,
                content: typeof msg.content === "string" ? msg.content : "",
                hasAttachments: Array.isArray(msg.attachments) && msg.attachments.length > 0,
                timestampMs: Number.isFinite(ts) ? ts : Date.now(),
                type: typeof msg.type === "number" ? msg.type : undefined,
            });
        },
        MESSAGE_UPDATE(msg: Record<string, any>) {
            if (typeof msg?.channel_id !== "string" || typeof msg?.id !== "string") return;
            const last = lastByChannel.get(msg.channel_id);
            if (!last || last.id !== msg.id) return;
            if (typeof msg.content === "string") last.content = msg.content;
            if (Array.isArray(msg.attachments)) last.hasAttachments = msg.attachments.length > 0;
        },
        MESSAGE_DELETE(data: { channel_id?: string; id?: string }) {
            if (typeof data?.channel_id !== "string" || typeof data?.id !== "string") return;
            if (lastByChannel.get(data.channel_id)?.id === data.id) {
                lastByChannel.delete(data.channel_id);
            }
        },
        MESSAGE_DELETE_BULK(data: { channel_id?: string; ids?: string[] }) {
            if (typeof data?.channel_id !== "string" || !Array.isArray(data?.ids)) return;
            const lastId = lastByChannel.get(data.channel_id)?.id;
            if (lastId && data.ids.includes(lastId)) {
                lastByChannel.delete(data.channel_id);
            }
        },
    },

    onBeforeMessageSend(channelId, message) {
        if (message.content.trim().startsWith("/")) return;
        const meId = selfId ?? (typeof UserStore.getCurrentUser()?.id === "string" ? UserStore.getCurrentUser()!.id : null);
        if (!meId || !message.content) return;
        if ((message as Record<string, any>).message_reference) return;
        const last = getLastMessage(channelId);
        if (!last || last.authorId !== meId) return;
        if (last.type !== undefined && last.type !== 0 && last.type !== 19) return;

        const ch = getChannelMeta(channelId);
        if (ch?.isGroupDM && ch.name && ch.name === last.content) return;
        if (last.hasAttachments && !settings.store.shouldMergeWithAttachment) return;

        const windowMs = Math.max(0, Number(settings.store.timePeriod) || 0) * 1000;
        if (Date.now() - last.timestampMs > windowMs) return;

        const separator = settings.store.useSpace ? " " : "\n";
        const newContent = last.content + separator + message.content;
        const maxLength = UserStore.getCurrentUser()?.premium_type === 2 ? 4000 : 2000;
        if (newContent.length > maxLength) return;

        const prevContent = last.content;
        last.content = newContent;

        RestAPI.patch({
            url: `/channels/${channelId}/messages/${last.id}`,
            body: { content: newContent },
        }).catch(() => {
            if (lastByChannel.get(channelId)?.id === last.id) {
                last.content = prevContent;
            }
            showToast?.("MessageBurst: failed to edit previous message.", "warning");
        });

        return { cancel: true };
    },
});
