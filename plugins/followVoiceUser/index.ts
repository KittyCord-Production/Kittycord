import { addContextMenuItem } from "@api/ContextMenu";
import { sendGatewayPayload } from "@api/Gateway";
import { definePluginSettings } from "@api/Settings";
import { RelationshipStore, UserStore, VoiceStateStore } from "@api/Stores";
import { EquicordDevs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

interface FollowedUser {
    userId: string;
    lastChannelId: string | null;
}

let followed: FollowedUser | null = null;
let removeMenu: (() => void) | null = null;

const settings = definePluginSettings({
    onlyWhenInVoice: {
        type: OptionType.BOOLEAN,
        default: true,
        description: "Only follow the user when you are in a voice channel",
    },
    leaveWhenUserLeaves: {
        type: OptionType.BOOLEAN,
        default: false,
        description: "Leave the voice channel when the user leaves. (That can cause you to sometimes enter infinite leave/join loop)",
    },
});

function isFriend(userId: string): boolean {
    const rel = RelationshipStore.getRelationship(userId);
    return rel?.type === 1;
}

definePlugin({
    name: "FollowVoiceUser",
    description: "Follow a friend in voice chat.",
    tags: ["Voice"],
    authors: [EquicordDevs.TheArmagan],
    settings,

    start() {
        removeMenu = addContextMenuItem("user-context", {
            icon: "icons/UserArrowDiagonalBottomRight.svg",
            id: "fvu-follow-user",
            label: "Follow User",
            separatorBefore: true,
            render: ({ userId }) => !userId || UserStore.getCurrentUser()?.id === userId || !isFriend(userId) ? null : { checked: followed?.userId === userId },
            onClick(event) {
                const userId = event.userId;
                if (!userId || UserStore.getCurrentUser()?.id === userId || !isFriend(userId)) return;
                followed = followed?.userId === userId ? null : { userId, lastChannelId: null };
            },
        });
    },

    stop() {
        removeMenu?.();
        removeMenu = null;
        followed = null;
    },

    gateway: {
        VOICE_STATE_UPDATE(vs: { user_id?: string | number; channel_id?: string | null; guild_id?: string | null }) {
            const uid = vs?.user_id !== undefined ? String(vs.user_id) : "";
            if (!followed || uid !== followed.userId) return;
            if (!isFriend(followed.userId)) return;
            const me = UserStore.getCurrentUser();
            const myState = me?.id ? VoiceStateStore.getVoiceStateForUser(me.id) : undefined;
            if (settings.store.onlyWhenInVoice && !myState?.channel_id) return;

            if (vs.channel_id && vs.channel_id !== followed.lastChannelId) {
                followed.lastChannelId = vs.channel_id;
                if (vs.channel_id === myState?.channel_id) return;
                try {
                    sendGatewayPayload(4, {
                        guild_id: vs.guild_id ?? null,
                        channel_id: vs.channel_id,
                        self_mute: Boolean(myState?.self_mute),
                        self_deaf: Boolean(myState?.self_deaf),
                    });
                } catch {}
            } else if (!vs.channel_id) {
                followed.lastChannelId = null;
                if (!settings.store.leaveWhenUserLeaves || !myState?.channel_id) return;
                try {
                    sendGatewayPayload(4, {
                        guild_id: myState.guild_id ?? null,
                        channel_id: null,
                        self_mute: Boolean(myState.self_mute),
                        self_deaf: Boolean(myState.self_deaf),
                    });
                } catch {}
            }
        },
        RELATIONSHIP_REMOVE(data: { id?: string | number }) {
            const removedId = data?.id !== undefined ? String(data.id) : "";
            if (followed && removedId === followed.userId) {
                followed = null;
            }
        },
    },
});
