import { addContextMenuItem, updateContextMenuItem } from "@api/ContextMenu";
import { sendGatewayPayload } from "@api/Gateway";
import { dismissNotice, showNotice } from "@api/Notices";
import { RestAPI } from "@api/RestAPI";
import { definePluginSettings } from "@api/Settings";
import { ChannelStore, PermissionStore, UserStore, VoiceStateStore } from "@api/Stores";
import { Devs, EquicordDevs, PermissionsBits } from "@utils/constants";
import { showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

let waitingChannelId: string | null = null;
let waitingChannelMeta: Record<string, any> | null = null;
let activeNoticeId: string | null = null;
let removeMenu: (() => void) | null = null;
let running = false;

function isGuildVoiceChannel(ch: Record<string, any> | null | undefined): boolean {
    if (!ch || !ch.guild_id) return false;
    const t = Number(ch.type);
    return t === 2 || t === 13;
}

async function resolveChannel(channelId: string): Promise<Record<string, any> | undefined> {
    const cached = ChannelStore.getChannel(channelId);
    if (cached) return cached;
    try {
        const res = await RestAPI.get<Record<string, any>>({ url: `/channels/${channelId}` });
        if (res.ok && res.body?.id) return res.body;
    } catch {
        // ignore
    }
    return undefined;
}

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
    updateContextMenuItem("channel-context", "vc-wait-for-slot", {
        label: channelId ? "Leave Queue" : "Join Queue",
        icon: "icons/Hourglass.svg",
    });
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
        showToast?.(`WaitForSlot: slot opened in #${ch.name || targetId}, joining!`, "success");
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
                showToast?.(`WaitForSlot: joining #${ch.name || targetId}!`, "success");
            },
        });
        activeNoticeId = noticeId;
        showToast?.(`WaitForSlot: a slot opened in #${ch.name || targetId}!`, "info");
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
            showToast?.(`WaitForSlot: queued for #${ch.name || channelId}.`, "success");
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

definePlugin({
    name: "WaitForSlot",
    description: "Automatically join a full voice channel when a slot opens.",
    tags: ["Servers", "Utility", "Voice"],
    authors: [EquicordDevs.omaw, Devs.prism],
    settings,

    start() {
        running = true;
        removeMenu = addContextMenuItem("channel-context", {
            icon: "icons/Hourglass.svg",
            id: "vc-wait-for-slot",
            label: "Join Queue",
            render({ channelId }) {
                const ch = channelId ? ChannelStore.getChannel(channelId) : undefined;
                if (!channelId || !ch) return {};
                const limit = Number(ch.user_limit ?? 0);
                if (Number(ch.type) !== 2 || !limit || PermissionStore.can(PermissionsBits.MOVE_MEMBERS, ch)) return null;
                if (VoiceStateStore.getVoiceStatesForChannel(channelId).length < limit) return null;
                return { label: waitingChannelId === channelId ? "Leave Queue" : "Join Queue" };
            },
            onClick(event) {
                const channelId = event.channelId;
                if (!channelId) {
                    showToast?.("Right-click a server voice channel to join its queue.", "warning");
                    return;
                }
                const handleChannel = (ch: Record<string, any> | undefined) => {
                    if (!running) return;
                    if (!isGuildVoiceChannel(ch) || !ch) {
                        showToast?.("Right-click a server voice channel to join its queue.", "warning");
                        return;
                    }
                    const chName = ch.name || channelId;
                    if (waitingChannelId === channelId) {
                        setWaitingChannel(null);
                        showToast?.(`WaitForSlot: left queue for #${chName}.`, "info");
                        return;
                    }
                    const limit = Number(ch.user_limit ?? 0);
                    const occupants = VoiceStateStore.getVoiceStatesForChannel(channelId);
                    if (PermissionStore.can(PermissionsBits.MOVE_MEMBERS, ch)) return;
                    if (!limit || occupants.length < limit) {
                        showToast?.(`There is already room in #${chName}.`, "info");
                        return;
                    }
                    setWaitingChannel(channelId, ch);
                    showToast?.(
                        `WaitForSlot: queued for #${chName} (${occupants.length}/${limit} users). Click again to cancel.`,
                        "success",
                    );
                };
                const cached = ChannelStore.getChannel(channelId);
                if (cached) {
                    handleChannel(cached);
                } else {
                    void resolveChannel(channelId).then(handleChannel);
                }
            },
        });
    },

    stop() {
        running = false;
        if (activeNoticeId) {
            dismissNotice(activeNoticeId);
            activeNoticeId = null;
        }
        removeMenu?.();
        removeMenu = null;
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
