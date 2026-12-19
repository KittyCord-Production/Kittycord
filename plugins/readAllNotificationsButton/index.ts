import { RestAPI } from "@api/RestAPI";
import { addServerListElement } from "@api/ServerList";
import { definePluginSettings } from "@api/Settings";
import { ChannelStore, GuildStore, ReadStateStore, UserStore } from "@api/Stores";
import { Devs, EquicordDevs } from "@utils/constants";
import { log } from "@utils/Logger";
import definePlugin, { OptionType } from "@utils/types";

let removeBtn: (() => void) | undefined;
let pending = false;
let running = false;
let hydratedFromReady = false;

function buildButtonMeta(compact: boolean): Omit<Equicord.UiSlotMeta, "onClick"> {
    return {
        icon: compact ? undefined : "icons/DoubleCheckmark.svg",
        label: "Read All",
        tooltip: "Read All",
        showLabel: compact,
        color: "default",
    };
}

function mountButton(compact: boolean): void {
    removeBtn?.();
    removeBtn = undefined;
    if (!running) return;
    removeBtn = addServerListElement("read-all", {
        ...buildButtonMeta(compact),
        onClick: readAll,
    });
}

const settings = definePluginSettings({
    compact: {
        type: OptionType.BOOLEAN,
        default: false,
        description: "Show a small text button instead of a server list icon",
        onChange(value) {
            if (running) {
                mountButton(Boolean(value));
            }
        },
    },
});

type ReadState = {
    channel_id: string;
    message_id: string;
    read_state_type: 0;
};

const latest = new Map<string, string>();
const acknowledged = new Map<string, string>();
const guildChannels = new Set<string>();
const joinedThreads = new Map<string, string>();

function rememberLatest(channelId?: string, messageId?: string): void {
    if (channelId && typeof messageId === "string" && /^\d+$/.test(messageId) && BigInt(messageId) > BigInt(latest.get(channelId) ?? "0")) {
        latest.set(channelId, messageId);
    }
}

function rememberAck(channelId?: string, messageId?: string): void {
    if (channelId && typeof messageId === "string" && /^\d+$/.test(messageId) && BigInt(messageId) > BigInt(acknowledged.get(channelId) ?? "0")) {
        acknowledged.set(channelId, messageId);
    }
}

function rememberChannel(channel: Record<string, any>, guildId?: string): void {
    if (typeof channel.id !== "string" || [1, 3, 4, 15, 16].includes(channel.type)) return;
    if ([10, 11, 12].includes(channel.type)) {
        if (!guildId || (!channel.member && !joinedThreads.has(channel.id))) return;
        joinedThreads.set(channel.id, guildId);
    }
    guildChannels.add(channel.id);
    rememberLatest(channel.id, channel.last_message_id);
}

async function readAll(): Promise<void> {
    if (pending) {
        log.warn("readAll: ignored, a previous run is still in progress");
        return;
    }
    if (!hydratedFromReady) {
        log.warn("readAll: ignored, not hydrated from READY yet");
        return;
    }
    for (const channel of ChannelStore.getChannels()) {
        if (channel.guild_id && GuildStore.getGuild(channel.guild_id)) rememberChannel(channel, channel.guild_id);
    }

    const unread: ReadState[] = [];
    for (const [channelId, messageId] of latest) {
        if (guildChannels.has(channelId) && BigInt(messageId) > BigInt(acknowledged.get(channelId) ?? "0")) {
            unread.push({ channel_id: channelId, message_id: messageId, read_state_type: 0 });
        }
    }
    log.info(`readAll: tracking ${latest.size} channels, ${guildChannels.size} guild channels, ${unread.length} unread`);
    if (!unread.length) return;
    pending = true;
    try {
        let marked = 0;
        for (let i = 0; i < unread.length; i += 100) {
            if (!running) return;
            const chunk = unread.slice(i, i + 100);
            let attempt = 0;
            for (; ;) {
                try {
                    await RestAPI.post({ url: "/read-states/ack-bulk", body: { read_states: chunk } });
                    break;
                } catch (error) {
                    const status = (error as { status?: number; } | undefined)?.status;
                    if (status !== 429 || ++attempt > 5) throw error;
                    const retryAfter = Number((error as { headers?: Record<string, string>; }).headers?.["retry-after"]);
                    const delay = (Number.isFinite(retryAfter) && retryAfter > 0 ? retryAfter : attempt) * 1000;
                    await new Promise(resolve => setTimeout(resolve, delay));
                    if (!running) return;
                }
            }
            if (!running) return;
            for (const item of chunk) rememberAck(item.channel_id, item.message_id);
            marked += chunk.length;
        }
        log.info(`readAll: marked ${marked} channels as read`);
    } catch (error) {
        log.warn(`readAll: request failed: ${error instanceof Error ? error.message : String(error)}`);
    } finally {
        pending = false;
    }
}

function forgetChannel(channelId?: string): void {
    if (!channelId) return;
    latest.delete(channelId);
    acknowledged.delete(channelId);
    joinedThreads.delete(channelId);
    guildChannels.delete(channelId);
}

definePlugin({
    name: "ReadAllNotificationsButton",
    description: "Read all server notifications with a single button click!",
    authors: [Devs.kemo, EquicordDevs.KrystalSkull],
    isVencord: true,
    tags: ["Notifications", "Shortcuts"],
    settings,

    start() {
        running = true;
        for (const { channel_id, message_id } of ReadStateStore.getReadStates()) {
            rememberAck(channel_id, message_id);
        }
        hydratedFromReady = true;
        mountButton(Boolean(settings.store.compact));
    },

    stop() {
        running = false;
        hydratedFromReady = false;
        removeBtn?.();
        removeBtn = undefined;
        pending = false;
        latest.clear();
        acknowledged.clear();
        joinedThreads.clear();
        guildChannels.clear();
    },

    gateway: {
        READY(data) {
            hydratedFromReady = true;
            latest.clear();
            acknowledged.clear();
            joinedThreads.clear();
            guildChannels.clear();
            for (const entry of data?.read_state?.entries ?? []) {
                if ((entry.read_state_type ?? 0) === 0) rememberAck(entry.id, entry.last_message_id);
            }
            for (const guild of data?.guilds ?? []) {
                for (const channel of guild.channels ?? []) rememberChannel(channel, guild.id);
                for (const thread of guild.threads ?? []) rememberChannel(thread, guild.id);
            }
        },
        GUILD_CREATE(guild) {
            for (const channel of guild.channels ?? []) rememberChannel(channel, guild.id);
            for (const thread of guild.threads ?? []) rememberChannel(thread, guild.id);
        },
        GUILD_DELETE(guild) {
            if (!guild?.id || guild.unavailable) return;
            for (const channel of ChannelStore.getChannels(guild.id)) forgetChannel(channel.id);
            for (const [channelId, guildId] of joinedThreads) {
                if (guildId === guild.id) forgetChannel(channelId);
            }
        },
        CHANNEL_DELETE(channel) {
            forgetChannel(channel?.id);
        },
        THREAD_DELETE(thread) {
            forgetChannel(thread?.id);
        },
        THREAD_LIST_SYNC(data) {
            for (const member of data.members ?? []) joinedThreads.set(member.id, data.guild_id);
            for (const thread of data.threads ?? []) rememberChannel(thread, data.guild_id);
        },
        CHANNEL_CREATE(channel) {
            if (channel?.guild_id) rememberChannel(channel, channel.guild_id);
        },
        THREAD_CREATE(thread) {
            if (thread?.guild_id) rememberChannel(thread, thread.guild_id);
        },
        MESSAGE_CREATE(message) {
            const channel = ChannelStore.getChannel(message?.channel_id);
            if (channel?.guild_id) rememberChannel(channel, channel.guild_id);
            if (guildChannels.has(message?.channel_id) || joinedThreads.has(message?.channel_id)) {
                rememberLatest(message.channel_id, message.id);
                if (message.author?.id === UserStore.getCurrentUser()?.id) rememberAck(message.channel_id, message.id);
            }
        },
        MESSAGE_ACK(data) {
            if ((data?.read_state_type ?? 0) === 0) rememberAck(data?.channel_id, data?.message_id);
        },
    },
});
