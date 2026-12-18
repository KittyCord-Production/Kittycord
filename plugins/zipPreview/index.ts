import { addMessageAccessoryButton } from "@api/MessageAccessories";
import { copyToClipboard } from "@utils/clipboard";
import { EquicordDevs } from "@utils/constants";
import { confirmAction } from "@utils/modal";
import { openExternal, showToast } from "@utils/native";
import definePlugin from "@utils/types";

const MAX_ZIP_BYTES = 50 * 1024 * 1024;
const MAX_TRACKED_ACCESSORIES = 200;
const DISCORD_ATTACHMENT_HOSTS = new Set(["cdn.discordapp.com", "media.discordapp.net"]);

let running = false;
const accessoryCleanups = new Map<string, () => void>();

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

function removeAccessory(messageId: string): void {
    const dispose = accessoryCleanups.get(messageId);
    if (dispose) {
        dispose();
        accessoryCleanups.delete(messageId);
    }
}

function clearZipPreviewCache(): void {
    for (const dispose of accessoryCleanups.values()) dispose();
    accessoryCleanups.clear();
}

function syncMessageAccessory(msg: Record<string, any> | undefined): void {
    if (!running || !msg || typeof msg.id !== "string") return;
    const attachments: Record<string, any>[] = Array.isArray(msg.attachments) ? msg.attachments : [];
    const archives = attachments.filter(isZipAttachment);
    removeAccessory(msg.id);
    if (archives.length === 0) return;

    if (accessoryCleanups.size >= MAX_TRACKED_ACCESSORIES) {
        const oldest = accessoryCleanups.keys().next().value;
        if (oldest) removeAccessory(oldest);
    }

    const first = archives[0];
    const firstName = String(first?.filename || "archive.zip");
    const firstSize = formatBytes(Number(first?.size ?? -1));
    const summary = archives.length === 1
        ? `ZIP: ${firstName} (${firstSize})`
        : `ZIP: ${firstName} +${archives.length - 1} more`;

    const dispose = addMessageAccessoryButton(
        `zip-preview-${msg.id}`,
        {
            icon: "icons/Folder.svg",
            label: "Preview ZIP",
            text: summary,
            tooltip: "Expand ZIP attachment details",
            color: "default",
            onClick() {
                openZipModal(archives);
            },
        },
        msg.id,
    );
    accessoryCleanups.set(msg.id, dispose);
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
        running = true;
    },

    stop() {
        running = false;
        clearZipPreviewCache();
    },

    gateway: {
        READY() {
            clearZipPreviewCache();
        },
        MESSAGE_CREATE(msg: Record<string, any>) {
            syncMessageAccessory(msg);
        },
        MESSAGE_UPDATE(msg: Record<string, any>) {
            if (msg?.attachments) syncMessageAccessory(msg);
        },
        MESSAGE_DELETE(data: { id?: string }) {
            if (typeof data?.id === "string") removeAccessory(data.id);
        },
        MESSAGE_DELETE_BULK(data: { ids?: string[] }) {
            if (Array.isArray(data?.ids)) {
                for (const id of data.ids) {
                    if (typeof id === "string") removeAccessory(id);
                }
            }
        },
    },
});
