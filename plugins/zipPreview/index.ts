import { addMessageAccessory, removeMessageAccessory } from "@api/MessageAccessories";
import { MessageStore } from "@api/Stores";
import { copyToClipboard } from "@utils/clipboard";
import { EquicordDevs } from "@utils/constants";
import { confirmAction } from "@utils/modal";
import { openExternal, showToast } from "@utils/native";
import definePlugin from "@utils/types";

const MAX_ZIP_BYTES = 50 * 1024 * 1024;
const DISCORD_ATTACHMENT_HOSTS = new Set(["cdn.discordapp.com", "media.discordapp.net"]);

function formatBytes(bytes: number): string {
    if (!Number.isFinite(bytes) || bytes < 0) return "unknown size";
    if (bytes < 1024) return `${bytes} B`;
    if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(2)} KB`;
    return `${(bytes / 1024 / 1024).toFixed(2)} MB`;
}

function isZipAttachment(att: Record<string, any>): boolean {
    const name = String(att?.filename ?? "");
    const ct = String(att?.content_type ?? "").toLowerCase();
    return /\.zip$/i.test(name) || ct === "application/zip" || ct === "application/x-zip-compressed";
}

function isValidDiscordAttachmentPath(path: string): boolean {
    if (
        path.includes("\\")
        || path.includes("..")
        || path.includes("://")
        || path.startsWith("/")
        || path.startsWith("//")
    ) {
        return false;
    }
    const parts = path.split("/");
    return parts.length >= 3
        && /^\d+$/.test(parts[0])
        && /^\d+$/.test(parts[1])
        && parts.slice(2).every(part => part.length > 0);
}

function getDiscordAttachmentPath(raw: string): string | null {
    try {
        const parsed = new URL(raw);
        if (parsed.protocol !== "https:") return null;
        if (!DISCORD_ATTACHMENT_HOSTS.has(parsed.hostname)) return null;
        if (!parsed.pathname.startsWith("/attachments/")) return null;
        const attachmentPath = parsed.pathname.slice("/attachments/".length);
        if (!isValidDiscordAttachmentPath(attachmentPath)) return null;
        return `${attachmentPath}${parsed.search}`;
    } catch {
        return null;
    }
}

function isSafeHttpsUrl(raw: string): boolean {
    try {
        const parsed = new URL(raw);
        if (parsed.protocol !== "https:") return false;
        if (DISCORD_ATTACHMENT_HOSTS.has(parsed.hostname)) {
            return getDiscordAttachmentPath(raw) !== null;
        }
        return true;
    } catch {
        return false;
    }
}

function openZipModal(archives: Record<string, any>[]): void {
    const lines = archives.map(a => {
        const name = String(a?.filename || "archive.zip");
        const bytes = Number(a?.size ?? -1);
        const size = formatBytes(bytes);
        const type = a?.content_type ? ` (${a.content_type})` : "";
        const sizeNote = bytes > MAX_ZIP_BYTES ? " [ZIP is too large to preview (>50 MB)]" : "";
        return `• ${name} — ${size}${type}${sizeNote}`;
    });
    const firstUrl = String(archives[0]?.url || archives[0]?.proxy_url || "");
    const safeUrl = isSafeHttpsUrl(firstUrl) ? firstUrl : "";
    const firstName = String(archives[0]?.filename || "archive.zip");
    confirmAction({
        title: `ZIP Preview (${archives.length})`,
        body: [
            ...lines,
            "",
            safeUrl
                ? `Choose "${safeUrl ? "Open & Copy Link" : "Copy Details"}" to open ${firstName} externally (if you did not request this intentionally, close this dialog).`
                : "Attachment URL is missing or invalid.",
            "Inline archive entry extraction requires native binary fetch / ZIP decompression support.",
        ].join("\n"),
        confirmText: safeUrl ? "Open & Copy Link" : "Copy Details",
        onConfirm() {
            if (safeUrl) {
                copyToClipboard?.(safeUrl);
                openExternal?.(safeUrl);
                showToast?.(`ZipPreview: opened & copied ${firstName} link.`, "success");
            } else {
                copyToClipboard?.(lines.join("\n"));
                showToast?.("ZipPreview: copied attachment details.", "success");
            }
        },
    });
}

definePlugin({
    name: "ZipPreview",
    description: "Previews ZIP contents inside file attachments.",
    tags: ["Chat", "Utility"],
    authors: [EquicordDevs.justjxke],

    start() {
        addMessageAccessory("ZipPreview", ({ message, channelId, messageId }) => {
            const attachments: Record<string, any>[] = Array.isArray(message.attachments) ? message.attachments : [];
            const archives = attachments.filter(isZipAttachment);
            if (archives.length === 0) return null;
            const firstName = String(archives[0]?.filename || "archive.zip");
            const firstSize = formatBytes(Number(archives[0]?.size ?? -1));
            return {
                type: "row",
                gap: 6,
                align: "center",
                children: [
                    { type: "button", id: `zip-preview-${messageId}`, label: "Preview ZIP", icon: "icons/Folder.svg", tooltip: "Expand ZIP attachment details", size: "small", variant: "secondary", action: `${channelId}:${messageId}` },
                    { type: "text", text: archives.length === 1 ? `ZIP: ${firstName} (${firstSize})` : `ZIP: ${firstName} +${archives.length - 1} more`, color: "muted" },
                ],
            };
        }, undefined, event => {
            const [channelId, messageId] = (event.action ?? "").split(":");
            const attachments = MessageStore.getMessage(channelId, messageId)?.attachments;
            const archives = Array.isArray(attachments) ? attachments.filter(isZipAttachment) : [];
            if (archives.length) openZipModal(archives);
        });
    },

    stop() {
        removeMessageAccessory("ZipPreview");
    },
});
