import { definePluginSettings } from "@api/Settings";
import { Devs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

const settings = definePluginSettings({
    originalImagesInChat: {
        type: OptionType.BOOLEAN,
        description: "Also load the original image in Chat. WARNING: Animated images will always animate and may cause lag.",
        default: false,
    },
});

const PIXEL_LIMIT = 2000 * 1200;

function upgradeImageUrl(rawUrl: unknown, width?: number, height?: number): string | null {
    if (typeof rawUrl !== "string" || !rawUrl.startsWith("https://")) return null;
    try {
        const url = new URL(rawUrl);
        if (!url.pathname.startsWith("/attachments/")) return null;
        if (settings.store.originalImagesInChat) {
            url.hostname = "cdn.discordapp.com";
            url.searchParams.delete("width");
            url.searchParams.delete("height");
            url.searchParams.delete("quality");
            url.searchParams.set("animated", "true");
            return url.toString();
        }
        if (typeof width === "number" && typeof height === "number" && width > 0 && height > 0) {
            url.searchParams.set("animated", "true");
            const pixels = width * height;
            if (pixels <= PIXEL_LIMIT) {
                url.searchParams.delete("width");
                url.searchParams.delete("height");
                url.searchParams.set("quality", "lossless");
            } else {
                const scale = Math.sqrt(pixels / PIXEL_LIMIT);
                url.searchParams.set("width", String(Math.round(width / scale)));
                url.searchParams.set("height", String(Math.round(height / scale)));
            }
            return url.toString();
        }
    } catch {
        return null;
    }
    return null;
}

function upgradeMessage(msg: Record<string, any>): boolean {
    if (!msg || typeof msg !== "object") return false;
    let changed = false;
    if (Array.isArray(msg.attachments)) {
        for (const att of msg.attachments) {
            if (!att) continue;
            const isImage =
                (typeof att.content_type === "string" && att.content_type.startsWith("image/")) ||
                (typeof att.content_type !== "string" && /\.(png|jpe?g|gif|webp|avif)(?:$|\?)/i.test(att.filename ?? att.url ?? ""));
            if (!isImage) continue;
            const next = upgradeImageUrl(att.proxy_url, att.width, att.height);
            if (next && next !== att.proxy_url) {
                att.proxy_url = next;
                changed = true;
            }
        }
    }
    if (Array.isArray(msg.embeds)) {
        for (const embed of msg.embeds) {
            for (const key of ["image", "thumbnail"]) {
                const media = embed?.[key];
                if (!media?.proxy_url) continue;
                const next = upgradeImageUrl(media.proxy_url, media.width, media.height);
                if (next && next !== media.proxy_url) {
                    media.proxy_url = next;
                    changed = true;
                }
            }
        }
    }
    if (msg.referenced_message && typeof msg.referenced_message === "object") {
        if (upgradeMessage(msg.referenced_message)) changed = true;
    }
    if (Array.isArray(msg.message_snapshots)) {
        for (const snap of msg.message_snapshots) {
            if (snap?.message && upgradeMessage(snap.message)) changed = true;
        }
    }
    return changed;
}

definePlugin({
    name: "FixImagesQuality",
    description: "Improves quality of images by loading them at their original resolution",
    authors: [Devs.Nuckyz, Devs.Ven],
    isVencord: true,
    tags: ["Media", "Appearance"],
    settings,

    gatewayBefore: {
        MESSAGE_CREATE(data: Record<string, any>) {
            if (upgradeMessage(data)) return data;
        },
        MESSAGE_UPDATE(data: Record<string, any>) {
            if (upgradeMessage(data)) return data;
        },
    },
});
