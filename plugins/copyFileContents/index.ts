import { addMessagePopoverButton, updateMessagePopoverButton } from "@api/MessagePopover";
import { copyToClipboard } from "@utils/clipboard";
import { Devs } from "@utils/constants";
import { showToast } from "@utils/native";
import definePlugin from "@utils/types";
import { getContextMessage } from "../viewRaw/messageContext";

const POPOVER_ID = "copy-file-contents";
const TEXT_MIME_RE = /^(?:text\/|application\/(?:json|xml|javascript|typescript|x-javascript|x-yaml|yaml|toml|x-sh|sql))/i;
const TEXT_EXT_RE = /\.(?:txt|md|markdown|json|jsonc|js|mjs|cjs|ts|mts|cts|jsx|tsx|rs|py|log|csv|tsv|xml|ya?ml|toml|css|scss|less|html?|sh|bash|zsh|bat|cmd|ps1|c|h|cpp|cc|cxx|hpp|cs|java|kt|kts|go|rb|php|sql|ini|cfg|conf|env|diff|patch|vue|svelte|lua|zig|swift|gradle|properties|gitignore|dockerfile|makefile|lock)$/i;
const MAX_COPY_BYTES = 5 * 1024 * 1024;

let removePopover: (() => void) | null = null;
let resetTimer: number | undefined;
let active = false;

function isTextAttachment(att: any): boolean {
    if (!att?.url && !att?.proxy_url) return false;
    const contentType = String(att.content_type ?? "");
    const filename = String(att.filename ?? "");
    return TEXT_MIME_RE.test(contentType) || TEXT_EXT_RE.test(filename);
}

function resolveAttachmentUrl(att: any): string | undefined {
    const raw = String(att?.url || att?.proxy_url || "").trim();
    if (!raw) return undefined;
    if (raw.startsWith("https://")) return raw;
    if (raw.startsWith("http://")) return `https://${raw.slice(7)}`;
    return undefined;
}

function findTextAttachment(msg: Record<string, any> | undefined): any {
    if (!msg) return undefined;
    const direct = Array.isArray(msg.attachments) ? msg.attachments.find(isTextAttachment) : undefined;
    if (direct) return direct;
    const snapAtts = msg.message_snapshots?.[0]?.message?.attachments;
    return Array.isArray(snapAtts) ? snapAtts.find(isTextAttachment) : undefined;
}

function flashCopiedFeedback(): void {
    if (!active) return;
    if (resetTimer !== undefined) {
        clearTimeout(resetTimer);
        resetTimer = undefined;
    }
    updateMessagePopoverButton(POPOVER_ID, {
        icon: "icons/CheckmarkSmall.svg",
        tooltip: "Copied!",
        color: "positive",
    });
    resetTimer = setTimeout(() => {
        resetTimer = undefined;
        if (!active) return;
        updateMessagePopoverButton(POPOVER_ID, {
            icon: "icons/Copy.svg",
            tooltip: "Copy File Contents",
            color: "default",
        });
    }, 2000);
}

definePlugin({
    name: "CopyFileContents",
    description: "Adds a button to text file attachments to copy their contents",
    tags: ["Utility"],
    authors: [Devs.Obsidian, Devs.Nuckyz],
    isVencord: true,

    start() {
        active = true;
        removePopover = addMessagePopoverButton(POPOVER_ID, {
            icon: "icons/Copy.svg",
            tooltip: "Copy File Contents",
            async onClick(event) {
                const msg = await getContextMessage(event);
                if (!active) return;
                const att = findTextAttachment(msg);
                const url = resolveAttachmentUrl(att);
                if (!url) {
                    showToast?.("CopyFileContents: no text attachment on message", "info");
                    return;
                }
                if (typeof att.size === "number" && att.size > MAX_COPY_BYTES) {
                    showToast?.("File too large to copy", "warning");
                    return;
                }
                void fetch(url)
                    .then(response => {
                        if (!response.ok) throw new Error(`Attachment HTTP ${response.status}`);
                        return response.text();
                    })
                    .then(text => {
                        if (!active) return;
                        if (!copyToClipboard?.(text)) throw new Error("Clipboard unavailable");
                        flashCopiedFeedback();
                        showToast?.(`Copied ${text.length} chars from ${att.filename || "file"}`, "success");
                    })
                    .catch(() => {
                        if (active) showToast?.("CopyFileContents: fetch failed", "danger");
                    });
            },
        });
    },

    stop() {
        active = false;
        if (resetTimer !== undefined) {
            clearTimeout(resetTimer);
            resetTimer = undefined;
        }
        removePopover?.();
        removePopover = null;
    },
});
