import { definePluginSettings } from "@api/Settings";
import { ChannelStore } from "@api/Stores";
import { registerStyle, unregisterStyle } from "@api/Styles";
import { Devs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

const STYLE_ID = "blur-nsfw";

const settings = definePluginSettings({
    blurAmount: {
        type: OptionType.NUMBER,
        description: "Blur Amount (in pixels)",
        default: 10,
        onChange() {
            applyStyle();
        },
        min: 0,
    },
    blurAllChannels: {
        type: OptionType.BOOLEAN,
        description: "Blur attachments in all channels (not just NSFW)",
        default: false,
    },
    ignoredChannels: {
        type: OptionType.STRING,
        description: "List of channel IDs to not blur attachments in, separated by a space or comma",
        default: "",
    },
});

function getBlurPx(): number {
    const raw = Number(settings.store.blurAmount);
    return Number.isFinite(raw) ? Math.max(0, raw) : 10;
}

function getIgnoredChannelIds(): Set<string> {
    const out = new Set<string>();
    for (const token of String(settings.store.ignoredChannels ?? "").split(/[\s,]+/)) {
        const id = token.trim();
        if (id) out.add(id);
    }
    return out;
}

function shouldBlur(channel?: Record<string, any>): boolean {
    if (!channel) return false;
    const id = typeof channel.id === "string" ? channel.id : "";
    const parentId = typeof channel.parent_id === "string" ? channel.parent_id : "";
    const isNsfw = Boolean(channel.nsfw || (parentId && ChannelStore.getChannel(parentId)?.nsfw));
    if (!isNsfw && !settings.store.blurAllChannels) return false;
    const ignored = getIgnoredChannelIds();
    return (!id || !ignored.has(id)) && (!parentId || !ignored.has(parentId));
}

function applyStyle(): void {
    const px = getBlurPx();
    registerStyle(
        STYLE_ID,
        `
        .vc-nsfw-img img,
        .vc-nsfw-img video,
        .vc-nsfw-img [class*=imageContainer] img,
        .vc-nsfw-img [class*=imageContainer] video,
        .vc-nsfw-img [class*=wrapperPaused] img,
        .vc-nsfw-img [class*=wrapperPaused] video {
            filter: blur(${px}px);
            transition: filter 0.2s;
        }
        .vc-nsfw-img:hover img,
        .vc-nsfw-img:hover video,
        .vc-nsfw-img [class*=imageContainer]:hover img,
        .vc-nsfw-img [class*=imageContainer]:hover video,
        .vc-nsfw-img [class*=wrapperPaused]:hover img,
        .vc-nsfw-img [class*=wrapperPaused]:hover video {
            filter: blur(0);
        }
        `.trim(),
    );
}

function spoilerAttachments(msg: Record<string, any>) {
    if (getBlurPx() <= 0 || !msg || !Array.isArray(msg.attachments) || msg.attachments.length === 0) return;
    const channelId = typeof msg.channel_id === "string" ? msg.channel_id : "";
    if (!channelId) return;
    const channel = ChannelStore.getChannel(channelId);
    if (!shouldBlur(channel)) return;

    let changed = false;
    const attachments = msg.attachments.map((att: Record<string, any>) => {
        if (!att || typeof att.filename !== "string" || att.filename.startsWith("SPOILER_")) return att;
        const ct = typeof att.content_type === "string" ? att.content_type : "";
        const isMedia = ct.startsWith("image/") || ct.startsWith("video/") || /\.(?:png|jpe?g|gif|webp|avif|mp4|mov|webm)$/i.test(att.filename);
        if (!isMedia) return att;
        changed = true;
        return { ...att, filename: `SPOILER_${att.filename}` };
    });

    if (changed) {
        return { ...msg, attachments };
    }
}

definePlugin({
    name: "BlurNSFW",
    description: "Blur attachments in NSFW channels until hovered",
    tags: ["Privacy", "Appearance"],
    authors: [Devs.Ven],
    isVencord: true,
    isModified: true,
    settings,

    start() {
        applyStyle();
    },

    stop() {
        unregisterStyle(STYLE_ID);
    },

    gatewayBefore: {
        MESSAGE_CREATE(data: Record<string, any>) {
            return spoilerAttachments(data);
        },
        MESSAGE_UPDATE(data: Record<string, any>) {
            return spoilerAttachments(data);
        },
    },
});
