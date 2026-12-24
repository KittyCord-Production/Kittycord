import { connectWs, sendUdp } from "@api/LocalSocket";
import { definePluginSettings } from "@api/Settings";
import { ChannelStore, GuildStore, PresenceStore, RelationshipStore, UserStore } from "@api/Stores";
import { Devs } from "@utils/constants";
import { log } from "@utils/Logger";
import definePlugin, { OptionType } from "@utils/types";

const settings = definePluginSettings({
    webSocketPort: {
        type: OptionType.NUMBER,
        description: "Websocket port",
        default: 42070,
        onChange: disconnect,
        min: 1,
        max: 65535,
    },
    preferUDP: {
        type: OptionType.BOOLEAN,
        displayName: "Prefer UDP",
        description: "Enable if you use an older build of XSOverlay unable to connect through websockets. This setting is ignored on web.",
        default: false,
        onChange: disconnect,
    },
    botNotifications: {
        type: OptionType.BOOLEAN,
        description: "Allow bot notifications",
        default: false,
    },
    serverNotifications: {
        type: OptionType.BOOLEAN,
        description: "Allow server notifications",
        default: true,
    },
    dmNotifications: {
        displayName: "DM Notifications",
        type: OptionType.BOOLEAN,
        description: "Allow Direct Message notifications",
        default: true,
    },
    groupDmNotifications: {
        displayName: "Group DM Notifications",
        type: OptionType.BOOLEAN,
        description: "Allow Group DM notifications",
        default: true,
    },
    callNotifications: {
        type: OptionType.BOOLEAN,
        description: "Allow call notifications",
        default: true,
    },
    pingColor: {
        type: OptionType.STRING,
        description: "User mention color",
        default: "#7289da",
    },
    channelPingColor: {
        type: OptionType.STRING,
        description: "Channel mention color",
        default: "#8a2be2",
    },
    soundPath: {
        type: OptionType.STRING,
        description: "Notification sound (default/warning/error)",
        default: "default",
    },
    timeout: {
        type: OptionType.NUMBER,
        description: "Notification duration (secs)",
        default: 3,
        min: 0,
    },
    lengthBasedTimeout: {
        type: OptionType.BOOLEAN,
        description: "Extend duration with message length",
        default: true,
    },
    opacity: {
        type: OptionType.SLIDER,
        description: "Notif opacity",
        default: 1,
        markers: [0, 0.1, 0.2, 0.3, 0.4, 0.5, 0.6, 0.7, 0.8, 0.9, 1],
    },
    volume: {
        type: OptionType.SLIDER,
        description: "Volume",
        default: 0.2,
        markers: [0, 0.1, 0.2, 0.3, 0.4, 0.5, 0.6, 0.7, 0.8, 0.9, 1],
    },
    testNotification: {
        type: OptionType.COMPONENT,
        render(): Equicord.UiNode {
            return {
                type: "button",
                id: "xsoverlay-test",
                label: "Send test notification",
                icon: "icons/Bell.svg",
                variant: "primary",
                action: "test",
            };
        },
        onAction(action: string) {
            if (action === "test") forward("Hello from Kittycord!", "This is a test notification!");
        },
    },
});

const udpPort = 42069;
type OverlayPacket = {
    sender: string;
    target: string;
    command: string;
    jsonData: string;
    rawData: null;
};

type SocketState = {
    handle?: ReturnType<typeof connectWs>;
    ready: boolean;
    pending: OverlayPacket[];
    deadline?: number;
};

let socket: SocketState | undefined;
let active = false;
const ringing = new Set<string>();
const guildSettings = new Map<string, DiscordNotificationSettings>();

interface DiscordNotificationSettings {
    guild_id?: string | null;
    muted?: boolean;
    message_notifications?: number;
    suppress_everyone?: boolean;
    suppress_roles?: boolean;
    channel_overrides?: {
        channel_id: string;
        muted?: boolean;
        message_notifications?: number;
    }[];
}

function disconnect() {
    const previous = socket;
    socket = undefined;
    if (!previous) return;
    clearTimeout(previous.deadline);
    previous.handle?.close();
}

function sendPacket(state: SocketState, packet: OverlayPacket) {
    try {
        state.handle?.send(packet);
    } catch (error) {
        log.warn("Could not send XSOverlay notification", error);
        if (socket === state) disconnect();
    }
}

function forward(title: string, content: string, icon?: string) {
    if (!active) return;
    const size = content.length <= 100 ? 0 : content.length <= 200 ? 1 : content.length <= 300 ? 2 : 3;
    const rawTimeout = Number(settings.store.timeout);
    const baseTimeout = Number.isFinite(rawTimeout) ? Math.max(0, rawTimeout) : 3;
    const notif = {
        type: 1,
        timeout: settings.store.lengthBasedTimeout ? 3 + size : baseTimeout,
        height: 100 + size * 50,
        opacity: settings.store.opacity,
        volume: settings.store.volume,
        audioPath: settings.store.soundPath,
        title,
        content,
        useBase64Icon: Boolean(icon),
        icon: icon ?? "default",
        sourceApp: "Kittycord",
    };
    if (settings.store.preferUDP) {
        try {
            sendUdp(udpPort, { ...notif, messageType: notif.type });
        } catch (error) {
            log.warn("Could not send XSOverlay UDP notification", error);
        }
        return;
    }

    const packet: OverlayPacket = {
        sender: "Kittycord",
        target: "xsoverlay",
        command: "SendNotification",
        jsonData: JSON.stringify(notif),
        rawData: null,
    };
    if (socket) {
        if (socket.ready) sendPacket(socket, packet);
        else if (socket.pending.length < 20) socket.pending.push(packet);
        return;
    }

    const port = Math.trunc(settings.store.webSocketPort);
    if (port < 1 || port > 65535 || !Number.isFinite(port)) return;
    const state: SocketState = { ready: false, pending: [packet] };
    socket = state;
    const close = () => { if (socket === state) disconnect(); };
    try {
        state.handle = connectWs(`ws://127.0.0.1:${port}/?client=Kittycord`, {
            onOpen() {
                if (socket !== state) return;
                clearTimeout(state.deadline);
                state.ready = true;
                for (const queued of state.pending.splice(0)) {
                    if (socket !== state) break;
                    sendPacket(state, queued);
                }
            },
            onClose: close,
            onError: close,
        });
        state.deadline = setTimeout(close, 3000);
    } catch (error) {
        close();
        log.warn("Could not connect to XSOverlay", error);
    }
}

function safeText(text: unknown) {
    return String(text ?? "").replaceAll("<", "‹").replaceAll(">", "›");
}

function color(value: string, fallback: string) {
    const hex = value.trim().replace(/^#/, "");
    return /^[0-9a-f]{6}$/i.test(hex) ? `#${hex}` : fallback;
}

function observeCall(call: { channel_id: string; ringing?: string[]; }) {
    const me = UserStore.getCurrentUser()?.id;
    if (!me || !call.ringing) return;
    if (!call.ringing.includes(me)) {
        ringing.delete(call.channel_id);
        return;
    }
    if (!settings.store.callNotifications || ringing.has(call.channel_id)) return;
    ringing.add(call.channel_id);
    const channel = ChannelStore.getChannel(call.channel_id);
    const firstRecipient = channel?.recipients?.[0];
    const caller =
        channel?.name
        || firstRecipient?.username
        || UserStore.getUser(firstRecipient?.id ?? channel?.recipient_ids?.[0])?.username;
    forward(`${safeText(caller || "Someone")} is calling you...`, "Incoming call");
}

function recordSettings(entry: DiscordNotificationSettings) {
    guildSettings.set(entry.guild_id ?? "", entry);
}

function onMessage(msg: Record<string, any>) {
    const me = UserStore.getCurrentUser()?.id;
    const author = msg.author;
    if (!me || !author || author.id === me || (author.bot && !settings.store.botNotifications)) return;
    if ((Number(msg.flags) & 4096) || [2, 5].includes(RelationshipStore.getRelationship(author.id)?.type)) return;
    if (PresenceStore.getStatus().status === "dnd") return;
    const channel = ChannelStore.getChannel(msg.channel_id);
    const guildId = msg.guild_id ?? channel?.guild_id;
    const group = channel?.type === 3;
    if (guildId ? !settings.store.serverNotifications : group ? !settings.store.groupDmNotifications : !settings.store.dmNotifications) return;

    const config = guildSettings.get(guildId ?? "");
    const channelConfig = config?.channel_overrides?.find(o => o.channel_id === msg.channel_id);
    const parentConfig = config?.channel_overrides?.find(o => o.channel_id === channel?.parent_id);
    if (config?.muted || channelConfig?.muted || parentConfig?.muted) return;
    const roleIds: string[] = Array.isArray(msg.mention_roles) ? msg.mention_roles : [];
    const guild = guildId ? GuildStore.getGuild(guildId) : undefined;
    const ownRoles: string[] = guild?.members?.find((member: { user?: { id: string } }) => member.user?.id === me)?.roles ?? [];
    const mentioned = msg.mentions?.some((user: { id: string }) => user.id === me)
        || (msg.mention_everyone && !config?.suppress_everyone)
        || (!config?.suppress_roles && roleIds.some(id => ownRoles.includes(id)));
    const level = [channelConfig?.message_notifications, parentConfig?.message_notifications, config?.message_notifications, guild?.default_message_notifications]
        .find(value => value === 0 || value === 1 || value === 2);
    if (level === 2 || ((level === 1 || (level === undefined && guildId)) && !mentioned)) return;

    let title = safeText(author.username);
    if (guildId) title += ` (${safeText(guild?.name || guildId)}, #${safeText(channel?.name || msg.channel_id)})`;
    if (group) {
        const names = Array.isArray(channel?.recipients)
            ? channel.recipients.map((user: { username?: string }) => user?.username).filter(Boolean).join(", ")
            : Array.isArray(channel?.recipient_ids)
                ? channel.recipient_ids.map((id: string) => UserStore.getUser(id)?.username).filter(Boolean).join(", ")
                : "";
        title += ` (${safeText(channel?.name || names || "Group DM")})`;
    }
    if (msg.referenced_message) title += " (reply)";

    const pingColor = color(settings.store.pingColor, "#7289da");
    const channelColor = color(settings.store.channelPingColor, "#8a2be2");
    let content = safeText(msg.content)
        .replace(/‹@!?(\d+)›/g, (_, id: string) => {
            const user = msg.mentions?.find((user: { id: string }) => user.id === id) ?? UserStore.getUser(id);
            return `<b><color=${pingColor}>@${safeText(user?.username || "unknown-user")}</color></b>`;
        })
        .replace(/‹@&(\d+)›/g, (_, id: string) => {
            const role = guild?.roles?.find((role: { id: string }) => role.id === id);
            const roleColor = role?.color ? `#${role.color.toString(16).padStart(6, "0")}` : pingColor;
            return `<b><color=${roleColor}>@${safeText(role?.name || "unknown-role")}</color></b>`;
        })
        .replace(/‹#(\d+)›/g, (_, id: string) => `<b><color=${channelColor}>#${safeText(ChannelStore.getChannel(id)?.name || "unknown-channel")}</color></b>`)
        .replace(/‹a?:(\w+):\d+›/g, ":$1:");
    if (msg.embeds?.length) content += content ? " [embed]" : "sent message embed(s)";
    if (msg.sticker_items?.length) content += content ? " [sticker]" : "sent a sticker";
    for (const attachment of msg.attachments ?? []) {
        const kind = attachment.content_type?.startsWith("image/") ? "image" : "attachment";
        content += ` [${kind}: ${safeText(attachment.filename)}]`;
    }
    if (!content.trim()) return;
    const avatarUrl = author.avatar
        ? `https://cdn.discordapp.com/avatars/${author.id}/${author.avatar}.png?size=128`
        : `https://cdn.discordapp.com/embed/avatars/${(BigInt(author.id) >> BigInt(22)) % BigInt(6)}.png`;
    void fetch(avatarUrl)
        .then(res => res.bytes())
        .then(bytes => {
            let binary = "";
            for (const byte of bytes) binary += String.fromCharCode(byte);
            forward(title, content.trim(), btoa(binary));
        })
        .catch(() => forward(title, content.trim()));
}

definePlugin({
    name: "XSOverlay",
    description: "Forwards discord notifications to XSOverlay, for easy viewing in VR",
    tags: ["Notifications"],
    authors: [Devs.Nyako],
    isVencord: true,
    settings,
    start() { active = true; },
    stop() {
        active = false;
        ringing.clear();
        guildSettings.clear();
        disconnect();
    },
    gateway: {
        READY(data) {
            ringing.clear();
            guildSettings.clear();
            const entries = data.user_guild_settings?.entries ?? data.user_guild_settings;
            if (Array.isArray(entries)) entries.forEach(recordSettings);
        },
        USER_GUILD_SETTINGS_UPDATE: recordSettings,
        CALL_CREATE: observeCall,
        CALL_UPDATE: observeCall,
        CALL_DELETE(call) { ringing.delete(call.channel_id); },
        MESSAGE_CREATE: onMessage,
    },
});
