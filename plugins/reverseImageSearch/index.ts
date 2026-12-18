import { addContextMenuItem } from "@api/ContextMenu";
import { readClipboard } from "@utils/clipboard";
import { Devs } from "@utils/constants";
import { openExternal, showToast } from "@utils/native";
import definePlugin from "@utils/types";
import { getContextMessage } from "../viewRaw/messageContext";

const Engines: Record<string, string> = {
    Google: "https://lens.google.com/uploadbyurl?url=",
    Yandex: "https://yandex.com/images/search?rpt=imageview&url=",
    SauceNAO: "https://saucenao.com/search.php?url=",
    IQDB: "https://iqdb.org/?url=",
    Bing: "https://www.bing.com/images/search?view=detailv2&iss=sbi&q=imgurl:",
    TinEye: "https://www.tineye.com/search?url=",
    ImgOps: "https://imgops.com/start?url=",
};

const MAX_CHANNELS = 200;
const lastImageByChannel = new Map<string, string>();
const cleanups: (() => void)[] = [];

function extractImageUrl(msg: Record<string, any> | undefined): string | null {
    if (!msg) return null;
    if (Array.isArray(msg.attachments)) {
        const att = msg.attachments.find((a: any) =>
            a?.content_type?.startsWith?.("image/")
            || /\.(png|jpe?g|gif|webp|avif|bmp)$/i.test(a?.filename ?? ""),
        );
        const attUrl = att?.url ?? att?.proxy_url;
        if (typeof attUrl === "string" && /^https?:\/\//i.test(attUrl)) return attUrl;
    }
    if (Array.isArray(msg.embeds)) {
        for (const embed of msg.embeds) {
            const url = embed?.image?.url ?? embed?.image?.proxy_url ?? embed?.thumbnail?.url ?? embed?.thumbnail?.proxy_url;
            if (typeof url === "string" && /^https?:\/\//i.test(url)) return url;
        }
    }
    if (typeof msg.content === "string") {
        const match = msg.content.match(/https?:\/\/\S+\.(?:png|jpe?g|gif|webp|avif|bmp)(?:\?\S*)?/i);
        if (match) return match[0];
    }
    return null;
}

function trackMessageImage(msg: Record<string, any>) {
    const ch = msg?.channel_id;
    if (typeof ch !== "string") return;
    const url = extractImageUrl(msg);
    if (!url) return;
    lastImageByChannel.delete(ch);
    lastImageByChannel.set(ch, url);
    if (lastImageByChannel.size > MAX_CHANNELS) {
        const oldest = lastImageByChannel.keys().next().value;
        if (oldest !== undefined) lastImageByChannel.delete(oldest);
    }
}

function searchImage(src: string, engineUrl: string) {
    openExternal?.(`${engineUrl}${encodeURIComponent(src)}`);
}

function searchAllEngines(src: string) {
    for (const url of Object.values(Engines)) {
        searchImage(src, url);
    }
}

async function resolveContextImage(event: Equicord.UiClickEvent): Promise<string | null> {
    const msg = await getContextMessage(event);
    const fromMsg = extractImageUrl(msg);
    if (fromMsg) return fromMsg;
    if (event.channelId) {
        const cached = lastImageByChannel.get(event.channelId);
        if (cached) return cached;
    }
    const clip = readClipboard?.()?.trim();
    if (clip && /^https?:\/\/\S+/i.test(clip)) return clip;
    return null;
}

definePlugin({
    name: "ReverseImageSearch",
    description: "Adds ImageSearch to image context menus",
    authors: [Devs.Ven, Devs.Nuckyz],
    isVencord: true,
    tags: ["Media", "Utility"],

    start() {
        for (const [name, baseUrl] of Object.entries(Engines)) {
            cleanups.push(
                addContextMenuItem("image-context", {
                    id: `search-image-${name}`,
                    label: `Search Image: ${name}`,
                    icon: "icons/MagnifyingGlass.svg",
                    async onClick(event) {
                        const src = await resolveContextImage(event);
                        if (!src) {
                            showToast?.("ReverseImageSearch: No image URL found.", "warning");
                            return;
                        }
                        searchImage(src, baseUrl);
                    },
                }),
            );
        }

        cleanups.push(
            addContextMenuItem("image-context", {
                id: "search-image-all",
                label: "Search Image: All",
                icon: "icons/LinkExternalSmall.svg",
                async onClick(event) {
                    const src = await resolveContextImage(event);
                    if (!src) {
                        showToast?.("ReverseImageSearch: No image URL found.", "warning");
                        return;
                    }
                    searchAllEngines(src);
                },
            }),
            addContextMenuItem("message", {
                id: "search-image-google",
                label: "Search Image (Google)",
                icon: "icons/MagnifyingGlass.svg",
                async onClick(event) {
                    const src = await resolveContextImage(event);
                    if (!src) {
                        showToast?.("ReverseImageSearch: No image found in this message.", "warning");
                        return;
                    }
                    searchImage(src, Engines.Google);
                },
            }),
            addContextMenuItem("message", {
                id: "search-image-all",
                label: "Search Image (All Engines)",
                icon: "icons/LinkExternalSmall.svg",
                async onClick(event) {
                    const src = await resolveContextImage(event);
                    if (!src) {
                        showToast?.("ReverseImageSearch: No image found in this message.", "warning");
                        return;
                    }
                    searchAllEngines(src);
                },
            }),
        );
    },

    stop() {
        while (cleanups.length) cleanups.pop()?.();
        lastImageByChannel.clear();
    },

    gateway: {
        MESSAGE_CREATE(msg: Record<string, any>) {
            trackMessageImage(msg);
        },
        MESSAGE_UPDATE(msg: Record<string, any>) {
            trackMessageImage(msg);
        },
    },
});
