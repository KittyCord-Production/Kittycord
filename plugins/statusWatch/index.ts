import { addContextMenuItem } from "@api/ContextMenu";
import { showNotification } from "@api/Notifications";
import { definePluginSettings } from "@api/Settings";
import * as Storage from "@api/Storage";
import { UserStore } from "@api/Stores";
import { Devs } from "@utils/constants";
import { openModal } from "@utils/modal";
import { showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const STORED = "watched";
const SHOW_KEY = "show";
const QUIET_MS = 10_000;
const FLAP_MS = 30_000;

const Status = {
    Online: "online",
    Idle: "idle",
    Dnd: "dnd",
    Offline: "offline",
} as const;

type Status = typeof Status[keyof typeof Status];

const PHRASES: Record<Status, string> = {
    online: "is online",
    idle: "is idle",
    dnd: "is on do not disturb",
    offline: "is offline",
};

type Watched = {
    id: string;
    name: string | null;
};

let watched: Watched[] = [];
let statuses = new Map<string, Status>();
let lastNotice = new Map<string, number>();
let quietUntil = 0;
let removeWatch: (() => void) | null = null;
let removeUnwatch: (() => void) | null = null;
let modalHandle: Equicord.CustomModalHandle | null = null;

function isRecord(value: unknown): value is Record<string, unknown> {
    return typeof value === "object" && value !== null && !Array.isArray(value);
}

function idField(value: unknown): string | undefined {
    if (typeof value === "string" && value) return value;
    if (typeof value === "number") return String(value);
    return undefined;
}

function load(): Watched[] {
    const raw = Storage.get<Watched[]>(STORED, []);
    if (!Array.isArray(raw)) return [];
    return raw
        .filter(item => item && typeof item === "object" && item.id != null)
        .map(item => ({
            id: String(item.id),
            name: typeof item.name === "string" ? item.name : null,
        }));
}

function save() {
    Storage.set(STORED, watched);
}

function label(item: Watched): string {
    return item.name ?? item.id;
}

function isWatched(id: string): boolean {
    return watched.some(item => item.id === id);
}

function parseStatus(text: unknown): Status | undefined {
    if (text === "online") return Status.Online;
    if (text === "idle") return Status.Idle;
    if (text === "dnd") return Status.Dnd;
    if (text === "offline" || text === "invisible") return Status.Offline;
    return undefined;
}

function wanted(status: Status): boolean {
    if (status === Status.Online) return settings.store.online;
    if (status === Status.Idle) return settings.store.idle;
    if (status === Status.Offline) return settings.store.offline;
    return false;
}

function readPresence(raw: unknown) {
    if (!isRecord(raw)) return;
    const user = isRecord(raw.user) ? raw.user : undefined;
    const id = idField(user?.id) ?? idField(raw.user_id);
    const status = parseStatus(raw.status);
    if (!id || !status) return;
    const name = typeof user?.username === "string" ? user.username : undefined;
    const item = watched.find(entry => entry.id === id);
    if (!item) return;
    const learned = name !== undefined && item.name !== name;
    if (learned) item.name = name;
    const display = label(item);
    const before = statuses.get(id);
    statuses.set(id, status);
    const current = Date.now();
    const quiet = current < quietUntil;
    const previous = before ?? Status.Offline;
    const last = lastNotice.get(id);
    const fresh = previous !== status && !quiet && (last === undefined || current - last >= FLAP_MS);
    if (fresh) lastNotice.set(id, current);
    if (learned) save();
    if (fresh && wanted(status)) {
        showNotification({ title: `${display} ${PHRASES[status]}` });
    }
}

function readAll(raw: unknown) {
    if (Array.isArray(raw)) {
        for (const item of raw) readPresence(item);
        return;
    }
    if (!isRecord(raw)) return;
    if (Array.isArray(raw.presences)) {
        for (const item of raw.presences) readPresence(item);
        return;
    }
    if (raw.merged_presences !== undefined) {
        const merged = isRecord(raw.merged_presences) ? raw.merged_presences : {};
        if (Array.isArray(merged.friends)) {
            for (const item of merged.friends) readPresence(item);
        }
        if (Array.isArray(merged.guilds)) {
            for (const guild of merged.guilds) {
                if (!Array.isArray(guild)) continue;
                for (const item of guild) readPresence(item);
            }
        }
        return;
    }
    readPresence(raw);
}

function renderBody(): Equicord.UiNode {
    const rows: Equicord.UiNode[] = watched.length === 0
        ? [{ type: "text", text: "You are not watching anyone.", color: "muted" }]
        : watched.map(item => ({
            type: "row",
            gap: 8,
            align: "center",
            children: [
                {
                    type: "stack",
                    gap: 2,
                    flexGrow: 1,
                    children: [{ type: "text", text: label(item), size: 14, weight: 700 }],
                },
                {
                    type: "button",
                    id: `status-watch-stop-${item.id}`,
                    label: "Stop watching",
                    variant: "secondary",
                    action: `stop:${item.id}`,
                },
            ],
        }));
    return { type: "scroll", maxHeight: 480, gap: 6, paddingY: 4, children: rows };
}

function redraw() {
    modalHandle?.update({ body: renderBody() });
}

function watch(id: string, on: boolean) {
    watched = watched.filter(item => item.id !== id);
    if (on) {
        watched.push({ id, name: null });
    } else {
        statuses.delete(id);
        lastNotice.delete(id);
    }
    save();
    redraw();
    showToast?.(on ? "Watching their status." : "No longer watching their status.", on ? "success" : "info");
}

function showWatched() {
    const modal = openModal({
        title: "Watched people",
        size: "md",
        body: renderBody(),
        onAction(action) {
            if (!action.startsWith("stop:")) return;
            watch(action.slice(5), false);
        },
        onClose() {
            modalHandle = null;
        },
    });
    modalHandle = modal;
}

const settings = definePluginSettings({
    online: {
        type: OptionType.BOOLEAN,
        displayName: "Notify when online",
        default: true,
    },
    idle: {
        type: OptionType.BOOLEAN,
        displayName: "Notify when idle",
        default: false,
    },
    offline: {
        type: OptionType.BOOLEAN,
        displayName: "Notify when offline",
        default: true,
    },
    show: {
        type: OptionType.COMPONENT,
        displayName: "Show watched people",
        description: "Lists the people you watch.",
        render(): Equicord.UiNode {
            return {
                type: "button",
                id: "status-watch-show",
                label: "Show watched people",
                variant: "secondary",
                action: SHOW_KEY,
            };
        },
        onAction(action: string) {
            if (action === SHOW_KEY) showWatched();
        },
    },
});

definePlugin({
    name: "StatusWatch",
    description: "Notifies you when someone you watch comes online, goes idle or goes offline.",
    tags: ["Friends", "Notifications"],
    authors: [Devs.Kittycord],
    enabledByDefault: true,
    settings,

    start() {
        watched = load();
        statuses = new Map();
        lastNotice = new Map();
        quietUntil = Date.now() + QUIET_MS;
        removeWatch = addContextMenuItem("user-context", {
            id: "status-watch-watch",
            label: "Watch status",
            requires: "user",
            render: ({ userId }) => {
                const me = UserStore.getCurrentUser()?.id;
                return userId && me !== userId && !isWatched(userId) ? {} : null;
            },
            onClick(event) {
                if (event.userId) watch(event.userId, true);
            },
        });
        removeUnwatch = addContextMenuItem("user-context", {
            id: "status-watch-unwatch",
            label: "Stop watching",
            requires: "user",
            render: ({ userId }) => {
                const me = UserStore.getCurrentUser()?.id;
                return userId && me !== userId && isWatched(userId) ? {} : null;
            },
            onClick(event) {
                if (event.userId) watch(event.userId, false);
            },
        });
    },

    stop() {
        removeWatch?.();
        removeWatch = null;
        removeUnwatch?.();
        removeUnwatch = null;
        modalHandle?.close();
        modalHandle = null;
        watched = [];
        statuses.clear();
        lastNotice.clear();
    },

    gateway: {
        READY() {
            quietUntil = Date.now() + QUIET_MS;
        },
        READY_SUPPLEMENTAL(data: unknown) {
            quietUntil = Date.now() + QUIET_MS;
            readAll(data);
        },
        PRESENCES_REPLACE(data: unknown) {
            quietUntil = Date.now() + QUIET_MS;
            readAll(data);
        },
        PRESENCE_UPDATE(data: unknown) {
            readAll(data);
        },
    },
});
