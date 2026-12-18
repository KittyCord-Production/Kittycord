import { addContextMenuItem } from "@api/ContextMenu";
import { showNotification } from "@api/Notifications";
import { definePluginSettings } from "@api/Settings";
import * as Storage from "@api/Storage";
import { copyToClipboard } from "@utils/clipboard";
import { Devs } from "@utils/constants";
import { openModal } from "@utils/modal";
import { showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";
import { getContextMessage } from "../viewRaw/messageContext";

const STORED = "reminders";
const SHOW_KEY = "show";
const PREVIEW = 200;
const CHECK_MS = 30_000;
const MINUTE_MS = 60_000;
const DELAYS = [
    { label: "In 30 minutes", delay: 30 * MINUTE_MS },
    { label: "In 1 hour", delay: 60 * MINUTE_MS },
    { label: "In 3 hours", delay: 180 * MINUTE_MS },
    { label: "Tomorrow", delay: 1440 * MINUTE_MS },
] as const;

type Reminder = {
    id: string;
    channel: string;
    guild: string | null;
    author: string;
    preview: string;
    due: number;
};

let timer: number | undefined;
let removeMenu: (() => void) | null = null;
let modalHandle: Equicord.CustomModalHandle | null = null;

function load(): Reminder[] {
    const raw = Storage.get<Reminder[]>(STORED, []);
    return Array.isArray(raw) ? raw.filter(item => item && typeof item === "object" && typeof item.id === "string") : [];
}

function save(items: Reminder[]) {
    Storage.set(STORED, items);
}

function previewText(content: string): string {
    const flat = content.split(/\s+/).filter(Boolean).join(" ");
    return flat ? Array.from(flat).slice(0, PREVIEW).join("") : "Attachment";
}

function link(guild: string | null, channel: string, id: string): string {
    return `https://discord.com/channels/${guild ?? "@me"}/${channel}/${id}`;
}

function clock(ms: number): string {
    const date = new Date(ms);
    return `${String(date.getHours()).padStart(2, "0")}:${String(date.getMinutes()).padStart(2, "0")}`;
}

function when(due: number, now: number): string {
    const left = Math.floor(Math.max(0, due - now) / MINUTE_MS);
    const at = clock(due);
    if (left < 1) return `Due now, ${at}`;
    if (left < 60) return `In ${left} min, ${at}`;
    return `In ${Math.floor(left / 60)} h ${left % 60} min, ${at}`;
}

function renderBody(): Equicord.UiNode {
    const current = Date.now();
    const items = load().sort((a, b) => a.due - b.due);
    const rows: Equicord.UiNode[] = items.length === 0
        ? [{ type: "text", text: "No reminders set.", color: "muted" }]
        : items.map(item => ({
            type: "row",
            gap: 8,
            align: "center",
            children: [
                {
                    type: "stack",
                    gap: 2,
                    flexGrow: 1,
                    children: [
                        { type: "text", text: item.author, size: 14, weight: 700 },
                        { type: "text", text: item.preview, size: 13 },
                        { type: "text", text: when(item.due, current), size: 12, color: "muted" },
                    ],
                },
                {
                    type: "button",
                    id: `reminders-copy-${item.id}`,
                    label: "Copy link",
                    variant: "secondary",
                    action: `copy:${item.id}`,
                },
                {
                    type: "button",
                    id: `reminders-cancel-${item.id}`,
                    label: "Cancel",
                    variant: "secondary",
                    action: `cancel:${item.id}`,
                },
            ],
        }));
    return { type: "scroll", maxHeight: 480, gap: 6, paddingY: 4, children: rows };
}

function redraw() {
    modalHandle?.update({ body: renderBody() });
}

function showReminders() {
    const modal = openModal({
        title: "Reminders",
        size: "lg",
        body: renderBody(),
        onAction(action) {
            if (action.startsWith("copy:")) {
                const id = action.slice(5);
                const item = load().find(entry => entry.id === id);
                if (!item) return;
                copyToClipboard?.(link(item.guild, item.channel, item.id));
                showToast?.("Link copied.", "success");
                return;
            }
            if (action.startsWith("cancel:")) {
                const id = action.slice(7);
                const items = load();
                const at = items.findIndex(entry => entry.id === id);
                if (at === -1) return;
                items.splice(at, 1);
                save(items);
                redraw();
                showToast?.("Reminder canceled.", "info");
            }
        },
        onClose() {
            modalHandle = null;
        },
    });
    modalHandle = modal;
}

async function remind(event: Equicord.UiClickEvent, delay: number) {
    const message = await getContextMessage(event);
    const id = typeof message?.id === "string" ? message.id : event.messageId;
    const channel = typeof message?.channel_id === "string" ? message.channel_id : event.channelId;
    if (!id || !channel) {
        showToast?.("Could not identify the message.", "warning");
        return;
    }
    const items = load().filter(item => item.id !== id);
    items.push({
        id,
        channel,
        guild: typeof message?.guild_id === "string"
            ? message.guild_id
            : (typeof event.guildId === "string" ? event.guildId : null),
        author: typeof message?.author?.username === "string" ? message.author.username : "",
        preview: previewText(typeof message?.content === "string" ? message.content : ""),
        due: Date.now() + delay,
    });
    save(items);
    showToast?.("Reminder set.", "success");
    redraw();
}

function fireDue() {
    const now = Date.now();
    const items = load();
    const due = items.filter(item => item.due <= now);
    if (due.length === 0) return;
    save(items.filter(item => item.due > now));
    for (const item of due) {
        showNotification({
            title: "Reminder",
            body: `${item.author}: ${item.preview}`,
        });
    }
    redraw();
}

const settings = definePluginSettings({
    show: {
        type: OptionType.COMPONENT,
        displayName: "Show reminders",
        description: "Lists the reminders you have set.",
        render(): Equicord.UiNode {
            return {
                type: "button",
                id: "reminders-show",
                label: "Show reminders",
                icon: "icons/Clock.svg",
                variant: "secondary",
                action: SHOW_KEY,
            };
        },
        onAction(action: string) {
            if (action === SHOW_KEY) showReminders();
        },
    },
});

definePlugin({
    name: "Reminders",
    description: "Reminds you about a message later with a notification.",
    tags: ["Utility", "Notifications"],
    authors: [Devs.Kittycord],
    enabledByDefault: true,
    settings,

    start() {
        fireDue();
        timer = setInterval(fireDue, CHECK_MS);
        removeMenu = addContextMenuItem("message", {
            id: "reminders-menu",
            label: "Remind me",
            icon: "icons/Clock.svg",
            children: DELAYS.map((entry, index) => ({
                id: `reminders-delay-${index}`,
                label: entry.label,
                onClick(event) {
                    void remind(event, entry.delay);
                },
            })),
        });
    },

    stop() {
        if (timer !== undefined) {
            clearInterval(timer);
            timer = undefined;
        }
        removeMenu?.();
        removeMenu = null;
        modalHandle?.close();
        modalHandle = null;
    },
});
