import { RestAPI } from "@api/RestAPI";
import { ChannelStore, GuildStore, MessageStore } from "@api/Stores";
import { Devs } from "@utils/constants";
import { showToast } from "@utils/native";
import definePlugin from "@utils/types";

const MAX_HISTORY = 50;
const recentByChannel = new Map<string, string[]>(); // channelId -> message IDs (oldest -> newest)

const PLUS_CUSTOM_RE = /^(\++)<a?:([a-zA-Z0-9_]+):(\d+)>$/;
const PLUS_SHORTCODE_RE = /^(\++):([a-zA-Z0-9_~-]+):$/;
const PLUS_UNICODE_RE = /^(\++)((?:[\p{Regional_Indicator}]{2}|[#*0-9]\uFE0F?\u20E3|\p{Extended_Pictographic}(?:\p{Emoji_Modifier}|\uFE0F|\u200D\p{Extended_Pictographic})*))$/u;

function resolveShortcodeEmoji(channelId: string, name: string): string | null {
    const needle = name.toLowerCase();
    const currentGuildId = ChannelStore.getChannel(channelId)?.guild_id ? String(ChannelStore.getChannel(channelId)?.guild_id) : null;
    const guilds = GuildStore.getGuilds();
    const ordered = currentGuildId
        ? [
            ...guilds.filter(g => String(g?.id) === currentGuildId),
            ...guilds.filter(g => String(g?.id) !== currentGuildId),
        ]
        : guilds;
    for (const guild of ordered) {
        const emojis: any[] = Array.isArray(guild?.emojis) ? guild.emojis : [];
        const match = emojis.find(e => e?.id && typeof e?.name === "string" && e.name.toLowerCase() === needle);
        if (match) {
            return encodeURIComponent(`${match.name}:${match.id}`);
        }
    }
    return null;
}

function compareSnowflake(a: string, b: string): number {
    if (a.length !== b.length) return a.length - b.length;
    return a < b ? -1 : a > b ? 1 : 0;
}

function getOrderedChannelMessageIds(channelId: string): string[] {
    const seen = new Set<string>();
    const tracked = recentByChannel.get(channelId);
    if (tracked) {
        for (const id of tracked) seen.add(id);
    }
    const cached = MessageStore.getMessages(channelId, MAX_HISTORY);
    if (Array.isArray(cached)) {
        for (const m of cached) {
            if (typeof m?.id === "string") seen.add(m.id);
        }
    }
    return [...seen].sort(compareSnowflake);
}

definePlugin({
    name: "BetterPlusReacts",
    description: "The amount of plus before :emoji: is the message to add it to",
    authors: [Devs.Joona],
    tags: ["Chat", "Emotes"],

    stop() {
        recentByChannel.clear();
    },

    gateway: {
        MESSAGE_CREATE(msg: { channel_id?: string; id?: string; }) {
            if (typeof msg?.channel_id !== "string" || typeof msg?.id !== "string") return;
            let list = recentByChannel.get(msg.channel_id);
            if (!list) {
                list = [];
                recentByChannel.set(msg.channel_id, list);
            }
            if (!list.includes(msg.id)) {
                list.push(msg.id);
                if (list.length > MAX_HISTORY) list.shift();
            }
        },
        MESSAGE_DELETE(data: { channel_id?: string; id?: string; }) {
            if (typeof data?.channel_id !== "string" || typeof data?.id !== "string") return;
            const list = recentByChannel.get(data.channel_id);
            if (!list) return;
            const idx = list.indexOf(data.id);
            if (idx !== -1) list.splice(idx, 1);
        },
        MESSAGE_DELETE_BULK(data: { channel_id?: string; ids?: string[]; }) {
            if (typeof data?.channel_id !== "string" || !Array.isArray(data?.ids)) return;
            const list = recentByChannel.get(data.channel_id);
            if (!list) return;
            const drop = new Set(data.ids);
            recentByChannel.set(data.channel_id, list.filter(id => !drop.has(id)));
        },
    },

    onBeforeMessageSend(channelId, message) {
        const raw = message.content?.trim();
        if (!raw || !raw.startsWith("+")) return;

        let count = 0;
        let encodedEmoji = "";

        const cm = raw.match(PLUS_CUSTOM_RE);
        if (cm) {
            count = cm[1].length;
            encodedEmoji = encodeURIComponent(`${cm[2]}:${cm[3]}`);
        } else {
            const sm = raw.match(PLUS_SHORTCODE_RE);
            if (sm) {
                const resolved = resolveShortcodeEmoji(channelId, sm[2]);
                if (!resolved) return;
                count = sm[1].length;
                encodedEmoji = resolved;
            } else {
                const um = raw.match(PLUS_UNICODE_RE);
                if (!um) return;
                count = um[1].length;
                encodedEmoji = encodeURIComponent(um[2]);
            }
        }

        const list = getOrderedChannelMessageIds(channelId);
        if (list.length < count) {
            showToast?.("BetterPlusReacts: not enough cached messages in this channel.", "warning");
            return { cancel: true };
        }
        const targetId = list[list.length - count];
        void RestAPI.put({
            url: `/channels/${channelId}/messages/${targetId}/reactions/${encodedEmoji}/@me`,
        }).catch(err => {
            showToast?.(`BetterPlusReacts: failed to add reaction (${err?.status ?? "error"}).`, "warning");
        });
        return { cancel: true };
    },
});
