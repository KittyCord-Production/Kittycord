import { addChatBarButton } from "@api/ChatButtons";
import { definePluginSettings } from "@api/Settings";
import { copyToClipboard } from "@utils/clipboard";
import { Devs } from "@utils/constants";
import { openModal } from "@utils/modal";
import { showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const settings = definePluginSettings({
    replaceMessageContents: {
        type: OptionType.BOOLEAN,
        description: "Replace timestamps in message contents",
        default: true,
    },
});

let removeBtn: (() => void) | null = null;

const FORMAT_OPTIONS = [
    { label: "Relative (R)", value: "R" },
    { label: "Short Time (t)", value: "t" },
    { label: "Long Time (T)", value: "T" },
    { label: "Short Date (d)", value: "d" },
    { label: "Short Date/Time (s)", value: "s" },
    { label: "Long Date/Time (S)", value: "S" },
    { label: "Long Date (D)", value: "D" },
    { label: "Short Date + Time (f)", value: "f" },
    { label: "Full Date + Time (F)", value: "F" },
] as const;

function formatTimestamp(value: string, format: string): string {
    return `<t:${Math.round((new Date(value).getTime() || Date.now()) / 1000)}:${format}>`;
}

function pickerBody(value: string, format: string): Equicord.UiNode {
    return {
        type: "stack",
        gap: 12,
        children: [
            { type: "input", id: "timestamp-date", value, placeholder: "YYYY-MM-DDTHH:MM", action: "date" },
            { type: "heading", title: "Format" },
            {
                type: "row",
                gap: 8,
                wrap: true,
                children: FORMAT_OPTIONS.map(o => ({
                    type: "button" as const,
                    id: `timestamp-format-${o.value}`,
                    label: o.label,
                    variant: o.value === format ? "primary" as const : "secondary" as const,
                    action: `format:${o.value}`,
                })),
            },
            { type: "heading", title: "Raw Markdown:", description: formatTimestamp(value, format) },
        ],
    };
}

function parseTime(time: string) {
    const cleanTime = time.slice(1, -1).replace(/(\d)(AM|PM)$/i, "$1 $2");

    const date = new Date(`${new Date().toDateString()} ${cleanTime}`);
    if (Number.isNaN(date.getTime())) return time;

    // tomorrow can be 23 or 25 hours away across dst changes
    if (Date.now() > date.getTime()) date.setDate(date.getDate() + 1);

    return `<t:${Math.round(date.getTime() / 1000)}:t>`;
}

definePlugin({
    name: "SendTimestamps",
    description: "Send timestamps easily via chat box button & text shortcuts. Read the extended description!",
    authors: [Devs.Ven, Devs.Tyler, Devs.Grzesiek11],
    isVencord: true,
    tags: ["Chat", "Commands"],
    settings,

    start() {
        removeBtn = addChatBarButton("send-timestamp", {
            chat: "any",
            icon: "icons/Calendar.svg",
            tooltip: "Insert Timestamp",
            onClick() {
                let value = "";
                let format = "f";
                const modal = openModal({
                    title: "Timestamp Picker",
                    body: pickerBody(value, format),
                    footer: [{ id: "timestamp-copy", label: "Copy", variant: "secondary", action: "copy" }],
                    onAction(action, next) {
                        if (action === "copy") {
                            if (copyToClipboard?.(formatTimestamp(value, format))) showToast?.("Copied to clipboard!", "success");
                            return;
                        }
                        if (action === "date") value = next ?? "";
                        else if (action.startsWith("format:")) format = action.slice(7);
                        modal.update({ body: pickerBody(value, format) });
                    },
                });
            },
        });
    },

    stop() {
        removeBtn?.();
        removeBtn = null;
    },

    onBeforeMessageSend(_, msg) {
        if (settings.store.replaceMessageContents) {
            msg.content = msg.content.replace(/`\d{1,2}:\d{2} ?(?:AM|PM)?`/gi, parseTime);
        }
    },
});
