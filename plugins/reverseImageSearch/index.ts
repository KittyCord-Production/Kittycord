import { findGroupChildrenByChildId, NavContextMenuPatchCallback } from "@api/ContextMenu";
import { MessageStore } from "@api/Stores";
import { Devs } from "@utils/constants";
import { openExternal } from "@utils/native";
import definePlugin from "@utils/types";

const Engines: Record<string, string> = {
    Google: "https://lens.google.com/uploadbyurl?url=",
    Yandex: "https://yandex.com/images/search?rpt=imageview&url=",
    SauceNAO: "https://saucenao.com/search.php?url=",
    IQDB: "https://iqdb.org/?url=",
    Bing: "https://www.bing.com/images/search?view=detailv2&iss=sbi&q=imgurl:",
    TinEye: "https://www.tineye.com/search?url=",
    ImgOps: "https://imgops.com/start?url=",
};

const searchMenu: NavContextMenuPatchCallback = (children, { navId, channelId, messageId, attachmentId }) => {
    if (!channelId || !messageId) return;
    const message = MessageStore.getMessage(channelId, messageId);
    if (!message) return;
    const attachments = message.attachments ?? [];
    const attachment = attachmentId
        ? attachments.find((item: any) => item.id === attachmentId)
        : attachments.length === 1 ? attachments[0] : undefined;
    if (attachmentId && !attachment) return;
    if (attachment && !attachment.content_type?.startsWith("image/") && !/\.(png|jpe?g|gif|webp|avif|bmp)$/i.test(attachment.filename)) return;

    const embed = !attachments.length && message.embeds?.length === 1 ? message.embeds[0] : undefined;
    const image = attachment ?? embed?.image ?? embed?.thumbnail;
    const src = image?.url ?? image?.proxy_url ?? (!attachments.length && message.content?.trim().match(/^https?:\/\/\S+\.(?:png|jpe?g|gif|webp|avif|bmp)(?:\?\S*)?$/i)?.[0]);
    if (typeof src !== "string" || !/^https?:\/\//i.test(src)) return;

    const group = findGroupChildrenByChildId(navId === "message" ? "copy-link" : "copy-native-link", children);
    if (!group && navId === "message") return;
    const encoded = encodeURIComponent(src);
    (group ?? children).push({
        id: "search-image",
        label: "Search Image",
        children: [
            ...Object.entries(Engines).map(([engine, url]) => ({
                id: `search-image-${engine}`,
                label: engine,
                onClick() {
                    openExternal?.(url + encoded);
                },
            })),
            {
                id: "search-image-all",
                label: "All",
                onClick() {
                    for (const url of Object.values(Engines)) openExternal?.(url + encoded);
                },
            },
        ],
    });
};

definePlugin({
    name: "ReverseImageSearch",
    description: "Adds ImageSearch to image context menus",
    authors: [Devs.Ven, Devs.Nuckyz],
    isVencord: true,
    tags: ["Media", "Utility"],

    contextMenus: {
        "message": searchMenu,
        "image-context": searchMenu,
    },
});
