import { RestAPI } from "@api/RestAPI";
import { definePluginSettings } from "@api/Settings";
import { UserStore } from "@api/Stores";
import { Devs } from "@utils/constants";
import { showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const COOLDOWN_MS = 3_000;

const settings = definePluginSettings({
    notify: {
        type: OptionType.BOOLEAN,
        description: "Show a message when you get moved back.",
        default: true,
    },
});

type Fix = {
    guild: string;
    channel: string;
};

let current = new Map<string, string>();
let intended = new Map<string, string>();
let lastFix = 0;
let stopped = false;

function isRecord(value: unknown): value is Record<string, unknown> {
    return typeof value === "object" && value !== null && !Array.isArray(value);
}

function idOf(json: Record<string, unknown>, key: string): string | undefined {
    const value = json[key];
    if (typeof value === "string" && value) return value;
    if (typeof value === "number") return String(value);
    return undefined;
}

function seat(guild: string, channel: string | undefined): Fix | null {
    if (channel === undefined) {
        current.delete(guild);
        intended.delete(guild);
        return null;
    }
    const before = current.get(guild);
    current.set(guild, channel);
    const wanted = intended.get(guild);
    if (wanted === undefined || before !== wanted || wanted === channel || stopped) return null;
    const at = Date.now();
    if (Math.max(0, at - lastFix) < COOLDOWN_MS) return null;
    lastFix = at;
    return { guild, channel: wanted };
}

function read(json: unknown, guild: string | undefined, me: string): Fix | null {
    if (Array.isArray(json)) {
        let fix: Fix | null = null;
        for (const item of json) {
            fix = read(item, guild, me) ?? fix;
        }
        return fix;
    }
    if (!isRecord(json)) return null;
    const scope = idOf(json, "guild_id") ?? idOf(json, "id") ?? guild;
    let fix: Fix | null = null;
    if (scope !== undefined && idOf(json, "user_id") === me) {
        fix = seat(scope, idOf(json, "channel_id"));
    }
    if (json.voice_states !== undefined) {
        fix = read(json.voice_states, scope, me) ?? fix;
    }
    if (json.guilds !== undefined) {
        fix = read(json.guilds, undefined, me) ?? fix;
    }
    return fix;
}

function statusOf(error: unknown): number | undefined {
    if (typeof error !== "object" || error === null || !("status" in error)) return undefined;
    return typeof error.status === "number" ? error.status : undefined;
}

async function moveBack(fix: Fix) {
    try {
        await RestAPI.patch({
            url: `/guilds/${fix.guild}/members/@me`,
            body: { channel_id: fix.channel },
        });
        if (settings.store.notify) showToast?.("Moved back.", "success");
    } catch (error) {
        if (statusOf(error) === 403) {
            stopped = true;
            showToast?.("Couldn't move you back. You are missing a permission.", "danger");
        }
    }
}

function handleEvent(data: unknown) {
    const me = UserStore.getCurrentUser()?.id;
    if (!me) return;
    const fix = read(data, undefined, me);
    if (fix) void moveBack(fix);
}

definePlugin({
    name: "AntiMove",
    description: "Moves you back to your voice channel when someone drags you somewhere else.",
    tags: ["Voice"],
    authors: [Devs.Kittycord],
    settings,

    start() {
        current = new Map();
        intended = new Map();
        lastFix = 0;
        stopped = false;
    },

    stop() {
        current.clear();
        intended.clear();
        lastFix = 0;
        stopped = false;
    },

    gateway: {
        VOICE_STATE_UPDATE(data: unknown) {
            handleEvent(data);
        },
        READY_SUPPLEMENTAL(data: unknown) {
            current.clear();
            handleEvent(data);
        },
        GUILD_CREATE(data: unknown) {
            handleEvent(data);
        },
    },

    gatewaySendBefore: {
        VOICE_STATE_UPDATE(data: Record<string, unknown>) {
            if (!isRecord(data)) return;
            const guild = idOf(data, "guild_id");
            if (!guild) return;
            const channel = idOf(data, "channel_id");
            if (channel) intended.set(guild, channel);
            else intended.delete(guild);
        },
    },
});
