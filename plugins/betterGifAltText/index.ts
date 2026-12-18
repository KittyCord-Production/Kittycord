import { Devs } from "@utils/constants";
import definePlugin from "@utils/types";

function altFromUrl(url: unknown): string | null {
    if (typeof url !== "string" || !url) return null;
    let cleaned = url.split("?")[0].split("#")[0];
    try {
        cleaned = decodeURI(cleaned);
    } catch { }

    let name = cleaned
        .slice(cleaned.lastIndexOf("/") + 1)
        .replace(/\d/g, "")
        .replace(/\.(gif|mp4|webm|webp)$/i, "")
        .split(/[,\-_ ]+/g)
        .filter(Boolean)
        .slice(0, 20)
        .join(" ");

    if (name.length > 300) {
        name = name.slice(0, 300) + "...";
    }

    return name ? `GIF - ${name}` : null;
}

function improveGifAlt(msg: Record<string, any>): boolean {
    let changed = false;
    if (Array.isArray(msg?.attachments)) {
        for (const att of msg.attachments) {
            if (!att) continue;
            const isGif = att.content_type === "image/gif"
                || /\.gif(?:$|\?)/i.test(String(att.filename ?? att.url ?? ""));
            if (isGif && (!att.description || att.description === "GIF")) {
                const alt = altFromUrl(att.url || att.proxy_url || att.filename);
                if (alt) {
                    att.description = alt;
                    changed = true;
                }
            }
        }
    }
    if (Array.isArray(msg?.embeds)) {
        for (const emb of msg.embeds) {
            const isGifEmbed = emb?.type === "gifv"
                || (emb?.type === "image" && /\.gif(?:$|\?)/i.test(String(emb.url ?? emb.image?.url ?? "")));
            if (isGifEmbed && (!emb.title || emb.title === "GIF")) {
                const alt = altFromUrl(emb.url || emb.video?.url || emb.image?.url || emb.thumbnail?.url);
                if (alt) {
                    emb.title = alt;
                    changed = true;
                }
            }
        }
    }
    if (Array.isArray(msg?.message_snapshots)) {
        for (const snap of msg.message_snapshots) {
            if (snap?.message && improveGifAlt(snap.message)) {
                changed = true;
            }
        }
    }
    return changed;
}

definePlugin({
    name: "BetterGifAltText",
    description: "Change GIF alt text from simply being 'GIF' to containing the gif tags / filename",
    authors: [Devs.Ven],
    isVencord: true,
    tags: ["Media", "Accessibility", "Customisation"],

    gatewayBefore: {
        MESSAGE_CREATE(msg: Record<string, any>) {
            if (improveGifAlt(msg)) return msg;
        },
        MESSAGE_UPDATE(msg: Record<string, any>) {
            if (improveGifAlt(msg)) return msg;
        },
    },
});
