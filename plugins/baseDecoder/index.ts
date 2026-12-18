import { addMessagePopoverButton, updateMessagePopoverButton } from "@api/MessagePopover";
import { definePluginSettings } from "@api/Settings";
import { copyToClipboard } from "@utils/clipboard";
import { EquicordDevs } from "@utils/constants";
import { confirmAction } from "@utils/modal";
import { showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";
import { getContextMessage } from "../viewRaw/messageContext";

const POPOVER_ID = "decode-base64";

function getTooltip(): string {
    return settings.store.clickMethod === "Right"
        ? "Copy Decoded (Left Click) / Decode Base64 (Right Click)"
        : "Decode Base64 (Left Click) / Copy Decoded (Right Click)";
}

function syncUi(): void {
    updateMessagePopoverButton(POPOVER_ID, {
        tooltip: getTooltip(),
        clickMethod: settings.store.clickMethod,
    });
}

const settings = definePluginSettings({
    clickMethod: {
        description: "Change the button to decode base64 content of any message.",
        type: OptionType.SELECT,
        options: [
            { label: "Left Click to decode the base64 content.", value: "Left", default: true },
            { label: "Right click to decode the base64 content.", value: "Right" },
        ],
        onChange: syncUi,
    },
});

const B64_RE = /(?<![A-Za-z0-9+/])(?:[A-Za-z0-9+/]{4})+(?:[A-Za-z0-9+/]{2}==|[A-Za-z0-9+/]{3}=)?(?![A-Za-z0-9+/=])|(?<![A-Za-z0-9+/])[A-Za-z0-9+/]{2,3}={1,2}(?![A-Za-z0-9+/=])/g;

function decodeBase64Matches(text: string): string[] {
    const out: string[] = [];
    const matches = text.match(B64_RE) ?? [];
    for (const token of matches) {
        try {
            const bytes = Uint8Array.from(atob(token), character => character.charCodeAt(0));
            const decoded = new TextDecoder("utf-8", { fatal: true }).decode(bytes);
            if (decoded && !/[\x00-\x08\x0b\x0c\x0e-\x1f\x7f]/.test(decoded)) {
                out.push(decoded);
            }
        } catch {
            // Not valid base64
        }
    }
    return out;
}

let removePopover: (() => void) | null = null;

async function runDecodeAction(event: Equicord.UiClickEvent, mode: "modal" | "copy"): Promise<void> {
    const msg = await getContextMessage(event);
    const content = msg?.message_snapshots?.[0]?.message?.content ?? msg?.content;
    const decoded = typeof content === "string" ? decodeBase64Matches(content) : [];
    if (decoded.length === 0) {
        showToast?.("DecodeBase64: no base64 text found in message", "info");
        return;
    }
    const joined = decoded.join("\n");
    if (mode === "copy") {
        copyToClipboard?.(joined);
        showToast?.("Decoded content copied to clipboard!", "success");
        return;
    }
    confirmAction({
        title: "Decoded Base64 Content",
        body: joined,
        confirmText: "Copy Decoded Content",
        onConfirm: () => {
            if (copyToClipboard?.(joined)) {
                showToast?.("Decoded content copied to clipboard!", "success");
            }
        },
    });
}

definePlugin({
    name: "DecodeBase64",
    description: "Decode base64 content of any message and copy the decoded content.",
    tags: ["Appearance", "Customisation", "Chat"],
    authors: [EquicordDevs.ThePirateStoner],
    settings,

    start() {
        removePopover = addMessagePopoverButton(POPOVER_ID, {
            icon: "icons/AngleBrackets.svg",
            tooltip: getTooltip(),
            label: "Decode B64",
            color: "default",
            clickMethod: settings.store.clickMethod,
            onClick(event) {
                void runDecodeAction(event, settings.store.clickMethod === "Right" ? "copy" : "modal");
            },
            onContextMenu(event) {
                void runDecodeAction(event, settings.store.clickMethod === "Right" ? "modal" : "copy");
            },
        });
    },

    stop() {
        removePopover?.();
        removePopover = null;
    },
});
