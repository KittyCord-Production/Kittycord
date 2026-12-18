import { ChannelStore, UserStore, VoiceStateStore } from "@api/Stores";
import { registerStyle, unregisterStyle } from "@api/Styles";
import { EquicordDevs } from "@utils/constants";
import definePlugin from "@utils/types";

const STYLE_ID = "full-vc-pfp";
const BASE_CSS = `
div[data-selenium-video-tile] div[role="img"] {
    width: 100% !important;
    height: 100% !important;
    border-radius: unset !important;
    background: center / contain no-repeat;
    background-image: var(--full-res-avatar);
}
div[data-selenium-video-tile] div[role="img"] > * {
    display: none;
}
`;

let started = false;

function getUserAvatarUrl(userId: string, guildId?: string): string | null {
    const user = UserStore.getUser(userId);
    const hash = typeof user?.avatar === "string" && user.avatar ? user.avatar : null;
    if (guildId && typeof user?.guild_avatar === "string" && user.guild_avatar) {
        const ext = user.guild_avatar.startsWith("a_") ? "gif" : "webp";
        return `https://cdn.discordapp.com/guilds/${guildId}/users/${userId}/avatars/${user.guild_avatar}.${ext}?size=1024`;
    }
    if (hash) {
        const ext = hash.startsWith("a_") ? "gif" : "webp";
        return `https://cdn.discordapp.com/avatars/${userId}/${hash}.${ext}?size=1024`;
    }
    const idx = /^\d+$/.test(userId) ? Number((BigInt(userId) >> 22n) % 6n) : 0;
    return `https://cdn.discordapp.com/embed/avatars/${idx}.png`;
}

function syncVoiceStyles(): void {
    if (!started) return;
    const me = UserStore.getCurrentUser();
    const myVoice = me?.id ? VoiceStateStore.getVoiceStateForUser(String(me.id)) : undefined;
    const channelId = myVoice?.channel_id ? String(myVoice.channel_id) : "";
    const rules: string[] = [];
    if (channelId) {
        const guildId = ChannelStore.getChannel(channelId)?.guild_id ? String(ChannelStore.getChannel(channelId)?.guild_id) : undefined;
        for (const vs of VoiceStateStore.getVoiceStatesForChannel(channelId)) {
            const uid = vs?.user_id ? String(vs.user_id) : "";
            if (!uid) continue;
            const url = getUserAvatarUrl(uid, guildId);
            if (url) {
                rules.push(`div[data-selenium-video-tile][data-user-id="${uid}"] { --full-res-avatar: url("${url}"); }`);
            }
        }
    }
    registerStyle(STYLE_ID, rules.length ? `${BASE_CSS}\n${rules.join("\n")}` : BASE_CSS);
}

definePlugin({
    name: "FullVCPFP",
    description: "Makes avatars take up the entire vc tile",
    tags: ["Appearance", "Voice"],
    authors: [EquicordDevs.mochienya],

    start() {
        started = true;
        syncVoiceStyles();
    },

    stop() {
        started = false;
        unregisterStyle(STYLE_ID);
    },

    gateway: {
        READY() {
            syncVoiceStyles();
        },
        VOICE_STATE_UPDATE() {
            syncVoiceStyles();
        },
    },
});
