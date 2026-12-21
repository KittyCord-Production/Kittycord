import { definePluginSettings } from "@api/Settings";
import * as Storage from "@api/Storage";
import { ChannelStore, PresenceStore, SelectedChannelStore, sql } from "@api/Stores";
import { readTheme, registerStyle, unregisterStyle } from "@api/Styles";
import { Devs } from "@utils/constants";
import { openModal } from "@utils/modal";
import { showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

import {
    evaluateSchedule,
    parseModeSpec,
    parseStored,
    serializeStored,
    triggerLabel,
    type Mode,
} from "./logic";

const KEY = "modes";
const CHECK_MS = 30_000;
const MANUAL_MS = 10 * 60 * 1000;
const STYLE_ID = "modes-theme";

let modes: Mode[] = [];
let activeId: string | null = null;
let manualUntil = 0;
let lastBest: string | null = null;
let modal: Equicord.CustomModalHandle | null = null;
let intervalId: number | undefined;
let running = false;
let checking = false;

function saveModes() {
    Storage.set(KEY, serializeStored({ modes, activeId }));
}

function loadModes() {
    const stored = parseStored(Storage.get<unknown>(KEY, null));
    modes = stored?.modes ?? [];
    activeId = stored?.activeId ?? null;
}

function applyMode(mode: Mode): boolean {
    let css: string | null = null;
    try {
        if (mode.themeFile !== null) css = readTheme(mode.themeFile);
        else if (mode.css !== null) css = mode.css;
    } catch {
        showToast?.(mode.themeFile !== null ? "Could not load that theme file." : "Could not apply that theme.", "danger");
        return false;
    }
    unregisterStyle(STYLE_ID);
    if (css !== null) registerStyle(STYLE_ID, css);
    activeId = mode.id;
    saveModes();
    return true;
}

function renderRows(): Equicord.UiNode[] {
    if (modes.length === 0) {
        return [{
            type: "text",
            text: "No modes yet. Add one in the Modes settings, with a theme file or theme CSS and a trigger.",
            color: "muted",
        }];
    }
    return modes.map((mode, index) => {
        const title = `${mode.name}${activeId === mode.id ? " (active)" : ""}${mode.isDefault ? " (default)" : ""}`;
        const details: Equicord.UiNode[] = [{ type: "text", text: title, size: 14, weight: 700 }];
        const label = triggerLabel(mode);
        if (label) details.push({ type: "text", text: label, size: 13, color: "muted" });
        return {
            type: "row",
            gap: 8,
            align: "center",
            children: [
                { type: "stack", gap: 2, flexGrow: 1, children: details },
                { type: "button", id: `modes-activate-${index}`, label: "Activate", variant: "secondary", action: `activate:${index}` },
                { type: "button", id: `modes-delete-${index}`, label: "Delete", variant: "secondary", action: `delete:${index}` },
                {
                    type: "button",
                    id: `modes-default-${index}`,
                    label: mode.isDefault ? "Default" : "Make default",
                    variant: "secondary",
                    action: `default:${index}`,
                },
            ],
        };
    });
}

function renderBody(): Equicord.UiNode {
    return {
        type: "stack",
        gap: 8,
        children: [
            { type: "text", text: "Switch your theme by time, game or open server.", size: 13, color: "muted" },
            { type: "scroll", maxHeight: 480, gap: 6, paddingY: 4, children: renderRows() },
        ],
    };
}

function redraw() {
    modal?.update({ body: renderBody() });
}

function closeModal() {
    const handle = modal;
    modal = null;
    handle?.close();
}

function deleteMode(id: string) {
    const wasActive = activeId === id;
    modes = modes.filter(mode => mode.id !== id);
    if (wasActive) {
        unregisterStyle(STYLE_ID);
        activeId = null;
    }
    if (lastBest === id) lastBest = null;
    saveModes();
    redraw();
}

function setDefault(id: string) {
    for (const mode of modes) mode.isDefault = mode.id === id;
    saveModes();
    redraw();
}

function activate(mode: Mode) {
    manualUntil = Date.now() + MANUAL_MS;
    if (applyMode(mode)) showToast?.(`Switched to ${mode.name}.`, "success");
    redraw();
}

function addMode(spec: string) {
    const parsed = parseModeSpec(spec);
    if (!parsed.ok) {
        showToast?.(parsed.error, "warning");
        return;
    }
    const trigger = parsed.mode.trigger;
    if (trigger !== null) {
        for (const mode of modes) mode.isDefault = false;
    }
    const wasEmpty = modes.length === 0;
    modes.push({
        id: `mode${Date.now()}`,
        name: parsed.mode.name,
        css: parsed.mode.css,
        themeFile: parsed.mode.themeFile,
        trigger,
        isDefault: wasEmpty && trigger === null,
    });
    saveModes();
    redraw();
    showToast?.("Mode added. Open Modes to use it.", "success");
}

function handleAction(action: string) {
    if (action === "close") {
        closeModal();
        return;
    }
    if (action === "open") {
        showModes();
        return;
    }
    const separator = action.indexOf(":");
    if (separator === -1) return;
    const kind = action.slice(0, separator);
    const index = Number(action.slice(separator + 1));
    if (!Number.isInteger(index)) return;
    const mode = modes[index];
    if (!mode) return;
    if (kind === "activate") activate(mode);
    else if (kind === "delete") deleteMode(mode.id);
    else if (kind === "default") setDefault(mode.id);
}

function renderOpenModesSetting(): Equicord.UiNode {
    return {
        type: "stack",
        gap: 4,
        children: [
            { type: "button", id: "modes-open", label: "Open Modes", variant: "secondary", action: "open" },
            { type: "text", text: "List, activate and delete your modes.", size: 12, color: "muted" },
        ],
    };
}

function showModes() {
    if (modal) return;
    let handle: Equicord.CustomModalHandle | null = null;
    handle = openModal({
        title: "Modes",
        size: "md",
        body: renderBody(),
        footer: [{ id: "modes-close", label: "Close", variant: "secondary", action: "close" }],
        onAction(action) {
            handleAction(action);
        },
        onClose() {
            if (modal === handle) modal = null;
        },
    });
    modal = handle;
}

function localNow(): string {
    const date = new Date();
    return `${String(date.getHours()).padStart(2, "0")}:${String(date.getMinutes()).padStart(2, "0")}`;
}

function runningGames(): string[] {
    const info = PresenceStore.getStatus();
    if (!info || info.status === "offline") return [];
    const activities: unknown[] = Array.isArray(info.activities) ? info.activities : [];
    const games: string[] = [];
    for (const activity of activities) {
        if (!activity || typeof activity !== "object") continue;
        const entry = activity as Record<string, unknown>;
        if (entry.type !== 0 || typeof entry.name !== "string") continue;
        const name = entry.name.trim();
        if (name && !games.includes(name)) games.push(name);
    }
    return games;
}

async function currentGuild(): Promise<string | null> {
    const channelId = SelectedChannelStore.getChannelId();
    if (typeof channelId !== "string" || !channelId) return null;
    const channel = ChannelStore.getChannel(channelId);
    const guildId = channel?.guild_id;
    if (typeof guildId === "string" && guildId && guildId !== "0") return guildId;
    try {
        const rows = await sql("SELECT k FROM channels WHERE k LIKE ? LIMIT 1", [`%:${channelId.padStart(20, "0")}`]);
        const cell = rows.rows[0]?.[0];
        if (typeof cell !== "string") return null;
        const head = (cell.split(":")[0] ?? "").trim();
        const digits = head.replace(/^0+/, "");
        if (!/^\d+$/.test(digits)) return null;
        return digits === "0" ? null : digits;
    } catch {
        return null;
    }
}

async function evaluate() {
    if (!running || !settings.store.autoSwitch) return;
    if (Date.now() < manualUntil) return;
    if (!modes.some(mode => mode.trigger !== null)) return;
    const guild = await currentGuild();
    if (!running) return;
    const decision = evaluateSchedule(modes, localNow(), guild, runningGames(), activeId, lastBest);
    if (decision === null) return;
    if (decision.target) {
        if (!applyMode(decision.target)) return;
        showToast?.(`Switched to ${decision.target.name}.`, "success");
    }
    lastBest = decision.lastBest;
}

async function check() {
    if (!running || checking) return;
    checking = true;
    try {
        await evaluate();
    } finally {
        checking = false;
    }
}

const settings = definePluginSettings({
    autoSwitch: {
        type: OptionType.BOOLEAN,
        description: "Let modes switch themselves based on their triggers.",
        default: true,
    },
    addMode: {
        type: OptionType.STRING,
        description: "Format: Name | file:theme.css | time 23:00 07:00. Use css: with theme CSS, guild: with server IDs, or game: with a game name. Leave the trigger off for a manual mode.",
        default: "",
        onChange(value) {
            if (typeof value === "string" && value.trim()) addMode(value);
        },
    },
    openModes: {
        type: OptionType.COMPONENT,
        displayName: "Open Modes",
        description: "List, activate and delete your modes.",
        render: renderOpenModesSetting,
        onAction(action) {
            if (action === "open") showModes();
        },
    },
});

definePlugin({
    name: "Modes",
    description: "Switch your theme by time of day, running game or open server, with one tap or on its own.",
    authors: [Devs.Kittycord],
    settings,

    start() {
        loadModes();
        manualUntil = 0;
        lastBest = null;
        checking = false;
        running = true;
        const active = activeId !== null ? modes.find(mode => mode.id === activeId) : undefined;
        if (active) applyMode(active);
        void check();
        intervalId = setInterval(() => {
            void check();
        }, CHECK_MS);
    },

    stop() {
        running = false;
        if (intervalId !== undefined) {
            clearInterval(intervalId);
            intervalId = undefined;
        }
        unregisterStyle(STYLE_ID);
        closeModal();
        modes = [];
        activeId = null;
        manualUntil = 0;
        lastBest = null;
        checking = false;
    },
});
