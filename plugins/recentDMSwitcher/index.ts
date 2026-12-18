import * as DataStore from "@api/DataStore";
import { addKeyListener, KeyboardEvent, removeKeyListener } from "@api/Keyboard";
import { definePluginSettings } from "@api/Settings";
import { ChannelStore, RelationshipStore, SelectedChannelStore, UserStore } from "@api/Stores";
import { EquicordDevs } from "@utils/constants";
import { openChannel, showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const STORAGE_KEY = "RDMSwitch_history";
const LEGACY_STORAGE_KEY = "RecentDMSwitcher_history";

let recentDmIds: string[] = [];
let isCyclingSessionActive = false;
let cycleSnapshot: string[] = [];
let cycleIndex = -1;
let running = false;

const settings = definePluginSettings({
    visualStyle: {
        type: OptionType.SELECT,
        description: "Visual indicator style while cycling",
        options: [
            { label: "Overlay (Alt+Tab style)", value: "overlay", default: true },
            { label: "Toast (status message)", value: "toast" },
            { label: "Off", value: "off" },
        ],
    },
    overlayMode: {
        type: OptionType.SELECT,
        description: "Overlay content",
        options: [
            { label: "Row of recent", value: "row", default: true },
            { label: "Current only", value: "current" },
        ],
    },
    amountOfUsers: {
        type: OptionType.SLIDER,
        description: "Number of users to show in overlay",
        markers: [10, 20, 30, 40, 50],
        default: 20,
    },
    overlayRowLength: {
        type: OptionType.SLIDER,
        description: "Number of recent DMs to show in row",
        markers: [3, 4, 5, 6, 7],
        default: 5,
    },
    overlayShowAvatars: {
        type: OptionType.BOOLEAN,
        description: "Show avatars in overlay",
        default: true,
    },
    toastDurationMs: {
        type: OptionType.SLIDER,
        description: "Toast hide delay (ms)",
        markers: [300, 500, 600, 800, 1000, 1500, 2000],
        default: 600,
    },
    clearRdms: {
        type: OptionType.COMPONENT,
        description: "Testing utility: Clear RDMS list",
        render(): Equicord.UiNode {
            return {
                type: "button",
                id: "clear-rdms",
                label: "Clear RDMS History",
                variant: "danger",
                action: "clear",
            };
        },
        onAction(action: string) {
            if (action === "clear") {
                recentDmIds = [];
                cycleSnapshot = [];
                cycleIndex = -1;
                void DataStore.set(STORAGE_KEY, []);
                showToast?.("Cleared RDMS history", "success");
            }
        },
    },
});

function isDmChannel(ch: Record<string, any> | undefined): boolean {
    if (!ch) return false;
    if (typeof ch.type === "number") return ch.type === 1 || ch.type === 3;
    return !ch.guild_id;
}

function sanitizeIds(ids: string[]): string[] {
    const limit = Math.max(1, Number(settings.store.amountOfUsers) || 20);
    const seen = new Set<string>();
    const out: string[] = [];
    for (const id of ids) {
        if (!id || seen.has(id)) continue;
        seen.add(id);
        out.push(id);
        if (out.length >= limit) break;
    }
    return out;
}

function touchDm(channelId: string): void {
    const ch = ChannelStore.getChannel(channelId);
    if (!isDmChannel(ch)) return;
    recentDmIds = sanitizeIds([channelId, ...recentDmIds.filter(id => id !== channelId)]);
    void DataStore.set(STORAGE_KEY, recentDmIds);
}

function beginCycleSession() {
    if (isCyclingSessionActive) return;
    isCyclingSessionActive = true;

    const currentId = SelectedChannelStore.getChannelId();
    cycleSnapshot = sanitizeIds([
        ...(currentId && isDmChannel(ChannelStore.getChannel(currentId)) ? [currentId] : []),
        ...recentDmIds,
    ]).filter(id => isDmChannel(ChannelStore.getChannel(id)));

    cycleIndex = 0;
}

function stepCycle(direction: 1 | -1) {
    if (!isCyclingSessionActive || cycleSnapshot.length === 0) return;
    const total = cycleSnapshot.length;
    if (total <= 1) return;

    cycleIndex = (cycleIndex + direction + total) % total;
    const targetId = cycleSnapshot[cycleIndex];
    if (!targetId || !ChannelStore.getChannel(targetId)) return;

    if (settings.store.visualStyle === "toast") showCycleToast();
}

function endCycleSession() {
    if (!isCyclingSessionActive) return;
    isCyclingSessionActive = false;

    if (cycleIndex >= 0 && cycleIndex < cycleSnapshot.length) {
        const selected = cycleSnapshot[cycleIndex];
        if (selected) {
            openChannel?.(selected);
            touchDm(selected);
        }
    }

    cycleSnapshot = [];
    cycleIndex = -1;
}

function onKeyDown(e: KeyboardEvent) {
    if (!e.ctrlKey) return;

    if (e.key === "Tab") {
        e.preventDefault();
        if (!isCyclingSessionActive) beginCycleSession();
        stepCycle(e.shiftKey ? -1 : 1);
    }
}

function onKeyUp(e: KeyboardEvent) {
    if (e.key === "Control" && !e.ctrlKey) endCycleSession();
}

function getDisplayName(id: string): string {
    const ch = ChannelStore.getChannel(id);
    if (!ch) return "Unknown";

    if (ch.type === 1) {
        const recipient = ch.recipients?.[0] ?? ch.recipient_ids?.[0];
        const uid = typeof recipient === "string" ? recipient : recipient?.id;
        const user = uid ? UserStore.getUser(uid) : undefined;
        const friendNick = uid ? RelationshipStore.getRelationship(uid)?.nickname : null;
        return friendNick ?? user?.global_name ?? user?.username ?? "DM";
    }

    if (ch.type === 3) return ch.name ?? "Group DM";

    return ch.name ?? "Channel";
}

function showCycleToast() {
    const id = cycleSnapshot[cycleIndex];
    if (!id) return;
    showToast?.(`Switching to: ${getDisplayName(id)}`);
}

definePlugin({
    name: "RecentDMSwitcher",
    description: "Ctrl+Tab between most recently used DMs (Ctrl+Shift+Tab reverse)",
    tags: ["Chat", "Utility"],
    authors: [EquicordDevs.mmeta],
    settings,

    async start() {
        running = true;
        addKeyListener("keydown", onKeyDown);
        addKeyListener("keyup", onKeyUp);
        const saved = (await DataStore.get<string[]>(STORAGE_KEY)) ?? (await DataStore.get<string[]>(LEGACY_STORAGE_KEY));
        if (!running) return;
        if (Array.isArray(saved)) {
            const cleaned = saved.filter((x): x is string => typeof x === "string");
            recentDmIds = sanitizeIds([...recentDmIds, ...cleaned]);
        }

        const current = SelectedChannelStore.getChannelId();
        if (current) touchDm(current);
    },

    stop() {
        removeKeyListener("keydown", onKeyDown);
        removeKeyListener("keyup", onKeyUp);
        running = false;
        recentDmIds = [];
        isCyclingSessionActive = false;
        cycleSnapshot = [];
        cycleIndex = -1;
    },

    onBeforeMessageSend(channelId: string) {
        if (channelId) touchDm(channelId);
    },

    gateway: {
        MESSAGE_CREATE(data: Record<string, any>) {
            if (typeof data?.channel_id === "string" && !data.guild_id) {
                touchDm(data.channel_id);
            }
        },
        CHANNEL_DELETE(data: Record<string, any>) {
            const id = typeof data?.id === "string" ? data.id : "";
            if (!id) return;
            const next = recentDmIds.filter(x => x !== id);
            if (next.length !== recentDmIds.length) {
                recentDmIds = next;
                if (cycleIndex >= recentDmIds.length) cycleIndex = -1;
                void DataStore.set(STORAGE_KEY, recentDmIds);
            }
        },
    },
});
