import { RestAPI } from "@api/RestAPI";
import { definePluginSettings } from "@api/Settings";
import { UserStore, VoiceStateStore } from "@api/Stores";
import { Devs } from "@utils/constants";
import { showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const MIN_OTHERS = 2;
const WINDOW_MS = 120_000;
const COOLDOWN_MS = 10_000;

type Seat = {
    guild: string;
    channel: string;
};

type Mark = {
    to: Seat | null;
    since: number;
};

const settings = definePluginSettings({
    threshold: {
        type: OptionType.NUMBER,
        displayName: "Follow threshold",
        description: "Percent of your voice channel that has to move before you follow, from 50 to 100.",
        default: 75,
    },
});

let passive = new Map<string, Seat | null>();
let bots = new Set<string>();
let home: Seat | null = null;
let marks = new Map<string, Mark>();
let cooldown = 0;
let active = false;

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
        if (isRecord(json.member) && isRecord(json.member.user) && json.member.user.bot === true) bots.add(userId);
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

function channelUsers(guild: string, channel: string): string[] {
    const ids: string[] = [];
    const add = (userId: string) => {
        if (!ids.includes(userId)) ids.push(userId);
    };
    for (const state of VoiceStateStore.getVoiceStatesForChannel(channel)) {
        const userId = idField(state?.user_id);
        if (!userId || passive.has(userId)) continue;
        if (idField(state?.guild_id) === guild) add(userId);
    }
    for (const [userId, seat] of passive) {
        if (seat && seat.guild === guild && seat.channel === channel) add(userId);
    }
    return ids;
}

function isBot(userId: string): boolean {
    return bots.has(userId) || UserStore.getUser(userId)?.bot === true;
}

function sameSeat(a: Seat | null, b: Seat | null): boolean {
    if (a === null || b === null) return a === b;
    return a.guild === b.guild && a.channel === b.channel;
}

function settle(me: string): void {
    const spot = seatFor(me) ?? null;
    if (sameSeat(spot, home)) return;
    home = spot;
    marks.clear();
    if (!spot) return;
    for (const userId of channelUsers(spot.guild, spot.channel)) {
        if (userId === me || isBot(userId)) continue;
        marks.set(userId, { to: null, since: 0 });
    }
}

function evaluate(where: Seat): Seat | null {
    const at = Date.now();
    for (const [userId, mark] of marks) {
        if (mark.to !== null && at - mark.since > WINDOW_MS) marks.delete(userId);
    }
    if (at < cooldown || marks.size < MIN_OTHERS) return null;
    const tally = new Map<string, number>();
    for (const mark of marks.values()) {
        if (mark.to && mark.to.guild === where.guild) {
            tally.set(mark.to.channel, (tally.get(mark.to.channel) ?? 0) + 1);
        }
    }
    let bestChannel: string | null = null;
    let bestCount = 0;
    for (const [channel, count] of tally) {
        if (count > bestCount) {
            bestChannel = channel;
            bestCount = count;
        }
    }
    if (!bestChannel) return null;
    const total = marks.size;
    const threshold = Math.min(100, Math.max(50, Number(settings.store.threshold) || 75));
    if (bestCount * 100 < threshold * total) return null;
    cooldown = at + COOLDOWN_MS;
    return { guild: where.guild, channel: bestChannel };
}

async function follow(target: Seat): Promise<void> {
    const ok = await RestAPI.patch({
        url: `/guilds/${target.guild}/members/@me`,
        body: { channel_id: target.channel },
    }).then(() => true, () => false);
    if (!active) return;
    showToast?.(ok ? "Followed the group." : "Couldn't follow the group.");
}

function handleLive(data: Record<string, unknown>): void {
    const user = idField(data.user_id);
    if (!user) return;
    const me = UserStore.getCurrentUser()?.id;
    if (!me) return;
    const guild = idField(data.guild_id);
    if (!guild) {
        passive.delete(user);
        return;
    }
    if (isRecord(data.member) && isRecord(data.member.user) && data.member.user.bot === true) bots.add(user);
    passive.delete(user);
    if (user === me) {
        settle(me);
        return;
    }
    if (isBot(user)) return;
    const where = home;
    if (!where) return;
    const spot = seatFor(user);
    if (spot && sameSeat(spot, where)) {
        marks.set(user, { to: null, since: 0 });
    } else if (spot && marks.has(user)) {
        marks.set(user, { to: spot, since: Date.now() });
    } else if (!spot) {
        marks.delete(user);
    }
    const target = evaluate(where);
    if (target) void follow(target);
}

definePlugin({
    name: "FollowMajority",
    description: "Moves you into another voice channel when most of the people in yours go there. It moves you automatically as you, so use it with care.",
    tags: ["Voice"],
    authors: [Devs.Kittycord],
    settings,

    start() {
        passive = new Map();
        bots = new Set();
        home = null;
        marks = new Map();
        cooldown = 0;
        active = true;
        const me = UserStore.getCurrentUser()?.id;
        if (me) settle(me);
    },

    stop() {
        active = false;
        passive = new Map();
        bots = new Set();
        home = null;
        marks = new Map();
        cooldown = 0;
    },

    gateway: {
        READY() {
            passive = new Map();
        },
        READY_SUPPLEMENTAL() {
            passive = new Map();
            const me = UserStore.getCurrentUser()?.id;
            if (me) settle(me);
        },
        GUILD_CREATE(data: unknown) {
            if (!isRecord(data)) return;
            const guild = idField(data.id);
            if (guild) clearGuild(guild);
            const me = UserStore.getCurrentUser()?.id;
            if (me) settle(me);
        },
        GUILD_DELETE(data: unknown) {
            if (!isRecord(data) || data.unavailable === true) return;
            const guild = idField(data.id);
            if (!guild) return;
            clearGuild(guild);
            const me = UserStore.getCurrentUser()?.id;
            if (me) settle(me);
        },
        VOICE_STATE_UPDATE(data: unknown) {
            if (!isRecord(data)) return;
            handleLive(data);
        },
        PASSIVE_UPDATE_V2(data: unknown) {
            if (!isRecord(data)) return;
            const guild = idField(data.guild_id);
            if (!guild) return;
            if (data.updated_voice_states !== undefined) readSeats(data.updated_voice_states, guild);
            if (Array.isArray(data.removed_voice_states)) {
                for (const item of data.removed_voice_states) {
                    const userId = isRecord(item) ? idField(item.user_id) : idField(item);
                    if (userId) passive.set(userId, null);
                }
            }
            const me = UserStore.getCurrentUser()?.id;
            if (me) settle(me);
        },
    },
});
