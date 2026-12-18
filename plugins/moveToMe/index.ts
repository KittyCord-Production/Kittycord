import { addContextMenuItem } from "@api/ContextMenu";
import { RestAPI } from "@api/RestAPI";
import { UserStore, VoiceStateStore } from "@api/Stores";
import { Devs } from "@utils/constants";
import { showToast } from "@utils/native";
import definePlugin from "@utils/types";

type Seat = {
    guild: string;
    channel: string;
};

let removeMenu: (() => void) | null = null;
let passive = new Map<string, Seat | null>();

function isRecord(value: unknown): value is Record<string, unknown> {
    return typeof value === "object" && value !== null && !Array.isArray(value);
}

function idField(value: unknown): string | undefined {
    if (typeof value === "string" && value) return value;
    if (typeof value === "number") return String(value);
    return undefined;
}

function seatFor(userId: string): Seat | undefined {
    if (passive.has(userId)) return passive.get(userId) ?? undefined;
    const state = VoiceStateStore.getVoiceStateForUser(userId);
    if (typeof state?.guild_id !== "string" || typeof state?.channel_id !== "string") return undefined;
    return { guild: state.guild_id, channel: state.channel_id };
}

function mySeat(): Seat | undefined {
    const me = UserStore.getCurrentUser()?.id;
    return me ? seatFor(me) : undefined;
}

function canMoveToMe(userId: string): boolean {
    const mine = mySeat();
    if (!mine) return false;
    const theirs = seatFor(userId);
    if (!theirs) return false;
    return theirs.guild === mine.guild && theirs.channel !== mine.channel;
}

async function pull(userId: string) {
    const seat = mySeat();
    if (!seat) {
        showToast?.("Join a voice channel first.", "warning");
        return;
    }
    try {
        await RestAPI.patch({
            url: `/guilds/${seat.guild}/members/${userId}`,
            body: { channel_id: seat.channel },
        });
        showToast?.("Moved.", "success");
    } catch {
        showToast?.("Couldn't move them.", "danger");
    }
}

definePlugin({
    name: "MoveToMe",
    description: "Pulls someone into your voice channel from the right click menu.",
    tags: ["Voice", "Servers"],
    authors: [Devs.Kittycord],
    enabledByDefault: true,

    start() {
        passive = new Map();
        removeMenu = addContextMenuItem("user-context", {
            id: "move-to-me",
            label: "Move to my channel",
            requires: "user",
            render: ({ userId }) => userId && canMoveToMe(userId) ? {} : null,
            onClick(event) {
                if (event.userId) void pull(event.userId);
            },
        });
    },

    stop() {
        removeMenu?.();
        removeMenu = null;
        passive.clear();
    },

    gateway: {
        READY() {
            passive.clear();
        },
        READY_SUPPLEMENTAL() {
            passive.clear();
        },
        VOICE_STATE_UPDATE(data: unknown) {
            if (!isRecord(data)) return;
            const userId = idField(data.user_id);
            if (userId) passive.delete(userId);
        },
        PASSIVE_UPDATE_V2(data: unknown) {
            if (!isRecord(data)) return;
            const guild = idField(data.guild_id);
            if (!guild) return;
            if (Array.isArray(data.updated_voice_states)) {
                for (const item of data.updated_voice_states) {
                    if (!isRecord(item)) continue;
                    const userId = idField(item.user_id);
                    if (!userId) continue;
                    const channel = idField(item.channel_id);
                    passive.set(userId, channel ? { guild, channel } : null);
                }
            }
            if (Array.isArray(data.removed_voice_states)) {
                for (const item of data.removed_voice_states) {
                    const userId = idField(item);
                    if (userId) passive.set(userId, null);
                }
            }
        },
    },
});
