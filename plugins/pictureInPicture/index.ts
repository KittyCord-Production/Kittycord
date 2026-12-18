import { addMessagePopoverButton, updateMessagePopoverButton } from "@api/MessagePopover";
import { definePluginSettings } from "@api/Settings";
import { registerStyle } from "@api/Styles";
import { copyToClipboard } from "@utils/clipboard";
import { Devs } from "@utils/constants";
import { openExternal, showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";
import { getContextMessage } from "../viewRaw/messageContext";

const VIDEO_EXTENSION = /\.(?:mp4|webm|mov|mkv|m4v|ogv|avi)(?:$|[?#])/i;
const STYLE_ID = "picture-in-picture";
const STYLE_CSS = [
    ".vc-pip-button {",
    "    color: var(--interactive-icon-default);",
    "}",
    ".vc-pip-button:hover {",
    "    background-color: var(--background-mod-subtle);",
    "    color: var(--interactive-icon-hover);",
    "}",
].join("\n");

const settings = definePluginSettings({
    loop: {
        description: "Whether to make the PiP video loop or not",
        type: OptionType.BOOLEAN,
        default: true,
        restartNeeded: false,
        onChange(value) {
            updateMessagePopoverButton("picture-in-picture", { loop: value });
        },
    },
});

function validateHttpUrl(raw: string): string | null {
    try {
        const parsed = new URL(raw);
        if (parsed.protocol !== "https:" && parsed.protocol !== "http:") return null;
        return parsed.toString();
    } catch {
        return null;
    }
}

async function findVideoUrl(event: Equicord.UiClickEvent): Promise<string> {
    if (typeof event.value === "string" && validateHttpUrl(event.value) && VIDEO_EXTENSION.test(event.value)) {
        return event.value;
    }
    const msg = await getContextMessage(event);
    if (!msg) return "";
    if (Array.isArray(msg.attachments)) {
        const video = msg.attachments.find((a: any) =>
            String(a?.content_type ?? "").startsWith("video/")
            || VIDEO_EXTENSION.test(String(a?.url ?? ""))
            || VIDEO_EXTENSION.test(String(a?.proxy_url ?? "")),
        );
        if (video?.url) return String(video.url);
        if (video?.proxy_url) return String(video.proxy_url);
    }
    if (Array.isArray(msg.embeds)) {
        const emb = msg.embeds.find((e: any) => e?.video?.url || e?.video?.proxy_url);
        if (emb?.video?.url) return String(emb.video.url);
        if (emb?.video?.proxy_url) return String(emb.video.proxy_url);
    }
    return "";
}

async function openVideoPiP(event: Equicord.UiClickEvent): Promise<void> {
    const videoUrl = await findVideoUrl(event);
    if (!videoUrl) {
        showToast?.("This message has no video.", "info");
        return;
    }
    const safeUrl = validateHttpUrl(videoUrl);
    if (!safeUrl || !openExternal) {
        showToast?.("PictureInPicture: invalid or unsupported video URL.", "warning");
        return;
    }
    try {
        openExternal(safeUrl);
        copyToClipboard?.(safeUrl);
        showToast?.(
            `Opened video in your browser (loop: ${settings.store.loop ? "on" : "off"}).`,
            "info",
        );
    } catch {
        showToast?.("PictureInPicture: failed to open video externally.", "danger");
    }
}

const cleanups: (() => void)[] = [];

definePlugin({
    name: "PictureInPicture",
    description: "Adds picture in picture to videos (next to the Download button)",
    tags: ["Media", "Utility"],
    authors: [Devs.Lumap],
    isVencord: true,
    settings,

    start() {
        cleanups.splice(0).forEach(fn => fn());
        cleanups.push(
            registerStyle(STYLE_ID, STYLE_CSS),
            addMessagePopoverButton("picture-in-picture", {
                icon: "icons/WindowTop.svg",
                tooltip: "Toggle Picture in Picture",
                label: "Picture in Picture",
                loop: settings.store.loop,
                onClick: event => void openVideoPiP(event),
            }),
        );
    },

    stop() {
        cleanups.splice(0).forEach(fn => fn());
    },
});
