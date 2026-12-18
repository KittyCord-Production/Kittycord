import { RestAPI } from "@api/RestAPI";
import { definePluginSettings } from "@api/Settings";
import { ChannelStore, MessageStore } from "@api/Stores";
import { registerStyle } from "@api/Styles";
import { Devs, EquicordDevs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

const STYLE_CSS = `
.vc-betterforwards-footer {
    margin-top: 3px;
    margin-left: -2px;
}
.vc-betterforwards-embed-name {
    overflow: hidden;
    text-wrap: nowrap;
    text-overflow: ellipsis;
}
`;

const settings = definePluginSettings({
    resendOnFail: {
        description: "This will attempt to resend a forwarded message if the forward fails. Could cause unintentional pings or text spam. Bypasses NSFW restrictions.",
        type: OptionType.BOOLEAN,
        default: true,
        restartNeeded: true,
    },
    forwardPreface: {
        description: "What should the forwarded message be prefaced with",
        type: OptionType.SELECT,
        options: [
            { label: ">", value: ">", default: true },
            { label: "-#", value: "-#" },
        ],
        hidden: (): boolean => !settings.store.resendOnFail,
    },
    dontFollowForwards: {
        displayName: "Don't Follow Forwards",
        description: "After forwarding a single message, don't jump to it. Hold shift to ignore this behavior.",
        type: OptionType.BOOLEAN,
        default: false,
        restartNeeded: true,
    },
    selfForward: {
        description: "Show the current channel in the forward list popup.",
        type: OptionType.BOOLEAN,
        default: false,
        restartNeeded: true,
    },
});

interface CachedAttachment {
    id?: string;
    url: string;
}

interface CachedMessage {
    channelId: string;
    content: string;
    attachments: CachedAttachment[];
    messageReference?: Record<string, any>;
}

const cachedMessages = new Map<string, CachedMessage>();
const cleanups: (() => void)[] = [];

function extractAttachments(list: unknown): CachedAttachment[] {
    if (!Array.isArray(list)) return [];
    const out: CachedAttachment[] = [];
    for (const a of list) {
        if (typeof a?.url === "string" && a.url) {
            out.push({ id: a.id != null ? String(a.id) : undefined, url: a.url });
        }
    }
    return out;
}

function cacheMessage(msg: Record<string, any>): void {
    if (typeof msg?.id !== "string") return;
    if (cachedMessages.size >= 1000 && !cachedMessages.has(msg.id)) {
        const oldest = cachedMessages.keys().next().value;
        if (oldest !== undefined) cachedMessages.delete(oldest);
    }
    const contentMessage = msg.message_snapshots?.[0]?.message ?? msg;
    const attachments = extractAttachments(contentMessage.attachments);
    cachedMessages.set(msg.id, {
        channelId: typeof msg.channel_id === "string" ? msg.channel_id : "",
        content: typeof contentMessage.content === "string" ? contentMessage.content : "",
        attachments,
        messageReference: msg.message_reference && typeof msg.message_reference === "object"
            ? msg.message_reference
            : undefined,
    });
}

function resolveOriginalMessage(channelId: string | undefined, messageId: string): CachedMessage | null {
    const stored = channelId ? MessageStore.getMessage(channelId, messageId) : undefined;
    if (stored) {
        const contentMessage = stored.message_snapshots?.[0]?.message ?? stored;
        return {
            channelId: String(stored.channel_id ?? channelId ?? ""),
            content: typeof contentMessage.content === "string" ? contentMessage.content : "",
            attachments: extractAttachments(contentMessage.attachments),
            messageReference: stored.message_reference,
        };
    }
    return cachedMessages.get(messageId) ?? null;
}

definePlugin({
    name: "BetterForwards",
    description: "Message forward utilities including NSFW bypass and UI improvements.",
    authors: [Devs.thororen, Devs.sadan, Devs.nin0dev, EquicordDevs.VillainsRule, Devs.Davri],
    tags: ["Chat", "Utility"],
    settings,

    start() {
        cleanups.push(
            registerStyle("better-forwards", STYLE_CSS),
        );
    },

    stop() {
        while (cleanups.length) cleanups.pop()?.();
        cachedMessages.clear();
    },

    gateway: {
        MESSAGE_CREATE(msg: Record<string, any>) {
            cacheMessage(msg);
        },
        MESSAGE_UPDATE(msg: Record<string, any>) {
            cacheMessage(msg);
        },
    },

    onBeforeRestRequest(req) {
        if (!settings.store.resendOnFail) return;
        if (req.method !== "POST" || !req.body || typeof req.body !== "object") return;
        const urlMatch = req.url.match(/^\/channels\/(\d+)\/messages(?:\?|$)/);
        if (!urlMatch) return;
        const destChannelId = urlMatch[1];

        // Discord message forwards set message_reference.type === 1 (FORWARD).
        const ref = req.body.message_reference;
        if (!ref || ref.type !== 1 || typeof ref.message_id !== "string") return;

        // Only rewrite forwards that would fail due to NSFW -> non-NSFW restrictions.
        const sourceChannelId = typeof ref.channel_id === "string" ? ref.channel_id : undefined;
        const sourceChannel = sourceChannelId ? ChannelStore.getChannel(sourceChannelId) : undefined;
        const destChannel = ChannelStore.getChannel(destChannelId);
        if (!sourceChannel?.nsfw || destChannel?.nsfw) return;

        const orig = resolveOriginalMessage(sourceChannelId, ref.message_id);
        if (!orig) return;

        const preface = settings.store.forwardPreface === "-#" ? "-#" : ">";
        const newLine = `\n${preface} `;
        const trimmedContent = orig.content.trim();
        const originRef = sourceChannelId || orig.channelId || destChannelId;
        const prefix = `${newLine}*Forwarded from <#${originRef}>*${trimmedContent ? `${newLine}${trimmedContent.replaceAll("\n", newLine)}` : ""}`;
        const additionalMessage = typeof req.body.content === "string" ? req.body.content.trim() : "";
        const suffix = additionalMessage ? `\n${additionalMessage}` : "";

        const onlyAttachmentIdsRaw = req.body.forward_only?.only_attachment_ids ?? ref.forward_only?.only_attachment_ids;
        const onlyAttachmentIds = Array.isArray(onlyAttachmentIdsRaw)
            ? new Set(onlyAttachmentIdsRaw.map(String))
            : null;
        const selectedAttachments = (onlyAttachmentIds
            ? orig.attachments.filter(a => a.id !== undefined && onlyAttachmentIds.has(a.id))
            : orig.attachments
        ).map(a => a.url);

        if (!trimmedContent && selectedAttachments.length === 0 && !additionalMessage) return;

        delete req.body.message_reference;
        delete req.body.forward_only;
        if (selectedAttachments.length > 0) {
            const chunkSize = 5;
            const firstGroup = selectedAttachments.slice(0, chunkSize);
            let firstText = `${prefix}${newLine}Attachments:${newLine}${firstGroup.join(newLine)}`;
            if (selectedAttachments.length <= chunkSize) firstText += suffix;
            req.body.content = firstText;

            for (let i = chunkSize; i < selectedAttachments.length; i += chunkSize) {
                const group = selectedAttachments.slice(i, i + chunkSize);
                let chunkText = `${newLine}${group.join(newLine)}`;
                if (i + chunkSize >= selectedAttachments.length) chunkText += suffix;
                void RestAPI.post({
                    url: `/channels/${destChannelId}/messages`,
                    body: { content: chunkText },
                }).catch(() => { });
            }
        } else {
            req.body.content = prefix + suffix;
        }
    },
});
