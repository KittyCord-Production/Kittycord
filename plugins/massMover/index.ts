import { addContextMenuItem } from "@api/ContextMenu";
import { RestAPI } from "@api/RestAPI";
import { ChannelStore, UserStore, VoiceStateStore } from "@api/Stores";
import { Devs } from "@utils/constants";
import { showToast } from "@utils/native";
import definePlugin from "@utils/types";

const DELAY_MS = 300;
const HERE_ID = "mass-mover-here";
const THERE_ID = "mass-mover-there";

type Seat = {
    guild: string;
    channel: string;
};

type Plan = {
    guild: string;
    users: string[];
    to: string;
};

let passive = new Map<string, Seat | null>();
let removers: (() => void)[] = [];
let run = 0;
const timers = new Set<number>();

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

function occupiedByOtherGuild(channel: string, guild: string): boolean {
    for (const state of VoiceStateStore.getVoiceStatesForChannel(channel)) {
        const userId = idField(state?.user_id);
        if (!userId || passive.has(userId)) continue;
        const stateGuild = idField(state?.guild_id);
        if (stateGuild && stateGuild !== guild) return true;
    }
    for (const seat of passive.values()) {
        if (seat && seat.channel === channel && seat.guild !== guild) return true;
    }
    return false;
}

function plan(here: boolean, channel: string): Plan | null {
    const me = UserStore.getCurrentUser()?.id;
    const mine = me ? seatFor(me) : undefined;
    if (!mine) return null;
    if (mine.channel === channel) return null;
    if (occupiedByOtherGuild(channel, mine.guild)) return null;
    const target = ChannelStore.getChannel(channel);
    if (target && typeof target.guild_id === "string" && target.guild_id !== mine.guild) return null;
    const from = here ? mine.channel : channel;
    const to = here ? channel : mine.channel;
    const users = channelUsers(mine.guild, from);
    if (users.length === 0) return null;
    return { guild: mine.guild, users, to };
}

async function isVoice(channel: string): Promise<boolean> {
    try {
        const { body } = await RestAPI.get({ url: `/channels/${channel}` });
        return body?.type === 2 || body?.type === 13;
    } catch {
        return false;
    }
}

function wait(ms: number): Promise<void> {
    return new Promise(resolve => {
        const id = setTimeout(() => {
            timers.delete(id);
            resolve();
        }, ms);
        timers.add(id);
    });
}

async function relocate(guild: string, users: string[], target: string, current: number): Promise<void> {
    let moved = 0;
    for (const [index, user] of users.entries()) {
        if (current !== run) return;
        if (index > 0) await wait(DELAY_MS);
        if (current !== run) return;
        const ok = await RestAPI.patch({
            url: `/guilds/${guild}/members/${user}`,
            body: { channel_id: target },
        }).then(() => true, () => false);
        if (ok) moved += 1;
    }
    if (current !== run) return;
    const total = users.length;
    const message = moved === 0
        ? "Couldn't move anyone."
        : moved === 1 && total === 1
            ? "Moved 1 person."
            : moved === total
                ? `Moved ${moved} people.`
                : `Moved ${moved} of ${total} people.`;
    showToast?.(message);
}

async function runMove(here: boolean, channel: string | undefined): Promise<void> {
    if (!channel) return;
    const move = plan(here, channel);
    if (!move) {
        showToast?.("Join a voice channel first.");
        return;
    }
    if (!await isVoice(move.to)) {
        showToast?.("That isn't a voice channel.");
        return;
    }
    await relocate(move.guild, move.users, move.to, run);
}

definePlugin({
    name: "MassMover",
    description: "Right click a voice channel to move everyone from your voice channel into it, or everyone in it into yours. Moves people one by one as you, so use it with care.",
    tags: ["Voice", "Servers"],
    authors: [Devs.Kittycord],

    start() {
        passive = new Map();
        run += 1;
        removers = [
            addContextMenuItem("channel-context", {
                id: HERE_ID,
                label: "Move everyone here",
                requires: "channel",
                render: ({ channelId }) => channelId && plan(true, channelId) ? {} : null,
                onClick(event) {
                    void runMove(true, event.channelId);
                },
            }),
            addContextMenuItem("channel-context", {
                id: THERE_ID,
                label: "Move everyone from here to my channel",
                requires: "channel",
                render: ({ channelId }) => channelId && plan(false, channelId) ? {} : null,
                onClick(event) {
                    void runMove(false, event.channelId);
                },
            }),
        ];
    },

    stop() {
        run += 1;
        for (const id of timers) clearTimeout(id);
        timers.clear();
        for (const remove of removers) remove();
        removers = [];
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
        },
    },
});
