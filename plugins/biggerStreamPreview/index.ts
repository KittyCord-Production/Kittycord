import { addContextMenuItem } from "@api/ContextMenu";
import { RestAPI } from "@api/RestAPI";
import { ChannelStore, VoiceStateStore } from "@api/Stores";
import { Devs } from "@utils/constants";
import { openModal } from "@utils/modal";
import definePlugin from "@utils/types";

interface TrackedStream {
    streamKey: string;
    guildId?: string;
    channelId: string;
    ownerId: string;
}

const cleanups: (() => void)[] = [];
const activeStreamsByUser = new Map<string, TrackedStream>();

function parseStreamKey(streamKey: string): TrackedStream | undefined {
    const parts = streamKey.split(":");
    if (parts[0] === "guild" && parts.length >= 4) {
        return { streamKey, guildId: parts[1], channelId: parts[2], ownerId: parts[3] };
    }
    if (parts[0] === "call" && parts.length >= 3) {
        return { streamKey, channelId: parts[1], ownerId: parts[2] };
    }
    return undefined;
}

function findStreamForUser(userId: string): TrackedStream | undefined {
    const tracked = activeStreamsByUser.get(userId);
    if (tracked) return tracked;

    const vs = userId ? VoiceStateStore.getVoiceStateForUser(userId) : undefined;
    if (!vs?.channel_id || !vs.self_stream) return undefined;

    const guildId = vs.guild_id || ChannelStore.getChannel(vs.channel_id)?.guild_id;
    const streamKey = guildId
        ? `guild:${guildId}:${vs.channel_id}:${userId}`
        : `call:${vs.channel_id}:${userId}`;
    return { streamKey, guildId, channelId: String(vs.channel_id), ownerId: userId };
}

function findStreamInChannel(channelId: string): TrackedStream | undefined {
    for (const stream of activeStreamsByUser.values()) {
        if (stream.channelId === channelId) return stream;
    }
    for (const vs of VoiceStateStore.getVoiceStatesForChannel(channelId)) {
        if (vs?.self_stream && typeof vs.user_id === "string") {
            return findStreamForUser(vs.user_id);
        }
    }
    return undefined;
}

async function openStreamPreview(userId: string): Promise<void> {
    const stream = findStreamForUser(userId);
    if (!stream) return;

    try {
        const res = await RestAPI.get<{ url?: string; }>({
            url: `/streams/${encodeURIComponent(stream.streamKey)}/preview`,
            query: { version: Date.now() },
        });
        const previewUrl = res.body?.url;
        if (!previewUrl) return;
        openModal({
            size: "xl",
            body: { type: "image", src: previewUrl, width: 720, height: 405 },
        });
    } catch { }
}

function streamOwner(event: { userId?: string; channelId?: string; }): string | undefined {
    return event.userId || (event.channelId ? findStreamInChannel(event.channelId)?.ownerId : undefined);
}

function handleContextClick(event: Equicord.UiClickEvent): void {
    const userId = streamOwner(event);
    if (!userId) return;
    void openStreamPreview(userId);
}

function renderStreamItem(context: Equicord.ContextMenuContext) {
    const userId = streamOwner(context);
    return userId && findStreamForUser(userId) ? {} : null;
}

definePlugin({
    name: "BiggerStreamPreview",
    description: "This plugin allows you to enlarge stream previews",
    tags: ["Media", "Appearance"],
    authors: [Devs.phil],
    isVencord: true,

    start() {
        cleanups.push(
            addContextMenuItem("user-context", {
                icon: "icons/ScreenStream.svg",
                id: "view-stream-preview",
                label: "View Stream Preview",
                separatorBefore: true,
                render: renderStreamItem,
                onClick: handleContextClick,
            }),
            addContextMenuItem("stream-context", {
                icon: "icons/ScreenStream.svg",
                id: "view-stream-preview",
                label: "View Stream Preview",
                separatorBefore: true,
                render: renderStreamItem,
                onClick: handleContextClick,
            }),
        );
    },

    stop() {
        while (cleanups.length) cleanups.pop()?.();
        activeStreamsByUser.clear();
    },

    gateway: {
        STREAM_CREATE(data: { stream_key?: string; }) {
            if (typeof data?.stream_key !== "string") return;
            const parsed = parseStreamKey(data.stream_key);
            if (parsed) activeStreamsByUser.set(parsed.ownerId, parsed);
        },
        STREAM_DELETE(data: { stream_key?: string; }) {
            if (typeof data?.stream_key !== "string") return;
            const parsed = parseStreamKey(data.stream_key);
            if (parsed) activeStreamsByUser.delete(parsed.ownerId);
        },
        VOICE_STATE_UPDATE(vs: { user_id?: string; channel_id?: string | null; guild_id?: string | null; self_stream?: boolean; }) {
            if (typeof vs?.user_id !== "string") return;
            if (!vs.channel_id || vs.self_stream === false) {
                activeStreamsByUser.delete(vs.user_id);
            } else if (vs.self_stream) {
                const guildId = typeof vs.guild_id === "string" ? vs.guild_id : ChannelStore.getChannel(vs.channel_id)?.guild_id;
                const streamKey = guildId
                    ? `guild:${guildId}:${vs.channel_id}:${vs.user_id}`
                    : `call:${vs.channel_id}:${vs.user_id}`;
                activeStreamsByUser.set(vs.user_id, {
                    streamKey,
                    guildId,
                    channelId: vs.channel_id,
                    ownerId: vs.user_id,
                });
            }
        },
    },
});
