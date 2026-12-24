import { RestAPI } from "@api/RestAPI";
import { definePluginSettings } from "@api/Settings";
import { ChannelStore, PermissionStore, SelectedChannelStore, UserStore } from "@api/Stores";
import { copyToClipboard } from "@utils/clipboard";
import { EquicordDevs, PermissionsBits } from "@utils/constants";
import { insertTextIntoChatInputBox } from "@utils/discord";
import { showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

type SplitMode = "characters" | "spaces" | "newlines";

const MESSAGE_LIMIT = 2000;
const NITRO_MESSAGE_LIMIT = 4000;
const SLOWMODE_BUFFER_MS = 250;
const VALID_MODES = new Set<SplitMode>(["characters", "spaces", "newlines"]);

const SEND_DELAY_MARKERS = Array.from({ length: 20 }, (_, i) => (i + 1) * 0.5);
const SLOWMODE_MAX_MARKERS = Array.from({ length: 30 }, (_, i) => i + 1);

const settings = definePluginSettings({
    sendDelay: {
        type: OptionType.SLIDER,
        description: "Minimum delay between each chunk in seconds.",
        markers: SEND_DELAY_MARKERS,
        default: 1,
    },
    splitMode: {
        type: OptionType.SELECT,
        description: "Prefer this boundary when splitting a message.",
        options: [
            { value: "newlines", label: "Newlines", default: true },
            { value: "spaces", label: "Spaces" },
            { value: "characters", label: "Strict character limit" },
        ],
    },
    splitInSlowmode: {
        type: OptionType.BOOLEAN,
        description: "Allow splitting in slowmode when its delay is within the configured maximum.",
        default: false,
    },
    slowmodeMax: {
        type: OptionType.SLIDER,
        description: "Maximum slowmode duration allowed when splitting messages.",
        markers: SLOWMODE_MAX_MARKERS,
        default: 5,
    },
});

let running = false;
let premiumType = 0;
const channelSlowmodes = new Map<string, number>();
const activeTimers = new Set<number>();

function findSplitIndex(content: string, limit: number, mode: SplitMode): number {
    if (mode === "characters") return limit;

    const boundary = mode === "newlines" ? "\n" : " ";
    const preferredBoundary = content.lastIndexOf(boundary, limit - 1);

    if (preferredBoundary > 0) return preferredBoundary + boundary.length;
    if (mode === "newlines") {
        const spaceBoundary = content.lastIndexOf(" ", limit - 1);
        if (spaceBoundary > 0) return spaceBoundary + 1;
    }

    return limit;
}

function splitMessage(content: string, limit: number, mode: SplitMode): string[] {
    if (limit < 1) return [];

    const chunks: string[] = [];
    let remaining = content;

    while (remaining.length > limit) {
        const splitIndex = findSplitIndex(remaining, limit, mode);
        chunks.push(remaining.slice(0, splitIndex));
        remaining = remaining.slice(splitIndex);
    }

    if (remaining) chunks.push(remaining);
    return chunks;
}

function recordChannels(channels: unknown): void {
    if (!Array.isArray(channels)) return;
    for (const ch of channels) {
        if (ch && typeof ch.id === "string" && typeof ch.rate_limit_per_user === "number") {
            channelSlowmodes.set(ch.id, ch.rate_limit_per_user);
        }
    }
}

function getSplitMode(): SplitMode {
    const val = settings.store.splitMode;
    return VALID_MODES.has(val as SplitMode) ? (val as SplitMode) : "newlines";
}

function getMessageLimit(): number {
    const type = premiumType || Number(UserStore.getCurrentUser()?.premium_type ?? 0);
    return type === 2 ? NITRO_MESSAGE_LIMIT : MESSAGE_LIMIT;
}

function getChannelSlowmode(channelId: string): number {
    const cached = channelSlowmodes.get(channelId);
    if (cached !== undefined) return cached;
    const ch = ChannelStore.getChannel(channelId);
    return typeof ch?.rate_limit_per_user === "number" ? ch.rate_limit_per_user : 0;
}

function scheduleRemainingChunks(channelId: string, chunks: string[], delayMs: number): void {
    let index = 0;
    const total = chunks.length + 1;

    const schedule = (fn: () => void) => {
        const id = setTimeout(() => {
            activeTimers.delete(id);
            fn();
        }, delayMs);
        activeTimers.add(id);
    };

    const sendNext = () => {
        if (!running || index >= chunks.length) return;
        const content = chunks[index];
        RestAPI.post({ url: `/channels/${channelId}/messages`, body: { content } })
            .then(() => {
                if (!running) return;
                index++;
                if (index < chunks.length) {
                    schedule(sendNext);
                }
            })
            .catch(() => {
                const unsent = chunks.slice(index).join("");
                if (unsent && SelectedChannelStore.getChannelId() === channelId) {
                    insertTextIntoChatInputBox(unsent);
                } else if (unsent) {
                    copyToClipboard?.(unsent);
                    showToast?.("Unsent message parts copied to clipboard.", "warning");
                }
                showToast?.(`Only ${index + 1}/${total} message parts were sent.`, "critical");
            });
    };

    schedule(sendNext);
}

definePlugin({
    name: "SplitLargeMessages",
    description: "Splits oversized messages into Discord-sized chunks before sending.",
    authors: [EquicordDevs.Reycko, EquicordDevs.justjxke],
    tags: ["Chat", "Utility"],
    settings,

    start() {
        running = true;
        channelSlowmodes.clear();
        const me = UserStore.getCurrentUser();
        if (typeof me?.premium_type === "number") premiumType = me.premium_type;
    },

    stop() {
        running = false;
        for (const id of activeTimers) clearTimeout(id);
        activeTimers.clear();
        channelSlowmodes.clear();
        premiumType = 0;
    },

    gateway: {
        READY(data: { user?: { premium_type?: number }; guilds?: { channels?: unknown[]; threads?: unknown[] }[] }) {
            if (typeof data?.user?.premium_type === "number") {
                premiumType = data.user.premium_type;
            }
            if (Array.isArray(data?.guilds)) {
                for (const g of data.guilds) {
                    recordChannels(g?.channels);
                    recordChannels(g?.threads);
                }
            }
        },
        USER_UPDATE(data: { premium_type?: number }) {
            if (typeof data?.premium_type === "number") {
                premiumType = data.premium_type;
            }
        },
        GUILD_CREATE(data: { channels?: unknown[]; threads?: unknown[] }) {
            recordChannels(data?.channels);
            recordChannels(data?.threads);
        },
        CHANNEL_CREATE(data: { id?: string; rate_limit_per_user?: number }) {
            if (typeof data?.id === "string" && typeof data.rate_limit_per_user === "number") {
                channelSlowmodes.set(data.id, data.rate_limit_per_user);
            }
        },
        CHANNEL_UPDATE(data: { id?: string; rate_limit_per_user?: number }) {
            if (typeof data?.id === "string" && typeof data.rate_limit_per_user === "number") {
                channelSlowmodes.set(data.id, data.rate_limit_per_user);
            }
        },
        THREAD_CREATE(data: { id?: string; rate_limit_per_user?: number }) {
            if (typeof data?.id === "string" && typeof data.rate_limit_per_user === "number") {
                channelSlowmodes.set(data.id, data.rate_limit_per_user);
            }
        },
        THREAD_UPDATE(data: { id?: string; rate_limit_per_user?: number }) {
            if (typeof data?.id === "string" && typeof data.rate_limit_per_user === "number") {
                channelSlowmodes.set(data.id, data.rate_limit_per_user);
            }
        },
    },

    onBeforeMessageSend(channelId, message) {
        if (!message.content || message.content.trim().startsWith("/")) return;
        const limit = getMessageLimit();
        if (message.content.length <= limit) return;

        const slowmode = getChannelSlowmode(channelId);
        const channel = ChannelStore.getChannel(channelId);
        const bypass = PermissionStore.can(PermissionsBits.MANAGE_MESSAGES, channel) || PermissionStore.can(PermissionsBits.MANAGE_CHANNELS, channel);
        if (slowmode > 0 && !bypass && (!settings.store.splitInSlowmode || slowmode > settings.store.slowmodeMax)) {
            showToast?.("Cannot split this message because of the channel's slowmode.", "critical");
            return { cancel: true };
        }

        const chunks = splitMessage(message.content, limit, getSplitMode());
        if (chunks.length <= 1) return;

        const configuredDelay = Math.max(0.5, Number(settings.store.sendDelay) || 1) * 1000;
        const delayMs = slowmode > 0 && !bypass
            ? Math.max(configuredDelay, slowmode * 1000 + SLOWMODE_BUFFER_MS)
            : configuredDelay;

        scheduleRemainingChunks(channelId, chunks.slice(1), delayMs);
        message.content = chunks[0];
    },
});
