import { updateMessage } from "@api/MessageUpdater";
import { RestAPI } from "@api/RestAPI";
import { definePluginSettings } from "@api/Settings";
import { ChannelStore, GuildStore, MessageStore, PermissionStore } from "@api/Stores";
import { Devs, PermissionsBits } from "@utils/constants";
import { showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const MESSAGE_LINK_RE = /(?<!<)https?:\/\/(?:\w+\.)?discord(?:app)?\.com\/channels\/(\d{17,20}|@me)\/(\d{17,20})\/(\d{17,20})/g;
const TENOR_RE = /^https:\/\/(?:www\.)?tenor\.com\//;
const MAX_CACHE = 300;
const MAX_EMBEDS_PER_MESSAGE = 5;

interface CachedLinkedMsg {
    authorName: string;
    authorAvatar?: string;
    content: string;
    timestamp?: string;
    imageUrl?: string;
    guildId: string;
    channelId: string;
    messageId: string;
    authorId?: string;
    attachmentsCount: number;
    embedsCount: number;
    requiresRich: boolean;
}

const messageCache = new Map<string, CachedLinkedMsg>();
const inFlight = new Set<string>();

function parseIdList(): Set<string> {
    const out = new Set<string>();
    for (const part of settings.store.idList.split(",")) {
        const s = part.trim();
        if (s) out.add(s);
    }
    return out;
}

function isAllowed(guildId: string, channelId: string, linkingAuthorId?: string): boolean {
    const ids = parseIdList();
    const matched = ids.has(guildId) || ids.has(channelId) || (linkingAuthorId ? ids.has(linkingAuthorId) : false);
    return settings.store.listMode === "whitelist" ? matched : !matched;
}

function noContent(attachments: number, embeds: number): string {
    if (!attachments && !embeds) return "(no text content)";
    if (!attachments) return `[no content, ${embeds} embed${embeds !== 1 ? "s" : ""}]`;
    if (!embeds) return `[no content, ${attachments} attachment${attachments !== 1 ? "s" : ""}]`;
    return `[no content, ${attachments} attachment${attachments !== 1 ? "s" : ""} and ${embeds} embed${embeds !== 1 ? "s" : ""}]`;
}

function toCachedMessage(msg: Record<string, any>, fallbackGuildId: string, fallbackChannelId: string): CachedLinkedMsg {
    const author = msg.author ?? {};
    const attachments: Record<string, any>[] = Array.isArray(msg.attachments) ? msg.attachments : [];
    const embeds: Record<string, any>[] = Array.isArray(msg.embeds) ? msg.embeds : [];
    const components: unknown[] = Array.isArray(msg.components) ? msg.components : [];

    const firstImg = attachments.find(a =>
        a?.content_type?.startsWith?.("image/") || /\.(png|jpe?g|gif|webp)$/i.test(a?.filename ?? ""),
    );
    const embedImg = !firstImg
        ? embeds.find(e => e?.type === "image" && (e?.image?.url || e?.thumbnail?.url))
        : undefined;

    const requiresRich = components.length > 0
        || attachments.some(a => !a?.content_type?.startsWith?.("image/"))
        || embeds.some(e => e?.type !== "image" && (e?.type !== "gifv" || TENOR_RE.test(String(e?.url ?? ""))));

    return {
        authorName: author.global_name || author.username || "Unknown User",
        authorAvatar: author.id && author.avatar
            ? `https://cdn.discordapp.com/avatars/${author.id}/${author.avatar}.${String(author.avatar).startsWith("a_") ? "gif" : "png"}`
            : undefined,
        content: typeof msg.content === "string" ? msg.content : "",
        timestamp: typeof msg.timestamp === "string" ? msg.timestamp : undefined,
        imageUrl: firstImg?.url ?? embedImg?.image?.url ?? embedImg?.thumbnail?.url,
        guildId: typeof msg.guild_id === "string" ? msg.guild_id : fallbackGuildId,
        channelId: typeof msg.channel_id === "string" ? msg.channel_id : fallbackChannelId,
        messageId: String(msg.id),
        authorId: typeof author.id === "string" ? author.id : undefined,
        attachmentsCount: attachments.length,
        embedsCount: embeds.length,
        requiresRich,
    };
}

function storeCachedMessage(entry: CachedLinkedMsg): void {
    const key = `${entry.channelId}:${entry.messageId}`;
    if (!messageCache.has(key) && messageCache.size >= MAX_CACHE) {
        const oldest = messageCache.keys().next().value;
        if (oldest !== undefined) messageCache.delete(oldest);
    }
    messageCache.set(key, entry);
}

function channelLocationLabel(guildId: string, channelId: string): string {
    const ch = ChannelStore.getChannel(channelId);
    if (ch?.type === 1) return "Direct Message";
    if (ch?.type === 3) return ch.name ? `Group DM - ${ch.name}` : "Group DM";
    const resolvedGuildId = ch?.guild_id ?? (guildId !== "@me" ? guildId : undefined);
    const guild = resolvedGuildId ? GuildStore.getGuild(resolvedGuildId) : undefined;
    if (guild?.name && ch?.name) return `${guild.name} - #${ch.name}`;
    if (ch?.name) return `Server - #${ch.name}`;
    return guildId === "@me" ? "Direct Message" : `Jump to message #${channelId}`;
}

function buildEmbed(cached: CachedLinkedMsg, linkUrl: string): Record<string, unknown> {
    const mode = settings.store.automodEmbeds;
    const useAutomod = mode === "always" || (mode === "prefer" && !cached.requiresRich);
    const description = cached.content || noContent(cached.attachmentsCount, cached.embedsCount);
    const location = channelLocationLabel(cached.guildId, cached.channelId);

    const embed: Record<string, unknown> = {
        type: "rich",
        author: {
            name: cached.authorName,
            ...(cached.authorAvatar ? { icon_url: cached.authorAvatar } : {}),
        },
        description,
        url: linkUrl,
        ...(cached.timestamp ? { timestamp: cached.timestamp } : {}),
        ...(cached.imageUrl ? { image: { url: cached.imageUrl } } : {}),
        footer: { text: useAutomod ? location : `${location} · Jump to message` },
    };

    if (settings.store.messageBackgroundColor) {
        embed.color = 0x2b2d31;
    }

    return embed;
}

function prefetchLinkedMessage(
    guildId: string,
    channelId: string,
    messageId: string,
    linkUrl: string,
    sourceChannelId: string,
    sourceMessageId: string,
): void {
    const key = `${channelId}:${messageId}`;
    if (messageCache.has(key) || inFlight.has(key)) return;
    inFlight.add(key);

    RestAPI.get<any[]>({
        url: `/channels/${channelId}/messages`,
        query: { limit: 1, around: messageId },
    })
        .then(res => {
            const list = Array.isArray(res.body) ? res.body : [];
            const found = list.find((m: any) => m?.id === messageId);
            if (!found) return;
            const cached = toCachedMessage(found, guildId, channelId);
            storeCachedMessage(cached);

            const sourceMsg = MessageStore.getMessage(sourceChannelId, sourceMessageId);
            if (sourceMsg) {
                const existing: any[] = Array.isArray(sourceMsg.embeds) ? sourceMsg.embeds : [];
                if (!existing.some(e => e?.url === linkUrl)) {
                    updateMessage(sourceChannelId, sourceMessageId, {
                        embeds: [...existing, buildEmbed(cached, linkUrl)],
                    });
                }
            }
        })
        .catch(() => {})
        .finally(() => inFlight.delete(key));
}

const settings = definePluginSettings({
    messageBackgroundColor: {
        description: "Background color for messages in rich embeds",
        type: OptionType.BOOLEAN,
        default: false,
    },
    automodEmbeds: {
        description: "Use automod embeds instead of rich embeds (smaller but less info)",
        type: OptionType.SELECT,
        default: "never",
        options: [
            { label: "Always use automod embeds", value: "always" },
            { label: "Prefer automod embeds, but use rich embeds if some content can't be shown", value: "prefer" },
            { label: "Never use automod embeds", value: "never", default: true },
        ],
    },
    listMode: {
        description: "Whether to use ID list as blacklist or whitelist",
        type: OptionType.SELECT,
        default: "blacklist",
        options: [
            { label: "Blacklist", value: "blacklist", default: true },
            { label: "Whitelist", value: "whitelist" },
        ],
    },
    idList: {
        displayName: "ID List",
        description: "Guild/channel/user IDs to blacklist or whitelist (separate with comma)",
        type: OptionType.STRING,
        default: "",
    },
    clearMessageCache: {
        type: OptionType.COMPONENT,
        description: "Clear the linked message cache",
        render: (): Equicord.UiNode => ({
            type: "row",
            gap: 8,
            children: [
                {
                    type: "button",
                    id: "mle-clear",
                    label: `Clear the linked message cache (${messageCache.size})`,
                    icon: "icons/Trash.svg",
                    variant: "secondary",
                    size: "small",
                    action: "clear",
                },
            ],
        }),
        onAction: action => {
            if (action === "clear") {
                messageCache.clear();
                showToast?.("Cleared linked message cache.", "success");
            }
        },
    },
});

definePlugin({
    name: "MessageLinkEmbeds",
    description: "Adds a preview to messages that link another message",
    authors: [Devs.TheSun, Devs.Ven, Devs.RyanCaoDev],
    isVencord: true,
    tags: ["Chat", "Appearance"],
    settings,

    stop() {
        messageCache.clear();
        inFlight.clear();
    },

    gateway: {
        MESSAGE_UPDATE(data: Record<string, any>) {
            if (typeof data?.channel_id !== "string" || typeof data?.id !== "string") return;
            const key = `${data.channel_id}:${data.id}`;
            const existing = messageCache.get(key);
            if (existing && typeof data.content === "string") {
                existing.content = data.content;
            }
        },
        MESSAGE_DELETE(data: { channel_id?: string; id?: string }) {
            if (typeof data?.channel_id === "string" && typeof data?.id === "string") {
                messageCache.delete(`${data.channel_id}:${data.id}`);
            }
        },
        MESSAGE_DELETE_BULK(data: { channel_id?: string; ids?: string[] }) {
            if (typeof data?.channel_id === "string" && Array.isArray(data?.ids)) {
                for (const id of data.ids) {
                    messageCache.delete(`${data.channel_id}:${id}`);
                }
            }
        },
    },

    gatewayBefore: {
        MESSAGE_CREATE(msg: Record<string, any>) {
            if (typeof msg?.channel_id === "string" && typeof msg?.id === "string" && msg?.author) {
                storeCachedMessage(toCachedMessage(msg, typeof msg.guild_id === "string" ? msg.guild_id : "@me", msg.channel_id));
            }

            if (typeof msg?.content !== "string" || !msg.content.includes("/channels/")) return;

            const seen = new Set<string>();
            let count = 0;
            let changed = false;
            const linkingAuthorId = typeof msg.author?.id === "string" ? msg.author.id : undefined;

            MESSAGE_LINK_RE.lastIndex = 0;
            let m: RegExpExecArray | null;
            while ((m = MESSAGE_LINK_RE.exec(msg.content)) !== null) {
                const [linkUrl, guildId, channelId, messageId] = m;
                if (seen.has(messageId) || count >= MAX_EMBEDS_PER_MESSAGE) continue;
                seen.add(messageId);
                count++;

                const linkedCh = ChannelStore.getChannel(channelId);
                if (!linkedCh || (linkedCh.type !== 1 && linkedCh.type !== 3 && !PermissionStore.can(PermissionsBits.VIEW_CHANNEL, linkedCh))) continue;
                const resolvedGuildId = linkedCh?.guild_id ?? guildId;
                if (!isAllowed(resolvedGuildId, channelId, linkingAuthorId)) continue;

                const cacheKey = `${channelId}:${messageId}`;
                let cached = messageCache.get(cacheKey);
                if (!cached) {
                    const fromStore = MessageStore.getMessage(channelId, messageId);
                    if (fromStore) {
                        cached = toCachedMessage(fromStore, resolvedGuildId, channelId);
                        storeCachedMessage(cached);
                    } else {
                        if (typeof msg.channel_id === "string" && typeof msg.id === "string") {
                            prefetchLinkedMessage(resolvedGuildId, channelId, messageId, linkUrl, msg.channel_id, msg.id);
                        }
                        continue;
                    }
                }

                if (!Array.isArray(msg.embeds)) msg.embeds = [];
                if (!msg.embeds.some((e: any) => e?.url === linkUrl)) {
                    msg.embeds.push(buildEmbed(cached, linkUrl));
                    changed = true;
                }
            }

            if (changed) return msg;
        },
    },
});
