import { BadgePosition } from "@api/Badges";
import { addContextMenuItem } from "@api/ContextMenu";
import { definePluginSettings } from "@api/Settings";
import { ChannelStore, GuildStore, UserStore, VoiceStateStore } from "@api/Stores";
import { copyToClipboard } from "@utils/clipboard";
import { Devs } from "@utils/constants";
import { showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const ICON = "https://raw.githubusercontent.com/KittyCord-Production/Kittycord/phoenix/web/plugins/voice-channel-info/speaker.png";
const BADGE_ID = "voice_channel_info";
const MENU_ID = "voice-channel-info-copy-link";

type Seat = {
    guild: string;
    channel: string;
};

const settings = definePluginSettings({
    showSelf: {
        type: OptionType.BOOLEAN,
        displayName: "Show for myself",
        description: "Also show the badge on your own profile.",
        default: false,
    },
});

let passive = new Map<string, Seat | null>();
let removeMenu: (() => void) | null = null;

function isRecord(value: unknown): value is Record<string, unknown> {
    return typeof value === "object" && value !== null && !Array.isArray(value);
}

function idField(value: unknown): string | undefined {
    if (typeof value === "string" && value) return value;
    if (typeof value === "number") return String(value);
    return undefined;
}

function readSeats(json: unknown, guild: string | undefined): void {
    if (Array.isArray(json)) {
        for (const item of json) readSeats(item, guild);
        return;
    }
    if (!isRecord(json)) return;
    const scope = idField(json.guild_id) ?? idField(json.id) ?? guild;
    const userId = idField(json.user_id);
    if (userId && scope) {
        const channel = idField(json.channel_id);
        passive.set(userId, channel ? { guild: scope, channel } : null);
    }
    if (json.voice_states !== undefined) readSeats(json.voice_states, scope);
    if (json.guilds !== undefined) readSeats(json.guilds, undefined);
}

function seatFor(userId: string): Seat | undefined {
    if (passive.has(userId)) return passive.get(userId) ?? undefined;
    const state = VoiceStateStore.getVoiceStateForUser(userId);
    if (typeof state?.guild_id !== "string" || typeof state?.channel_id !== "string") return undefined;
    return { guild: state.guild_id, channel: state.channel_id };
}

function clearGuild(guild: string): void {
    for (const [userId, seat] of passive) {
        if (seat && seat.guild === guild) passive.delete(userId);
    }
}

function description(seat: Seat): string | undefined {
    const channel = ChannelStore.getChannel(seat.channel);
    const channelName = typeof channel?.name === "string" ? channel.name : undefined;
    if (!channelName) return undefined;
    const guild = GuildStore.getGuild(seat.guild);
    const guildName = typeof guild?.name === "string" ? guild.name : undefined;
    return guildName ? `In voice: ${channelName} (${guildName})` : `In voice: ${channelName}`;
}

function badgesFor(userId: string): Equicord.ProfileBadge[] {
    const me = UserStore.getCurrentUser()?.id;
    if (me === userId && !settings.store.showSelf) return [];
    const seat = seatFor(userId);
    if (!seat) return [];
    const text = description(seat);
    if (!text) return [];
    return [{
        id: BADGE_ID,
        description: text,
        iconSrc: ICON,
        position: BadgePosition.START,
    }];
}

definePlugin({
    name: "VoiceChannelInfo",
    description: "Shows which voice channel someone is in as a profile badge.",
    tags: ["Voice", "Appearance"],
    authors: [Devs.Kittycord],
    enabledByDefault: true,
    settings,

    userProfileBadges: [{
        id: BADGE_ID,
        position: BadgePosition.START,
        getBadges: ({ userId }) => badgesFor(userId),
    }],

    start() {
        passive = new Map();
        removeMenu = addContextMenuItem("user-context", {
            id: MENU_ID,
            label: "Copy voice channel link",
            requires: "user",
            render: ({ userId }) => userId && seatFor(userId) ? {} : null,
            onClick(event) {
                const seat = event.userId ? seatFor(event.userId) : undefined;
                if (!seat) return;
                copyToClipboard?.(`https://discord.com/channels/${seat.guild}/${seat.channel}`);
                showToast?.("Copied.");
            },
        });
    },

    stop() {
        removeMenu?.();
        removeMenu = null;
        passive = new Map();
    },

    gateway: {
        READY() {
            passive = new Map();
        },
        READY_SUPPLEMENTAL() {
            passive = new Map();
        },
        VOICE_STATE_UPDATE(data: unknown) {
            if (!isRecord(data)) return;
            const userId = idField(data.user_id);
            if (userId) passive.delete(userId);
        },
        GUILD_CREATE(data: unknown) {
            if (!isRecord(data)) return;
            const guild = idField(data.id);
            if (guild) clearGuild(guild);
        },
        GUILD_DELETE(data: unknown) {
            if (!isRecord(data) || data.unavailable === true) return;
            const guild = idField(data.id);
            if (guild) clearGuild(guild);
        },
        VOICE_STATE_UPDATE_BATCH(data: unknown) {
            readSeats(data, undefined);
        },
        PASSIVE_UPDATE_V2(data: unknown) {
            if (!isRecord(data)) return;
            const guild = idField(data.guild_id);
            if (!guild) return;
            if (data.updated_voice_states !== undefined) readSeats(data.updated_voice_states, guild);
            if (Array.isArray(data.removed_voice_states)) {
                for (const item of data.removed_voice_states) {
                    const userId = isRecord(item) ? idField(item.user_id) : idField(item);
                    if (!userId) continue;
                    const seat = seatFor(userId);
                    if (seat?.guild === guild) passive.set(userId, null);
                }
            }
        },
    },
});
