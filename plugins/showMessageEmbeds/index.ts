import { addContextMenuItem } from "@api/ContextMenu";
import { updateMessage } from "@api/MessageUpdater";
import { RestAPI } from "@api/RestAPI";
import { MessageStore } from "@api/Stores";
import { EquicordDevs } from "@utils/constants";
import { showToast } from "@utils/native";
import definePlugin from "@utils/types";

const cleanups: (() => void)[] = [];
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

async function updateEmbeds(channelId: string, messageId: string, mode: "show" | "remove", selectedUrl?: string): Promise<string> {
    const message = await loadMessage(channelId, messageId);
    if (!message) return "Could not load that message.";
    const embeds: Record<string, any>[] = Array.isArray(message.embeds) ? message.embeds : [];
    const existingUrls = getExistingEmbedUrls(message);
    const links = getMessageLinks(message);
    const url = selectedUrl ? normalizeUrl(selectedUrl) : links.find(link => existingUrls.has(link) === (mode === "remove"));
    if (!url) return mode === "show" ? "No link without a preview was found." : "No removable link preview was found.";

    if (mode === "remove") {
        if (!isUrlInMessage(message, url) || !existingUrls.has(url)) return "No removable link preview was found.";
        return updateMessage(channelId, messageId, {
            embeds: embeds.filter(embed => normalizeUrl(embed?.url ?? "") !== url),
        }) ? "Removed the local embed." : "The message is unavailable in the local cache.";
    }

    if (existingUrls.has(url)) return "Embed is already shown.";

    const { body } = await RestAPI.post<{ embeds?: Record<string, any>[]; }>({
        url: "/unfurler/embed-urls",
        body: { urls: [url] },
    });
    if (!running) return "Plugin stopped.";
    const added = body?.embeds?.filter(embed => !existingUrls.has(normalizeUrl(embed?.url ?? ""))) ?? [];
    if (!added.length) return "No embeds found";

    const latest = MessageStore.getMessage(channelId, messageId);
    const currentEmbeds: Record<string, any>[] = Array.isArray(latest?.embeds) ? latest.embeds : embeds;
    const latestUrls = new Set(currentEmbeds.map(embed => normalizeUrl(embed?.url ?? "")));
    const nextEmbeds = [...currentEmbeds, ...added.filter(embed => !latestUrls.has(normalizeUrl(embed?.url ?? "")))];
    const content = String(latest?.content ?? message.content ?? "");
    nextEmbeds.sort((a, b) => content.indexOf(String(a?.url ?? "")) - content.indexOf(String(b?.url ?? "")));

    const currentFlags = Number(latest?.flags ?? message.flags ?? 0);
    const patch: Record<string, any> = { embeds: nextEmbeds };
    if ((currentFlags & 4) !== 0) patch.flags = currentFlags & ~4;

    return updateMessage(channelId, messageId, patch)
        ? "Added the local embed."
        : "The message is unavailable in the local cache.";
}

function onEmbedAction(mode: "show" | "remove") {
    return async (event: Equicord.UiClickEvent) => {
        if (!event.channelId || !event.messageId) {
            showToast?.("Select a message first.", "warning");
            return;
        }
        try {
            showToast?.(await updateEmbeds(event.channelId, event.messageId, mode, event.value));
        } catch {
            showToast?.("Failed to get embed", "danger");
        }
    };
}

definePlugin({
    name: "ShowMessageEmbeds",
    description: "Adds a context menu option to show embeds for links that don't have one",
    tags: ["Appearance", "Chat"],
    authors: [EquicordDevs.Suffocate],

    start() {
        running = true;
        for (const nav of ["message", "attachment-link-context"]) {
            cleanups.push(
                addContextMenuItem(nav, {
                    icon: "icons/Eye.svg",
                    id: "vc-sme-show",
                    label: "Show Embed",
                    onClick: onEmbedAction("show"),
                }),
                addContextMenuItem(nav, {
                    icon: "icons/EyeSlash.svg",
                    id: "vc-sme-remove",
                    label: "Remove Embed",
                    onClick: onEmbedAction("remove"),
                }),
            );
        }
    },

    stop() {
        running = false;
        while (cleanups.length) cleanups.pop()?.();
    },
});
