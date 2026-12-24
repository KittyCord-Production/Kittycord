import { definePluginSettings } from "@api/Settings";
import { copyToClipboard } from "@utils/clipboard";
import { EquicordDevs } from "@utils/constants";
import { openModal } from "@utils/modal";
import { showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";
import { getContextMessage } from "../viewRaw/messageContext";

const settings = definePluginSettings({
    clickMethod: {
        description: "Change the button to decode base64 content of any message.",
        type: OptionType.SELECT,
        options: [
            { label: "Left Click to decode the base64 content.", value: "Left", default: true },
            { label: "Right click to decode the base64 content.", value: "Right" },
        ],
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
        } catch { }
    }
    return out;
}

function copyWithToast(text: string, toastMessage = "Copied to clipboard!"): void {
    if (copyToClipboard?.(text)) showToast?.(toastMessage, "success");
}

function openDecodedBase64Modal(decodedContent: string[]): void {
    openModal({
        title: "Decoded Base64 Content",
        size: "lg",
        body: {
            type: "stack",
            gap: 8,
            children: [
                { type: "heading", title: "Decoded Content" },
                ...decodedContent.map((content): Equicord.UiNode => ({
                    type: "card",
                    padding: 10,
                    children: [{ type: "text", text: content, size: 13 }],
                })),
            ],
        },
        footer: decodedContent.map((_, index) => ({
            label: `Copy Decoded Content ${index + 1}`,
            variant: "primary",
            action: String(index),
        })),
        onAction(action) {
            const content = decodedContent[Number(action)];
            if (content !== undefined) copyWithToast(content, "Decoded content copied to clipboard!");
        },
    });
}

async function runDecodeAction(event: Equicord.UiClickEvent, copy: boolean): Promise<void> {
    const msg = await getContextMessage(event);
    const decoded = typeof msg?.content === "string" ? decodeBase64Matches(msg.content) : [];
    if (copy) decoded.forEach(content => copyWithToast(content));
    else openDecodedBase64Modal(decoded);
}

definePlugin({
    name: "DecodeBase64",
    description: "Decode base64 content of any message and copy the decoded content.",
    tags: ["Appearance", "Customisation", "Chat"],
    authors: [EquicordDevs.ThePirateStoner],
    settings,

    messagePopoverButton: {
        icon: "icons/AngleBrackets.svg",
        render() {
            const right = settings.store.clickMethod === "Right";
            return {
                label: right
                    ? "Copy Decoded (Left Click) / Decode Base64 (Right Click)"
                    : "Decode Base64 (Left Click) / Copy Decoded (Right Click)",
                icon: "icons/AngleBrackets.svg",
                onClick: event => void runDecodeAction(event, right),
                onContextMenu: event => void runDecodeAction(event, !right),
            };
        },
    },
});
