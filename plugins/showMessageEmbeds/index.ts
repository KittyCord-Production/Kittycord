import { findGroupChildrenByChildId, NavContextMenuPatchCallback } from "@api/ContextMenu";
import { updateMessage } from "@api/MessageUpdater";
import { RestAPI } from "@api/RestAPI";
import { MessageStore } from "@api/Stores";
import { EquicordDevs } from "@utils/constants";
import { showToast } from "@utils/native";
import definePlugin from "@utils/types";

let running = false;

const YOUTUBE_RE = /(https?:\/\/)?(?:m\.|www\.)?(youtu\.be|youtube\.com)\/(embed\/|v\/|watch\?v=|watch\?.+&v=|shorts\/)?((\w|-){11})(?:\S+)?/;
const START_PARAM_RE = /^(?:(\d+h)?(\d+m)?(\d+s)?(\d+)?)?$/;
const URL_RE = /https?:\/\/[^\s<>]+/g;

function normalizeUrl(value: string): string {
    try {
        const parsed = new URL(value);
        if (parsed.protocol !== "https:" && parsed.protocol !== "http:") return "";
        let url = parsed.href;

        // Normalize YouTube links to https://www.youtube.com/watch?v=<id>(&start=<seconds>)
        if (YOUTUBE_RE.test(url)) {
            const params = new URLSearchParams(parsed.search);
            let start = 0;
            const startParam = params.get("start") || params.get("t");
            if (startParam && START_PARAM_RE.test(startParam)) {
                const hours = startParam.match(/(\d+)h/);
                const minutes = startParam.match(/(\d+)m/);
                const seconds = startParam.match(/(\d+)s/);
                const unqualified = startParam.match(/(\d+)$/);
                if (hours) start += parseInt(hours[1], 10) * 3600;
                if (minutes) start += parseInt(minutes[1], 10) * 60;
                if (seconds) start += parseInt(seconds[1], 10);
                if (unqualified) start += parseInt(unqualified[1], 10);
            }
            url = url.replace(YOUTUBE_RE, `https://www.youtube.com/watch?v=$4${start ? `&start=${start}` : ""}`);
        }

        const out = new URL(url);
        if (out.hostname === "x.com") out.hostname = "twitter.com";
        else if (out.hostname === "www.x.com") out.hostname = "www.twitter.com";
        if ((out.hostname === "tiktok.com" || out.hostname === "www.tiktok.com") && !out.searchParams.has("enable_tiktok_webview")) {
            out.searchParams.append("enable_tiktok_webview", "true");
        }
        return out.href;
    } catch {
        return "";
    }
}

function getMessageLinks(message: Record<string, any>): string[] {
    const raw: string[] = [];
    const content = String(message.content ?? "");
    const contentMatches = content.match(URL_RE);
    if (contentMatches) raw.push(...contentMatches);

    const embeds: Record<string, any>[] = Array.isArray(message.embeds) ? message.embeds : [];
    for (const embed of embeds) {
        const desc = String(embed?.rawDescription ?? embed?.description ?? "");
        const descMatches = desc.match(URL_RE);
        if (descMatches) raw.push(...descMatches);
        if (Array.isArray(embed?.fields)) {
            for (const field of embed.fields) {
                const fieldMatches = String(field?.value ?? "").match(URL_RE);
                if (fieldMatches) raw.push(...fieldMatches);
            }
        }
    }

    return [...new Set(raw.map(normalizeUrl).filter(Boolean))];
}

function getExistingEmbedUrls(message: Record<string, any>): Set<string> {
    const urls = new Set<string>();
    const embeds: Record<string, any>[] = Array.isArray(message.embeds) ? message.embeds : [];
    for (const embed of embeds) {
        const n = normalizeUrl(embed?.url ?? "");
        if (n) urls.add(n);
    }
    const attachments: Record<string, any>[] = Array.isArray(message.attachments) ? message.attachments : [];
    for (const att of attachments) {
        const n = normalizeUrl(att?.url ?? "");
        if (n) urls.add(n);
    }
    return urls;
}

function isUrlInMessage(message: Record<string, any>, normalizedTarget: string): boolean {
    const content = String(message.content ?? "");
    for (const u of content.match(URL_RE) ?? []) {
        if (u === normalizedTarget || normalizeUrl(u) === normalizedTarget) return true;
    }
    const embeds: Record<string, any>[] = Array.isArray(message.embeds) ? message.embeds : [];
    for (const embed of embeds) {
        if (normalizeUrl(embed?.url ?? "") === normalizedTarget) continue;
        const desc = String(embed?.rawDescription ?? embed?.description ?? "");
        if (desc.includes(normalizedTarget) || (desc.match(URL_RE) ?? []).some(u => normalizeUrl(u) === normalizedTarget)) {
            return true;
        }
        if (Array.isArray(embed?.fields) && embed.fields.some((f: any) => {
            const val = String(f?.value ?? "");
            return val.includes(normalizedTarget) || (val.match(URL_RE) ?? []).some(u => normalizeUrl(u) === normalizedTarget);
        })) {
            return true;
        }
    }
    return false;
}

async function loadMessage(channelId: string, messageId: string): Promise<Record<string, any> | undefined> {
    const cached = MessageStore.getMessage(channelId, messageId);
    if (cached) return cached;
    const { body } = await RestAPI.get<Record<string, any>[]>({
        url: `/channels/${channelId}/messages`,
        query: { around: messageId, limit: 1 },
    });
    return Array.isArray(body) ? body.find(message => message.id === messageId) : undefined;
}

async function updateEmbeds(channelId: string, messageId: string, mode: "show" | "remove", url: string) {
    const message = await loadMessage(channelId, messageId);
    if (!message) return;
    const embeds: Record<string, any>[] = Array.isArray(message.embeds) ? message.embeds : [];
    const existingUrls = getExistingEmbedUrls(message);

    if (mode === "remove") {
        if (!isUrlInMessage(message, url) || !existingUrls.has(url)) return;
        updateMessage(channelId, messageId, {
            embeds: embeds.filter(embed => normalizeUrl(embed?.url ?? "") !== url),
        });
        return;
    }

    if (existingUrls.has(url)) return;

    const { body } = await RestAPI.post<{ embeds?: Record<string, any>[]; }>({
        url: "/unfurler/embed-urls",
        body: { urls: [url] },
    });
    if (!running) return;
    const added = body?.embeds?.filter(embed => !existingUrls.has(normalizeUrl(embed?.url ?? ""))) ?? [];
    if (!added.length) {
        showToast?.("No embeds found", "critical");
        return;
    }

    const latest = MessageStore.getMessage(channelId, messageId);
    const currentEmbeds: Record<string, any>[] = Array.isArray(latest?.embeds) ? latest.embeds : embeds;
    const latestUrls = new Set(currentEmbeds.map(embed => normalizeUrl(embed?.url ?? "")));
    const nextEmbeds = [...currentEmbeds, ...added.filter(embed => !latestUrls.has(normalizeUrl(embed?.url ?? "")))];
    const content = String(latest?.content ?? message.content ?? "");
    nextEmbeds.sort((a, b) => content.indexOf(String(a?.url ?? "")) - content.indexOf(String(b?.url ?? "")));

    const currentFlags = Number(latest?.flags ?? message.flags ?? 0);
    const patch: Record<string, any> = { embeds: nextEmbeds };
    if ((currentFlags & 4) !== 0) patch.flags = currentFlags & ~4;

    updateMessage(channelId, messageId, patch);
}

function onEmbedAction(mode: "show" | "remove", url: string) {
    return (event: Equicord.UiClickEvent) => {
        if (!event.channelId || !event.messageId) return;
        updateEmbeds(event.channelId, event.messageId, mode, url)
            .catch(() => showToast?.("Failed to get embed", "critical"));
    };
}

const addShowEmbedButton: NavContextMenuPatchCallback = (children, { channelId, messageId, attachmentId, navId }) => {
    const message = channelId && messageId ? MessageStore.getMessage(channelId, messageId) : undefined;
    if (!message) return;
    const existingUrls = getExistingEmbedUrls(message);
    const attachment = attachmentId && message.attachments?.find((item: any) => item.id === attachmentId);
    if (!attachment && (attachmentId || navId === "attachment-link-context")) return;
    const links = attachment ? [normalizeUrl(attachment.url)] : getMessageLinks(message);
    const show = links.find(link => link && !existingUrls.has(link));
    const remove = links.find(link => existingUrls.has(link) && isUrlInMessage(message, link));
    const group = findGroupChildrenByChildId("copy-native-link", children) ?? children;
    if (show) {
        group.splice(0, 0, {
            id: "vc-sme-show",
            label: "Show Embed",
            onClick: onEmbedAction("show", show),
        });
    } else if (remove) {
        group.splice(0, 0, {
            id: "vc-sme-remove",
            label: "Remove Embed",
            onClick: onEmbedAction("remove", remove),
        });
    }
};

definePlugin({
    name: "ShowMessageEmbeds",
    description: "Adds a context menu option to show embeds for links that don't have one",
    tags: ["Appearance", "Chat"],
    authors: [EquicordDevs.Suffocate],

    contextMenus: {
        "message": addShowEmbedButton,
        "attachment-link-context": addShowEmbedButton,
    },

    start() {
        running = true;
    },

    stop() {
        running = false;
    },
});
