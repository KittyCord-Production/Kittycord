import { NavContextMenuPatchCallback } from "@api/ContextMenu";
import { sendGatewayPayload } from "@api/Gateway";
import { dismissNotice, showNotice } from "@api/Notices";
import { definePluginSettings } from "@api/Settings";
import { ChannelStore, PermissionStore, UserStore, VoiceStateStore } from "@api/Stores";
import { Devs, EquicordDevs, PermissionsBits } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

let waitingChannelId: string | null = null;
let waitingChannelMeta: Record<string, any> | null = null;
let activeNoticeId: string | null = null;
let running = false;

function joinVoice(channel: Record<string, any>) {
    const me = UserStore.getCurrentUser();
    const current = me?.id ? VoiceStateStore.getVoiceStateForUser(me.id) : undefined;
    sendGatewayPayload(4, {
        guild_id: channel.guild_id,
        channel_id: channel.id,
        self_mute: Boolean(current?.self_mute),
        self_deaf: Boolean(current?.self_deaf),
    });
}

function setWaitingChannel(channelId: string | null, meta?: Record<string, any> | null) {
    waitingChannelId = channelId;
    waitingChannelMeta = channelId ? (meta ?? ChannelStore.getChannel(channelId) ?? waitingChannelMeta) : null;
}

function checkWaitingChannel(): void {
    if (!waitingChannelId) return;
    const me = UserStore.getCurrentUser();
    if (me?.id && VoiceStateStore.getVoiceStateForUser(me.id)?.channel_id === waitingChannelId) {
        setWaitingChannel(null);
        return;
    }
    const ch = ChannelStore.getChannel(waitingChannelId) ?? waitingChannelMeta;
    if (!ch) {
        setWaitingChannel(null);
        return;
    }
    const limit = Number(ch.user_limit ?? 0);
    const occupants = VoiceStateStore.getVoiceStatesForChannel(waitingChannelId);
    if (limit > 0 && occupants.length >= limit) return;

    const targetId = waitingChannelId;
    setWaitingChannel(null);
    if (settings.store.autoJoin) {
        joinVoice(ch);
    } else {
        if (activeNoticeId) {
            dismissNotice(activeNoticeId);
            activeNoticeId = null;
        }
        const noticeId = showNotice({
            message: `Hey, someone just left #${ch.name || targetId} and there's a spot for you now!`,
            buttonText: "Join",
            callback() {
                dismissNotice(noticeId);
                if (activeNoticeId === noticeId) activeNoticeId = null;
                joinVoice(ch);
            },
        });
        activeNoticeId = noticeId;
    }
}

function promptIfFull(channelId: string): void {
    if (!channelId || waitingChannelId === channelId) return;
    const ch = ChannelStore.getChannel(channelId);
    if (!ch || Number(ch.type) !== 2 || !ch.guild_id) return;
    if (PermissionStore.can(PermissionsBits.MOVE_MEMBERS, ch)) return;
    const limit = Number(ch.user_limit ?? 0);
    if (!limit) return;
    const me = UserStore.getCurrentUser();
    const occupants = VoiceStateStore.getVoiceStatesForChannel(channelId);
    if (me?.id && occupants.some(o => o?.user_id === me.id)) return;
    if (occupants.length < limit) return;

    if (activeNoticeId) {
        dismissNotice(activeNoticeId);
        activeNoticeId = null;
    }
    const noticeId = showNotice({
        message: `Voice channel ${ch.name || channelId} is full. Wait for a slot?`,
        buttonText: "Wait",
        callback() {
            dismissNotice(noticeId);
            if (activeNoticeId === noticeId) activeNoticeId = null;
            setWaitingChannel(channelId);
        },
    });
    activeNoticeId = noticeId;
}

const settings = definePluginSettings({
    autoJoin: {
        type: OptionType.BOOLEAN,
        description: "Join the channel immediately instead of showing a notice.",
        default: false,
    },
});

const ChannelContext: NavContextMenuPatchCallback = (children, { channelId }) => {
    const ch = channelId ? ChannelStore.getChannel(channelId) : undefined;
    if (!channelId || !ch || Number(ch.type) !== 2 || !Number(ch.user_limit ?? 0)) return;
    if (PermissionStore.can(PermissionsBits.MOVE_MEMBERS, ch)) return;
    if (VoiceStateStore.getVoiceStatesForChannel(channelId).length < Number(ch.user_limit)) return;
    const isWaiting = waitingChannelId === channelId;
    children.splice(-1, 0, {
        id: "vc-wait-for-slot",
        label: isWaiting ? "Leave Queue" : "Join Queue",
        onClick: () => setWaitingChannel(isWaiting ? null : channelId, ch),
    });
};

definePlugin({
    name: "WaitForSlot",
    description: "Automatically join a full voice channel when a slot opens.",
    tags: ["Servers", "Utility", "Voice"],
    authors: [EquicordDevs.omaw, Devs.prism],
    settings,

    contextMenus: {
        "channel-context": ChannelContext,
    },

    start() {
        running = true;
    },

    stop() {
        running = false;
        if (activeNoticeId) {
            dismissNotice(activeNoticeId);
            activeNoticeId = null;
        }
        waitingChannelId = null;
        waitingChannelMeta = null;
    },

    gateway: {
        CHANNEL_DELETE(ch: { id?: string }) {
            if (waitingChannelId && ch?.id === waitingChannelId) {
                setWaitingChannel(null);
            }
        },
        CHANNEL_UPDATE(ch: { id?: string }) {
            if (waitingChannelId && ch?.id === waitingChannelId) {
                checkWaitingChannel();
            }
        },
        VOICE_STATE_UPDATE() {
            checkWaitingChannel();
        },
    },

    gatewaySend: {
        VOICE_STATE_UPDATE(data: { channel_id?: string | null }) {
            if (typeof data?.channel_id === "string") {
                promptIfFull(data.channel_id);
            }
        },
    },
});
