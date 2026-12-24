import { saveBytes } from "@api/Files";
import { canvas, decode, encodeGif, text } from "@api/Images";
import { definePluginSettings, migratePluginSettings } from "@api/Settings";
import { MessageStore } from "@api/Stores";
import { EquicordDevs } from "@utils/constants";
import { openModal } from "@utils/modal";
import { showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const settings = definePluginSettings({
    lastWidth: {
        type: OptionType.NUMBER,
        default: 256,
        hidden: true,
        description: "",
    },
    lastHeight: {
        type: OptionType.NUMBER,
        default: 256,
        hidden: true,
        description: "",
    },
    lastCaptionMode: {
        type: OptionType.STRING,
        default: "none",
        hidden: true,
        description: "",
    },
    lastCaptionText: {
        type: OptionType.STRING,
        default: "",
        hidden: true,
        description: "",
    },
    lastCaptionSize: {
        type: OptionType.NUMBER,
        default: 40,
        hidden: true,
        description: "",
    },
    lastFontFamily: {
        type: OptionType.STRING,
        default: "Arial",
        hidden: true,
        description: "",
    },
    lastBubbleTipBase: {
        type: OptionType.NUMBER,
        default: 0.1,
        hidden: true,
        description: "",
    },
    maxWidth: {
        type: OptionType.NUMBER,
        default: 1024,
        description: "Maximum auto-fit width.",
    },
    maxHeight: {
        type: OptionType.NUMBER,
        default: 576,
        description: "Maximum auto-fit height.",
    },
});

migratePluginSettings("GifMaker", "gifMaker");
definePlugin({
    name: "GifMaker",
    description: "Create and caption GIFs from any media in chat or the GIF picker.",
    tags: ["Emotes", "Media"],
    authors: [EquicordDevs.Leon135, EquicordDevs.benjii],
    settings,
    contextMenus: {
        message(children, { channelId, messageId, attachmentId }) {
            if (!channelId || !messageId) return;
            const message = MessageStore.getMessage(channelId, messageId);
            const attachment = message?.attachments?.find((file: Record<string, string>) =>
                (!attachmentId || file.id === attachmentId) && /\.(png|jpe?g|webp|gif)$/i.test(file.filename),
            );
            const url = attachment?.proxy_url ?? attachment?.url;
            if (!url) return;
            children.push({
                id: "vc-gifmaker",
                label: "Make GIF",
                async onClick() {
                    try {
                        const response = await fetch(url);
                        if (!response.ok) throw new Error("Could not download the image.");
                        const frames = await decode(await response.bytes());
                        const source = frames[0];
                        const scale = Math.min(1, settings.store.maxWidth / source.width, settings.store.maxHeight / source.height);
                        let width = Math.max(1, Math.round(source.width * scale));
                        let height = Math.max(1, Math.round(source.height * scale));
                        let caption = settings.store.lastCaptionMode === "caption";
                        let captionText = settings.store.lastCaptionText;
                        let size = settings.store.lastCaptionSize;
                        let family = settings.store.lastFontFamily;
                        let exporting = false;
                        const modal = openModal({
                            title: "Make GIF",
                            body: {
                                type: "stack",
                                gap: 8,
                                children: [
                                    { type: "image", src: url, width: 320, height: 180 },
                                    { type: "text", text: "Width" },
                                    { type: "input", id: "width", value: String(width), action: "width" },
                                    { type: "text", text: "Height" },
                                    { type: "input", id: "height", value: String(height), action: "height" },
                                    { type: "select", id: "mode", value: caption ? "caption" : "none", action: "mode", options: [
                                        { label: "None", value: "none" },
                                        { label: "Caption", value: "caption" },
                                    ] },
                                    { type: "input", id: "text", value: captionText, placeholder: "Enter caption...", action: "text" },
                                    { type: "text", text: "Font" },
                                    { type: "select", id: "font", value: family, action: "font", options: [
                                        { label: "Sans serif", value: "Arial" },
                                        { label: "Serif", value: "serif" },
                                        { label: "Monospace", value: "monospace" },
                                    ] },
                                    { type: "text", text: "Font size" },
                                    { type: "input", id: "size", value: String(size), action: "size" },
                                ],
                            },
                            footer: [{ label: "Export", action: "export", variant: "primary" }],
                            async onAction(action, value) {
                                if (action === "width") width = Number(value);
                                if (action === "height") height = Number(value);
                                if (action === "mode") caption = value === "caption";
                                if (action === "text") captionText = String(value);
                                if (action === "font") family = String(value);
                                if (action === "size") size = Number(value);
                                if (action !== "export" || exporting) return;
                                const w = width, h = height;
                                if (![w, h].every(n => Number.isInteger(n) && n > 0 && n <= 4096))
                                    return showToast?.("Enter dimensions between 1 and 4096 pixels.", "critical");
                                if (caption && captionText && (w <= 20 || !(size >= 10 && size <= 100)))
                                    return showToast?.("Use a width over 20 pixels and a font size from 10 to 100.", "critical");
                                exporting = true;
                                try {
                                    settings.store.lastCaptionMode = caption ? "caption" : "none";
                                    settings.store.lastCaptionText = captionText;
                                    if (size >= 10 && size <= 100) settings.store.lastCaptionSize = size;
                                    settings.store.lastFontFamily = family;
                                    const strip = caption && captionText ? await text(w, captionText, {
                                        font: family === "serif" || family === "monospace" ? family : "sans-serif",
                                        size, padding: 10, background: 0xffffffff,
                                    }) : undefined;
                                    const top = strip?.height ?? 0;
                                    if (h + top > 4096 || w * (h + top) * frames.length > 16777216)
                                        return showToast?.("Use smaller dimensions for this animation.", "critical");
                                    const output = [];
                                    for (const image of frames) {
                                        if (!strip && w === image.width && h === image.height) output.push(image);
                                        else {
                                            const layers = [{ image, x: 0, y: top, width: w, height: h }];
                                            if (strip) layers.push({ image: strip, x: 0, y: 0, width: w, height: top });
                                            const frame = await canvas(w, h + top, layers);
                                            frame.delay = image.delay;
                                            output.push(frame);
                                        }
                                    }
                                    if (await saveBytes("export.gif", await encodeGif(output))) modal.close();
                                } catch (error) {
                                    showToast?.(String(error), "critical");
                                } finally {
                                    exporting = false;
                                }
                            },
                        });
                    } catch (error) {
                        showToast?.(String(error), "critical");
                    }
                },
            });
        },
    },
});
