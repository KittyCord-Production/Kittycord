import { findGroupChildrenByChildId, NavContextMenuPatchCallback } from "@api/ContextMenu";
import * as DataStore from "@api/DataStore";
import { addKeyListener, KeyboardEvent, removeKeyListener } from "@api/Keyboard";
import { definePluginSettings } from "@api/Settings";
import { ChannelStore, SelectedChannelStore, UserStore } from "@api/Stores";
import { Devs, EquicordDevs } from "@utils/constants";
import { log } from "@utils/Logger";
import { openExternal, showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const PERSISTED_TABS_KEY = "ChannelTabs_openChannels_v2";
const LEGACY_TABS_KEY = "ChannelTabs_openTabs";
const PRESET_TABS_KEY = "ChannelTabs_presetTabs_v1";
const LEGACY_BOOKMARKS_KEY = "ChannelTabs_bookmarks";
const UNREAD_FALLBACKS_KEY = "ChannelTabs_unreadFallbacks_v1";

const DEFAULT_KEYBINDS = {
    closeTabKeybind: "CTRL+W",
    newTabKeybind: "CTRL+T",
    cycleTabForwardKeybind: "CTRL+TAB",
    cycleTabBackwardKeybind: "CTRL+SHIFT+TAB",
} as const;

const SPECIAL_PAGES: Record<string, { name: string; route: string; }> = {
    "__quests__": { name: "Quests", route: "/quest-home" },
    "__message-requests__": { name: "Message Requests", route: "/message-requests" },
    "__friends__": { name: "Friends", route: "/channels/@me" },
    "__shop__": { name: "Shop", route: "/shop" },
    "__library__": { name: "Library", route: "/library" },
    "__discovery__": { name: "Discovery", route: "/discovery" },
    "__nitro__": { name: "Nitro", route: "/store" },
    "__icymi__": { name: "ICYMI", route: "/icymi" },
    "__activity__": { name: "Activity", route: "/channels/@me/activity" },
};

interface TabEntry {
    id: number;
    channelId: string;
    guildId: string | null;
    name: string;
    compact: boolean;
    messageId?: string;
}

interface BookmarkEntry {
    channelId: string;
    guildId: string | null;
    name: string;
}

interface BookmarkFolderEntry {
    name: string;
    iconColor: string;
    iconName?: string;
    bookmarks: BookmarkEntry[];
}

type BookmarkItem = BookmarkEntry | BookmarkFolderEntry;

interface PersistedAccountTabs {
    openTabs: TabEntry[];
    openTabIndex: number;
}

interface ChannelUnreadState {
    channelId: string;
    hasUnread: boolean;
    mentionCount: number;
    unreadCount: number;
}

const ANIMATION_KEYS = [
    { key: "animationHover", label: "Tab Hover Effects (lift + scale)" },
    { key: "animationSelection", label: "Selected Tab Lift Animation" },
    { key: "animationDragDrop", label: "Tab Drag & Drop (ghost + reorder)" },
    { key: "animationEnterExit", label: "Tab Enter/Exit Slides (creation + closing)" },
    { key: "animationIconPop", label: "Icon Pop on Selection (icon scale-up)" },
    { key: "animationCloseRotation", label: "Close Button Rotation" },
    { key: "animationPlusPulse", label: "Plus Button Pulse" },
    { key: "animationMentionGlow", label: "Mention Badge Glow" },
    { key: "animationCompactExpand", label: "Compact Mode Expansion" },
    { key: "animationSelectedBorder", label: "Selected Tab Accent Border" },
    { key: "animationSelectedBackground", label: "Selected Tab Background Color" },
    { key: "animationTabShadows", label: "Tab Shadow Effects" },
    { key: "animationTabPositioning", label: "Tab Repositioning (smooth position changes)" },
    { key: "animationResizeHandle", label: "Resize Handle Fade" },
    { key: "animationQuestsActive", label: "Active Quests Gradient" },
] as const;

let highestTabId = 1;
let openTabs: TabEntry[] = [];
let openTabHistory: number[] = [];
let selectedTabId: number | undefined;
let presetTabsByAccount: Record<string, TabEntry[]> = {};
let unreadStates = new Map<string, ChannelUnreadState>();
let unreadFallbacks: Record<string, Record<string, number>> = {};
let expandedFolders = new Set<number>();
let keybindError: string | null = null;
let isViewingViaBookmark = false;
let runId = 0;


function isBookmarkFolder(item: BookmarkItem): item is BookmarkFolderEntry {
    return item != null && typeof item === "object" && "bookmarks" in item && Array.isArray((item as BookmarkFolderEntry).bookmarks);
}

function accountKey(): string {
    return String(UserStore.getCurrentUser()?.id ?? "default");
}

function resolveChannelName(channelId: string): string {
    if (SPECIAL_PAGES[channelId]) return SPECIAL_PAGES[channelId].name;
    const ch = ChannelStore.getChannel(channelId);
    if (ch?.name) return String(ch.name);
    if (Array.isArray(ch?.recipients) && ch.recipients.length > 0) {
        const first = ch.recipients[0];
        const uid = typeof first === "string" ? first : first?.id;
        const user = uid ? UserStore.getUser(uid) : undefined;
        return user?.global_name || user?.username || first?.global_name || first?.username || channelId;
    }
    return channelId;
}

function resolveDmChannelForUser(userId: string): string | undefined {
    for (const ch of ChannelStore.getChannels()) {
        if (ch?.type === 1 && Array.isArray(ch.recipients)) {
            const matches = ch.recipients.some((r: any) => String(typeof r === "string" ? r : r?.id ?? "") === userId);
            if (matches && typeof ch.id === "string") return ch.id;
        }
    }
    return undefined;
}

function getSelectedTab(): TabEntry | undefined {
    if (selectedTabId === undefined) return undefined;
    return openTabs.find(t => t.id === selectedTabId);
}

function getBookmarks(): BookmarkItem[] {
    const all = settings.store.bookmarks;
    const list = all && typeof all === "object" ? all[accountKey()] : undefined;
    return Array.isArray(list) ? list : [];
}

function getNotificationBadge(channelIds: string[]): { text: string | null; hasMention: boolean; } {
    let mentionCount = 0;
    let unreadCount = 0;
    let fallbackCount = 0;
    const fallbackMap = unreadFallbacks[accountKey()] ?? {};
    const useFallback = Boolean(settings.store.persistUnreadCountFallback);

    for (const cid of channelIds) {
        const state = unreadStates.get(cid);
        if (!state) continue;
        mentionCount += state.mentionCount;
        unreadCount += state.unreadCount;
        if (state.unreadCount === 0 && useFallback && state.hasUnread) {
            fallbackCount += Math.max(fallbackMap[cid] ?? 0, 1);
        }
    }

    if (mentionCount > 0) return { text: `@${mentionCount}`, hasMention: true };
    const total = unreadCount + fallbackCount;
    if (total === 0) return { text: null, hasMention: false };
    return { text: fallbackCount > 0 ? `${total}+` : String(total), hasMention: false };
}

function persistUnreadFallbacks(): void {
    if (!settings.store.persistUnreadCountFallback) return;
    const key = accountKey();
    const next: Record<string, number> = { ...(unreadFallbacks[key] ?? {}) };
    let changed = false;
    for (const [cid, state] of unreadStates) {
        if (state.unreadCount > 0 && next[cid] !== state.unreadCount) {
            next[cid] = state.unreadCount;
            changed = true;
        } else if (!state.hasUnread && cid in next) {
            delete next[cid];
            changed = true;
        }
    }
    if (!changed) return;
    unreadFallbacks[key] = next;
    void DataStore.set(UNREAD_FALLBACKS_KEY, unreadFallbacks).catch(() => {});
}

function selectTabById(id: number): void {
    const tab = openTabs.find(t => t.id === id);
    if (!tab) return;
    isViewingViaBookmark = false;
    selectedTabId = id;
    openTabHistory.push(id);
    if (openTabHistory.length > 100) openTabHistory = openTabHistory.slice(-100);
}

function persistTabs(): void {
    const key = accountKey();
    const snapshot: PersistedAccountTabs = {
        openTabs: openTabs.map(tab => ({ ...tab })),
        openTabIndex: Math.max(0, openTabs.findIndex(t => t.id === selectedTabId)),
    };
    void DataStore.update<Record<string, PersistedAccountTabs>>(PERSISTED_TABS_KEY, old => ({
        ...(old ?? {}),
        [key]: snapshot,
    })).catch(error => log.warn("Could not save channel tabs", error));
}

function savePresetTabs(): void {
    const key = accountKey();
    const snapshot = openTabs.map(tab => ({ ...tab }));
    presetTabsByAccount = { ...presetTabsByAccount, [key]: snapshot };
    void DataStore.set(PRESET_TABS_KEY, presetTabsByAccount).catch(error => {
        log.warn("Could not save preset tabs", error);
    });
    showToast?.(`Saved ${snapshot.length} startup preset tab(s).`, "success");
}

function openChannelTab(
    cid: string,
    opts?: {
        switchToTab?: boolean;
        messageId?: string;
        bypassOneTabPerServer?: boolean;
        compact?: boolean;
        save?: boolean;
    },
): { entry: TabEntry; added: boolean; } {
    const ch = ChannelStore.getChannel(cid);
    const guildId = ch?.guild_id ? String(ch.guild_id) : null;
    const name = resolveChannelName(cid);
    const save = opts?.save !== false;
    const compact = opts?.compact ?? Boolean(settings.store.openNewTabsInCompactMode);

    if (!opts?.bypassOneTabPerServer && settings.store.oneTabPerServer && guildId && guildId !== "@me") {
        const existingServerTab = openTabs.find(t => t.guildId === guildId);
        if (existingServerTab) {
            existingServerTab.channelId = cid;
            existingServerTab.name = name;
            existingServerTab.messageId = opts?.messageId;
            existingServerTab.compact = compact;
            if (opts?.switchToTab) selectTabById(existingServerTab.id);
            if (save) persistTabs();
            return { entry: existingServerTab, added: false };
        }
    }

    const existing = openTabs.find(t => t.channelId === cid && (t.guildId || "@me") === (guildId || "@me"));
    if (existing && !opts?.bypassOneTabPerServer) {
        if (opts?.switchToTab) selectTabById(existing.id);
        return { entry: existing, added: false };
    }

    const max = Number(settings.store.maxOpenTabs ?? 0);
    if (max > 0 && openTabs.length >= max) {
        const current = getSelectedTab() ?? openTabs[openTabs.length - 1];
        if (current) {
            current.channelId = cid;
            current.guildId = guildId;
            current.name = name;
            current.messageId = opts?.messageId;
            current.compact = compact;
            if (opts?.switchToTab) selectTabById(current.id);
            if (save) persistTabs();
            return { entry: current, added: false };
        }
    }

    const entry: TabEntry = {
        id: highestTabId++,
        channelId: cid,
        guildId,
        name,
        compact,
        messageId: opts?.messageId,
    };
    openTabs.push(entry);
    if (opts?.switchToTab || selectedTabId === undefined) {
        selectTabById(entry.id);
    }
    if (save) persistTabs();
    return { entry, added: true };
}

function visitTab(tab: TabEntry | BookmarkEntry, updateSelection = true, isBookmark = false): void {
    if (!openExternal) {
        showToast?.("Opening a Discord link is unavailable on this build.", "warning");
        return;
    }

    const special = SPECIAL_PAGES[tab.channelId];
    if (special) {
        openExternal(`discord://-${special.route}`);
    } else {
        const msgSuffix = "messageId" in tab && tab.messageId ? `/${tab.messageId}` : "";
        openExternal(`discord://-/channels/${tab.guildId ?? "@me"}/${tab.channelId}${msgSuffix}`);
        if ("messageId" in tab && tab.messageId) delete tab.messageId;
    }

    if (isBookmark && settings.store.bookmarksIndependentFromTabs) {
        isViewingViaBookmark = true;
    } else if (updateSelection && "id" in tab) {
        selectTabById(tab.id);
    }
}

function closeTabById(id: number): boolean {
    const idx = openTabs.findIndex(t => t.id === id);
    if (idx === -1) return false;
    openTabs.splice(idx, 1);

    if (selectedTabId === id) {
        let nextId: number | undefined;
        while (openTabHistory.length > 0) {
            const candidate = openTabHistory.pop();
            if (candidate !== undefined && candidate !== id && openTabs.some(t => t.id === candidate)) {
                nextId = candidate;
                break;
            }
        }
        if (nextId === undefined && openTabs.length > 0) {
            const fallbackIndex = idx < openTabs.length ? idx : 0;
            nextId = openTabs[fallbackIndex]?.id;
        }
        selectedTabId = nextId;
    }
    persistTabs();
    return true;
}

function formatTabLabel(tab: TabEntry, index: number): string {
    const badge = getNotificationBadge([tab.channelId]);
    const base = tab.compact ? tab.name.slice(0, 12) : tab.name;
    const withBadge = badge.text ? `${base} [${badge.text}]` : base;
    if (!settings.store.showTabNumbers) return withBadge;
    return settings.store.tabNumberPosition === "right"
        ? `${withBadge} (${index + 1})`
        : `${index + 1}. ${withBadge}`;
}

const settings = definePluginSettings({
    onStartup: {
        type: OptionType.SELECT,
        description: "On startup",
        options: [
            { label: "Do nothing (open on the friends tab)", value: "nothing", default: true },
            { label: "Remember tabs from last session", value: "remember" },
            { label: "Open on a specific set of tabs", value: "preset" },
        ],
    },
    tabSet: {
        type: OptionType.COMPONENT,
        description: "Channel tabs preview",
        render: () => renderTabSetPreview(),
        onAction(action, value) {
            handleTabAction(action, value);
        },
    },
    bookmarks: {
        type: OptionType.CUSTOM,
        description: "Saved bookmarks per account",
        default: {} as Record<string, BookmarkItem[]>,
        hidden: true,
    },
    showStatusIndicators: { description: "Show status indicators for DM's", type: OptionType.BOOLEAN, default: true },
    showBookmarkBar: { description: "", type: OptionType.BOOLEAN, default: true },
    bookmarkNotificationDot: { description: "Show notification dot for bookmarks", type: OptionType.BOOLEAN, default: true },
    persistUnreadCountFallback: { description: "Persist unread badge fallbacks across reloads for tabs and bookmarks", type: OptionType.BOOLEAN, default: true, restartNeeded: false },
    widerTabsAndBookmarks: { description: "Extend the length of tabs and bookmarks for larger monitors", type: OptionType.BOOLEAN, default: false, restartNeeded: false },
    tabWidthScale: { type: OptionType.NUMBER, description: "Tab width scale (percentage) - adjustable by dragging tab edges", default: 100, hidden: true, restartNeeded: false },
    tabHeightScale: { type: OptionType.NUMBER, description: "Tab height scale (percentage).", default: 100, restartNeeded: false },
    renderAllTabs: { type: OptionType.BOOLEAN, description: "Keep all tabs cached in memory for faster switching (caches scroll position and state)", default: false, restartNeeded: false },
    switchToExistingTab: { type: OptionType.BOOLEAN, description: "Switch to tab if it already exists for the channel you're navigating to", default: false, restartNeeded: false },
    createNewTabIfNotExists: { type: OptionType.BOOLEAN, description: "Create a new tab if one doesn't exist for the channel you're navigating to", default: false, restartNeeded: false },
    enableRapidNavigation: { type: OptionType.BOOLEAN, description: "Enable rapid navigation behavior - quickly navigating between channels will replace the current tab instead of creating new ones", default: false, restartNeeded: false },
    rapidNavigationThreshold: { type: OptionType.SLIDER, description: "Time window (in seconds) for rapid navigation. Within this time, new channels replace the current tab instead of creating new ones.", markers: [1, 2, 3, 5, 10, 20, 30, 40, 50, 60], default: 3, stickToMarkers: false },
    tabBarPosition: {
        type: OptionType.SELECT,
        description: "Where to show the tab bar.",
        options: [
            { label: "Top", value: "top", default: true },
            { label: "Bottom", value: "bottom" },
        ],
        restartNeeded: true,
    },
    enableNumberKeySwitching: { type: OptionType.BOOLEAN, description: "Enable number keys (1-9) to switch tabs", default: true, restartNeeded: false },
    numberKeySwitchCount: { type: OptionType.SLIDER, description: "Number of tabs accessible via number keys (1-9)", markers: [1, 2, 3, 4, 5, 6, 7, 8, 9], default: 3 },
    enableCloseTabShortcut: { type: OptionType.BOOLEAN, description: "Enable close tab keyboard shortcut", default: true, restartNeeded: false },
    enableNewTabShortcut: { type: OptionType.BOOLEAN, description: "Enable new tab keyboard shortcut", default: true, restartNeeded: false },
    enableTabCycleShortcut: { type: OptionType.BOOLEAN, description: "Enable tab cycling keyboard shortcut", default: true, restartNeeded: false },
    keybindsSection: {
        type: OptionType.COMPONENT,
        description: "Keybind settings",
        render: () => renderKeybindSettings(),
        onAction(action, value) {
            handleKeybindAction(action, value);
        },
    },
    closeTabKeybind: { type: OptionType.STRING, description: "Keyboard shortcut to close the current tab", default: "CTRL+W", hidden: true },
    newTabKeybind: { type: OptionType.STRING, description: "Keyboard shortcut to open a new tab", default: "CTRL+T", hidden: true },
    cycleTabForwardKeybind: { type: OptionType.STRING, description: "Keyboard shortcut to cycle to the next tab", default: "CTRL+TAB", hidden: true },
    cycleTabBackwardKeybind: { type: OptionType.STRING, description: "Keyboard shortcut to cycle to the previous tab", default: "CTRL+SHIFT+TAB", hidden: true },
    showTabNumbers: { type: OptionType.BOOLEAN, description: "Show numbered badges on tabs to indicate keyboard shortcuts", default: false, restartNeeded: false },
    tabNumberPosition: {
        type: OptionType.SELECT,
        description: "Where to display the numbered badge on tabs",
        options: [
            { label: "Left side (before icon)", value: "left", default: true },
            { label: "Right side (after content)", value: "right" },
        ],
        restartNeeded: false,
    },
    animations: {
        type: OptionType.COMPONENT,
        description: "Animation settings",
        render(): Equicord.UiNode {
            return {
                type: "card",
                gap: 6,
                padding: 8,
                bordered: true,
                children: [
                    { type: "heading", title: "Animation Controls", description: "Enable or disable specific animations for channel tabs. Each option can be toggled independently." },
                    ...ANIMATION_KEYS.map(({ key, label }) => ({
                        type: "switch" as const,
                        id: `anim-${key}`,
                        label,
                        value: Boolean(settings.store[key]),
                        action: `anim:${key}`,
                    })),
                ],
            };
        },
        onAction(action, value) {
            if (!action.startsWith("anim:")) return;
            const key = action.slice(5) as (typeof ANIMATION_KEYS)[number]["key"];
            if (ANIMATION_KEYS.some(item => item.key === key)) {
                settings.store[key] = value === "true" || value === "1" ? true : value === "false" || value === "0" ? false : !settings.store[key];
            }
        },
    },
    animationHover: { type: OptionType.BOOLEAN, description: "Enable hover lift and scale effects", default: true, hidden: true },
    animationSelection: { type: OptionType.BOOLEAN, description: "Enable selection animations (border glow, lift)", default: true, hidden: true },
    animationDragDrop: { type: OptionType.BOOLEAN, description: "Enable drag and drop ghost effects", default: true, hidden: true },
    animationEnterExit: { type: OptionType.BOOLEAN, description: "Enable tab creation/closing slide animations", default: true, hidden: true },
    animationIconPop: { type: OptionType.BOOLEAN, description: "Enable icon scale-up animation on selection", default: true, hidden: true },
    animationCloseRotation: { type: OptionType.BOOLEAN, description: "Enable rotation animation for close buttons", default: true, hidden: true },
    animationPlusPulse: { type: OptionType.BOOLEAN, description: "Enable pulse animation for plus button", default: true, hidden: true },
    animationMentionGlow: { type: OptionType.BOOLEAN, description: "Enable pulsing red glow for mentions", default: true, hidden: true },
    animationCompactExpand: { type: OptionType.BOOLEAN, description: "Enable smooth expansion for compact tabs", default: true, hidden: true },
    animationSelectedBorder: { type: OptionType.BOOLEAN, description: "Enable border and glow styling for selected tabs", default: true, hidden: true },
    animationSelectedBackground: { type: OptionType.BOOLEAN, description: "Enable background color change for selected tabs", default: true, hidden: true },
    animationTabShadows: { type: OptionType.BOOLEAN, description: "Enable shadow effects on tabs", default: true, hidden: true },
    animationTabPositioning: { type: OptionType.BOOLEAN, description: "Enable smooth transitions when tabs move positions", default: true, hidden: true },
    animationResizeHandle: { type: OptionType.BOOLEAN, description: "Enable fade animation for resize handle", default: true, hidden: true },
    animationQuestsActive: { type: OptionType.BOOLEAN, description: "Enable gradient animations on Quests tab when quests are actively running", default: true, hidden: true },
    compactAutoExpandSelected: { type: OptionType.BOOLEAN, description: "Automatically expand compact tabs when selected to show the full channel name", default: true, restartNeeded: false },
    compactAutoExpandOnHover: { type: OptionType.BOOLEAN, description: "Automatically expand compact tabs on hover to show the full channel name", default: true, restartNeeded: false },
    openInNewTabAutoSwitch: { type: OptionType.BOOLEAN, description: "Automatically switch to new tabs opened from 'Open in New Tab' context menu", default: true, restartNeeded: false },
    bookmarksIndependentFromTabs: { type: OptionType.BOOLEAN, description: "Bookmarks navigate independently without affecting the active tabs bar", default: true, restartNeeded: false },
    showResizeHandle: { type: OptionType.BOOLEAN, description: "Show resize handle when hovering over tabs to adjust tab width", default: true, restartNeeded: false },
    openNewTabsInCompactMode: { type: OptionType.BOOLEAN, description: "Open all newly created tabs in compact mode by default", default: false, restartNeeded: false },
    newTabButtonBehavior: { type: OptionType.BOOLEAN, description: "New tab (+) button follows tabs instead of staying pinned to the right", default: true, restartNeeded: false },
    oneTabPerServer: { type: OptionType.BOOLEAN, description: "Limit to one tab per server, so opening a new channel in that server will use the existing tab.", default: false, restartNeeded: false },
    maxOpenTabs: { type: OptionType.SLIDER, description: "Maximum number of open tabs (0 = unlimited)", markers: [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20], default: 0, restartNeeded: false },
});

function renderKeybindSettings(): Equicord.UiNode {
    const entries: Array<{
        key: keyof typeof DEFAULT_KEYBINDS;
        id: string;
        label: string;
        description: string;
        enabled: boolean;
    }> = [
        {
            key: "closeTabKeybind",
            id: "close",
            label: "Close Tab",
            description: "Close the currently active tab",
            enabled: Boolean(settings.store.enableCloseTabShortcut),
        },
        {
            key: "newTabKeybind",
            id: "new",
            label: "New Tab",
            description: "Open a new tab with the current channel",
            enabled: Boolean(settings.store.enableNewTabShortcut),
        },
        {
            key: "cycleTabForwardKeybind",
            id: "next",
            label: "Cycle Tabs Forward",
            description: "Switch to the next tab (wraps around to first)",
            enabled: Boolean(settings.store.enableTabCycleShortcut),
        },
        {
            key: "cycleTabBackwardKeybind",
            id: "prev",
            label: "Cycle Tabs Backward",
            description: "Switch to the previous tab (wraps around to last)",
            enabled: Boolean(settings.store.enableTabCycleShortcut),
        },
    ];

    const children: Equicord.UiNode[] = [
        {
            type: "heading",
            title: "Keyboard Shortcuts",
            description: "Configure key combinations (CTRL, SHIFT, ALT supported).",
        },
    ];

    if (keybindError) {
        children.push({ type: "notice", color: "danger", text: keybindError });
    }

    for (const item of entries) {
        children.push({
            type: "text",
            text: item.enabled ? `${item.label} — ${item.description}` : `${item.label} (This shortcut is currently disabled)`,
            size: 12,
            weight: 600,
            color: item.enabled ? "text" : "danger",
        });
        children.push({
            type: "row",
            gap: 6,
            children: [
                {
                    type: "input",
                    id: `kb-${item.id}`,
                    value: String(settings.store[item.key]),
                    placeholder: DEFAULT_KEYBINDS[item.key],
                    action: `kb:${item.id}`,
                },
                {
                    type: "button",
                    id: `kb-reset-${item.id}`,
                    label: "Reset",
                    icon: "icons/Refresh.svg",
                    variant: "secondary",
                    size: "small",
                    disabled: !item.enabled,
                    action: `kb-reset:${item.id}`,
                },
            ],
        });
    }

    children.push({
        type: "button",
        id: "kb-reset-all",
        label: "Reset All to Defaults",
        icon: "icons/Refresh.svg",
        variant: "danger",
        size: "small",
        action: "kb-reset-all",
    });

    return { type: "card", gap: 6, padding: 8, bordered: true, children };
}

function handleKeybindAction(action: string, value?: string): void {
    const map: Record<string, keyof typeof DEFAULT_KEYBINDS> = {
        close: "closeTabKeybind",
        new: "newTabKeybind",
        next: "cycleTabForwardKeybind",
        prev: "cycleTabBackwardKeybind",
    };

    if (action === "kb-reset-all") {
        settings.store.closeTabKeybind = DEFAULT_KEYBINDS.closeTabKeybind;
        settings.store.newTabKeybind = DEFAULT_KEYBINDS.newTabKeybind;
        settings.store.cycleTabForwardKeybind = DEFAULT_KEYBINDS.cycleTabForwardKeybind;
        settings.store.cycleTabBackwardKeybind = DEFAULT_KEYBINDS.cycleTabBackwardKeybind;
        keybindError = null;
        return;
    }

    if (action.startsWith("kb-reset:")) {
        const settingKey = map[action.slice(9)];
        if (settingKey) {
            settings.store[settingKey] = DEFAULT_KEYBINDS[settingKey];
            keybindError = null;
        }
        return;
    }

    if (action.startsWith("kb:")) {
        const settingKey = map[action.slice(3)];
        const cleaned = (value ?? "").trim().toUpperCase();
        if (!settingKey || !cleaned) return;

        const allKeybinds: Record<keyof typeof DEFAULT_KEYBINDS, string> = {
            closeTabKeybind: settings.store.closeTabKeybind,
            newTabKeybind: settings.store.newTabKeybind,
            cycleTabForwardKeybind: settings.store.cycleTabForwardKeybind,
            cycleTabBackwardKeybind: settings.store.cycleTabBackwardKeybind,
        };
        const conflict = Object.entries(allKeybinds).find(([k, v]) => k !== settingKey && v === cleaned);
        if (conflict) {
            keybindError = `This keybind is already used by: ${conflict[0]}`;
            showToast?.(keybindError, "warning");
            return;
        }

        settings.store[settingKey] = cleaned;
        keybindError = null;
    }
}

function renderTabSetPreview(): Equicord.UiNode {
    const presets = presetTabsByAccount[accountKey()] ?? [];
    const presetRow: Equicord.UiNode[] = presets.length
        ? presets.map((tab, i) => ({
            type: "button" as const,
            id: `preset-${i}-${tab.channelId}`,
            label: `#${tab.name}`,
            variant: "secondary" as const,
            size: "small" as const,
            action: `visit:${tab.id}`,
        }))
        : [{ type: "text", text: "No startup preset tabs saved.", color: "muted", size: 12 }];

    return {
        type: "card",
        gap: 6,
        padding: 8,
        bordered: true,
        children: [
            { type: "heading", title: "Startup tabs", description: "Used when On Startup is set to Open on a specific set of tabs." },
            { type: "row", gap: 4, wrap: true, children: presetRow },
            {
                type: "row",
                gap: 6,
                wrap: true,
                children: [
                    {
                        type: "button",
                        id: "save-preset-tabs",
                        label: "Set to currently open tabs",
                        icon: "icons/Bookmark.svg",
                        variant: "primary",
                        size: "small",
                        action: "save-preset",
                    },
                ],
            },
            { type: "divider" },
            tabBarNode(),
        ],
    };
}

function renderBookmarkRow(): Equicord.UiNode | null {
    if (!settings.store.showBookmarkBar) return null;
    const bookmarks = getBookmarks();
    const showDots = Boolean(settings.store.bookmarkNotificationDot);
    const items: Equicord.UiNode[] = [];

    bookmarks.forEach((item, index) => {
        if (!isBookmarkFolder(item)) {
            const badge = showDots ? getNotificationBadge([item.channelId]) : { text: null, hasMention: false };
            items.push({
                type: "button",
                id: `bm-${index}-${item.channelId}`,
                icon: "icons/Star.svg",
                label: badge.text ? `${item.name} [${badge.text}]` : item.name,
                color: badge.hasMention ? "danger" : "default",
                action: `visitbm:${item.channelId}`,
                variant: "secondary",
                size: "small",
            });
            return;
        }

        const isOpen = expandedFolders.has(index);
        const folderBadge = showDots
            ? getNotificationBadge(item.bookmarks.map(b => b.channelId))
            : { text: null, hasMention: false };

        items.push({
            type: "button",
            id: `bm-folder-${index}`,
            icon: "icons/Folder.svg",
            label: `${isOpen ? "▾ " : "▸ "}${item.name}${folderBadge.text ? ` [${folderBadge.text}]` : ""}`,
            color: folderBadge.hasMention ? "danger" : "brand",
            active: isOpen,
            action: `togglefolder:${index}`,
            variant: isOpen ? "primary" : "secondary",
            size: "small",
        });

        if (isOpen) {
            item.bookmarks.forEach((child, childIdx) => {
                const badge = showDots ? getNotificationBadge([child.channelId]) : { text: null, hasMention: false };
                items.push({
                    type: "button",
                    id: `bm-folder-${index}-${childIdx}-${child.channelId}`,
                    icon: "icons/Star.svg",
                    label: badge.text ? `${child.name} [${badge.text}]` : child.name,
                    color: badge.hasMention ? "danger" : "default",
                    action: `visitbm:${child.channelId}`,
                    variant: "secondary",
                    size: "small",
                });
            });
        }
    });

    if (items.length === 0) return null;
    return { type: "row", gap: 4, wrap: true, children: items };
}

function tabBarNode(): Equicord.UiNode {
    const selected = getSelectedTab();
    const tabButtons: Equicord.UiNode[] = openTabs.length
        ? openTabs.map((tab, index) => {
            const isSelected = !isViewingViaBookmark && tab.id === selectedTabId;
            const badge = getNotificationBadge([tab.channelId]);
            return {
                type: "button",
                id: `tab-${tab.id}`,
                label: formatTabLabel(tab, index),
                action: `visit:${tab.id}`,
                color: badge.hasMention ? "danger" : "default",
                variant: isSelected ? "primary" : "secondary",
                size: "small",
            };
        })
        : [{ type: "text", text: "No open channel tabs.", color: "muted", size: 12 }];

    if (selected) {
        tabButtons.push(
            { type: "button", id: "close-tab", label: "Close Selected Tab", icon: "icons/XSmall.svg", action: "close", variant: "danger_secondary", size: "small" },
        );
    }

    const rows: Equicord.UiNode[] = [{ type: "row", gap: 4, wrap: true, children: tabButtons }];
    const bookmarkRow = renderBookmarkRow();
    if (bookmarkRow) rows.push(bookmarkRow);

    return rows.length === 1 ? rows[0] : { type: "stack", gap: 4, children: rows };
}

function findBookmarkByChannelId(channelId: string): BookmarkEntry | undefined {
    for (const item of getBookmarks()) {
        if (!isBookmarkFolder(item)) {
            if (item.channelId === channelId) return item;
        } else {
            const match = item.bookmarks.find(b => b.channelId === channelId);
            if (match) return match;
        }
    }
    return undefined;
}

function handleTabAction(action: string, valueOrChannelId?: string): void {
    if (action === "save-preset") {
        savePresetTabs();
        return;
    } else if (action === "close" && selectedTabId !== undefined) {
        closeTabById(selectedTabId);
        return;
    } else if (action.startsWith("togglefolder:")) {
        const idx = Number(action.slice(13));
        if (Number.isInteger(idx) && idx >= 0) {
            if (expandedFolders.has(idx)) expandedFolders.delete(idx);
            else expandedFolders.add(idx);
        }
    } else if (action.startsWith("visit:")) {
        const key = action.slice(6);
        const tab = openTabs.find(entry => String(entry.id) === key || entry.channelId === key);
        if (tab) visitTab(tab, true, false);
        return;
    } else if (action.startsWith("visitbm:")) {
        const bm = findBookmarkByChannelId(action.slice(8));
        if (bm) visitTab(bm, !settings.store.bookmarksIndependentFromTabs, true);
        return;
    }
}

function matchesKeybind(event: KeyboardEvent, keybindString: string): boolean {
    const parts = keybindString.split("+");
    const hasCtrl = parts.includes("CTRL");
    const hasShift = parts.includes("SHIFT");
    const hasAlt = parts.includes("ALT");
    const mainKey = parts[parts.length - 1].toLowerCase();

    const ctrlPressed = event.ctrlKey || event.metaKey;
    const keyPressed = event.key.toLowerCase();
    const modifiersMatch = hasCtrl === ctrlPressed && hasShift === event.shiftKey && hasAlt === event.altKey;

    if (mainKey === "space") return modifiersMatch && keyPressed === " ";
    return modifiersMatch && keyPressed === mainKey;
}

function handleKeyDown(event: KeyboardEvent): void {
    if (event.textInputFocused !== false && !event.ctrlKey && !event.metaKey && !event.altKey) return;

    if (event.textInputFocused === false && settings.store.enableNumberKeySwitching && /^[1-9]$/.test(event.key)) {
        const number = Number(event.key);
        const tab = openTabs[number - 1];
        if (tab && number <= settings.store.numberKeySwitchCount) {
            event.preventDefault();
            visitTab(tab);
            return;
        }
    }

    if (settings.store.enableCloseTabShortcut && matchesKeybind(event, settings.store.closeTabKeybind)) {
        event.preventDefault();
        if (selectedTabId !== undefined && openTabs.length > 1) closeTabById(selectedTabId);
        return;
    }

    if (settings.store.enableNewTabShortcut && matchesKeybind(event, settings.store.newTabKeybind)) {
        event.preventDefault();
        const cid = SelectedChannelStore.getChannelId();
        if (cid) openChannelTab(cid, { switchToTab: true });
        return;
    }

    const forward = matchesKeybind(event, settings.store.cycleTabForwardKeybind);
    if (settings.store.enableTabCycleShortcut && (forward || matchesKeybind(event, settings.store.cycleTabBackwardKeybind))) {
        event.preventDefault();
        const currentIndex = openTabs.findIndex(t => t.id === selectedTabId);
        if (currentIndex !== -1 && openTabs.length > 1) {
            visitTab(openTabs[(currentIndex + (forward ? 1 : openTabs.length - 1)) % openTabs.length]);
        }
    }
}

function openFromContext(event: Equicord.UiClickEvent): void {
    let cid = event.channelId || "";
    if (event.userId && (!cid || ChannelStore.getChannel(cid)?.guild_id)) {
        const dmId = resolveDmChannelForUser(event.userId);
        if (dmId) cid = dmId;
    }
    if (!cid) {
        showToast?.("Select a channel to open in a new tab.", "warning");
        return;
    }
    const { entry, added } = openChannelTab(cid, {
        switchToTab: Boolean(settings.store.openInNewTabAutoSwitch),
        messageId: event.messageId,
        bypassOneTabPerServer: true,
    });
    if (settings.store.openInNewTabAutoSwitch) {
        visitTab(entry, true, false);
    }
    showToast?.(
        added
            ? `Opened tab for #${entry.name} (${openTabs.length} open).`
            : `Tab #${entry.name} is already open (${openTabs.length} open).`,
        added ? "success" : "info",
    );
}

const contextMenuPatch: NavContextMenuPatchCallback = children => {
    const menuItem = { id: "open-link-in-tab", label: "Open in New Tab", icon: "icons/ChannelListPlus.svg", onClick: openFromContext };
    const group = findGroupChildrenByChildId("channel-copy-link", children);
    if (group) {
        group.push(menuItem);
    } else {
        children.splice(-1, 0, [menuItem]);
    }
};

function hydrateTabEntry(raw: any): TabEntry | null {
    if (!raw || typeof raw.channelId !== "string" || !raw.channelId) return null;
    return {
        id: highestTabId++,
        channelId: raw.channelId,
        guildId: typeof raw.guildId === "string" && raw.guildId !== "@me" ? raw.guildId : null,
        name: typeof raw.name === "string" && raw.name ? raw.name : resolveChannelName(raw.channelId),
        compact: Boolean(raw.compact),
        messageId: typeof raw.messageId === "string" ? raw.messageId : undefined,
    };
}

async function hydrateFromStorage(expectedRun: number): Promise<void> {
    const key = accountKey();

    // Migrate legacy DataStore bookmarks if settings.store.bookmarks is empty
    const legacyBookmarks = await DataStore.get<Record<string, BookmarkItem[]>>(LEGACY_BOOKMARKS_KEY).catch(() => undefined);
    if (expectedRun !== runId) return;
    if (legacyBookmarks && typeof legacyBookmarks === "object" && Object.keys(settings.store.bookmarks ?? {}).length === 0) {
        settings.store.bookmarks = legacyBookmarks;
    }

    const savedPresets = await DataStore.get<Record<string, TabEntry[]>>(PRESET_TABS_KEY).catch(() => undefined);
    if (expectedRun !== runId) return;
    if (savedPresets && typeof savedPresets === "object") {
        presetTabsByAccount = savedPresets;
    }

    if (settings.store.persistUnreadCountFallback) {
        const savedFallbacks = await DataStore.get<Record<string, Record<string, number>>>(UNREAD_FALLBACKS_KEY).catch(() => undefined);
        if (expectedRun !== runId) return;
        if (savedFallbacks && typeof savedFallbacks === "object") {
            unreadFallbacks = savedFallbacks;
        }
    }

    openTabs = [];
    selectedTabId = undefined;

    if (settings.store.onStartup === "preset") {
        const list = presetTabsByAccount[key];
        if (Array.isArray(list)) {
            openTabs = list.map(hydrateTabEntry).filter((t): t is TabEntry => t !== null);
            selectedTabId = openTabs[0]?.id;
        }
    } else if (settings.store.onStartup === "remember") {
        const persisted = await DataStore.get<Record<string, PersistedAccountTabs>>(PERSISTED_TABS_KEY).catch(() => undefined);
        if (expectedRun !== runId) return;
        const accountData = persisted?.[key];
        if (accountData && Array.isArray(accountData.openTabs)) {
            openTabs = accountData.openTabs.map(hydrateTabEntry).filter((t): t is TabEntry => t !== null);
            const idx = Math.max(0, Math.min(openTabs.length - 1, Number(accountData.openTabIndex) || 0));
            selectedTabId = openTabs[idx]?.id;
        } else {
            const legacy = await DataStore.get<any[]>(LEGACY_TABS_KEY).catch(() => undefined);
            if (expectedRun !== runId) return;
            if (Array.isArray(legacy)) {
                openTabs = legacy.map(hydrateTabEntry).filter((t): t is TabEntry => t !== null);
                selectedTabId = openTabs[0]?.id;
            }
        }
    }

    if (selectedTabId !== undefined) openTabHistory = [selectedTabId];
}

definePlugin({
    name: "ChannelTabs",
    description: "Group your commonly visited channels in tabs, like a browser",
    tags: ["Appearance", "Customisation", "Organisation", "Servers"],
    authors: [Devs.TheSun, Devs.TheKodeToad, EquicordDevs.keifufu, Devs.Nickyux, EquicordDevs.DiabeloDEV, EquicordDevs.justjxke, EquicordDevs.keircn],
    settings,
    contextMenus: {
        "channel-mention-context": contextMenuPatch,
        "channel-context": contextMenuPatch,
        "user-context": contextMenuPatch,
        "gdm-context": contextMenuPatch,
    },

    async start() {
        const myRun = ++runId;
        addKeyListener("keydown", handleKeyDown);

        await hydrateFromStorage(myRun);
    },

    stop() {
        runId++;
        removeKeyListener("keydown", handleKeyDown);
        isViewingViaBookmark = false;
        selectedTabId = undefined;
        openTabs = [];
        openTabHistory = [];
        unreadStates.clear();
        expandedFolders.clear();
        keybindError = null;
    },

    gateway: {
        READY(data: { read_state?: { entries?: { id?: string; mention_count?: number; }[]; }; }) {
            const entries = data?.read_state?.entries;
            if (Array.isArray(entries)) {
                for (const rs of entries) {
                    if (typeof rs?.id !== "string") continue;
                    const mentionCount = Number(rs.mention_count) || 0;
                    if (mentionCount > 0) {
                        unreadStates.set(rs.id, {
                            channelId: rs.id,
                            hasUnread: true,
                            mentionCount,
                            unreadCount: Math.max(mentionCount, unreadStates.get(rs.id)?.unreadCount ?? 0),
                        });
                    }
                }
                persistUnreadFallbacks();
            }
        },
        MESSAGE_CREATE(msg: Record<string, any>) {
            const cid = typeof msg?.channel_id === "string" ? msg.channel_id : "";
            if (!cid) return;
            const myId = UserStore.getCurrentUser()?.id;
            if (myId && msg?.author?.id === myId) return;

            const isTracked = openTabs.some(t => t.channelId === cid) || Boolean(findBookmarkByChannelId(cid));
            if (!isTracked) return;

            const mentioned = Boolean(msg.mention_everyone) || (Array.isArray(msg.mentions) && msg.mentions.some((u: any) => u?.id === myId));
            const prev = unreadStates.get(cid) ?? { channelId: cid, hasUnread: false, mentionCount: 0, unreadCount: 0 };
            unreadStates.set(cid, {
                channelId: cid,
                hasUnread: true,
                mentionCount: prev.mentionCount + (mentioned ? 1 : 0),
                unreadCount: prev.unreadCount + 1,
            });
            persistUnreadFallbacks();
        },
        MESSAGE_ACK(data: { channel_id?: string; }) {
            const cid = typeof data?.channel_id === "string" ? data.channel_id : "";
            if (!cid || !unreadStates.has(cid)) return;
            unreadStates.set(cid, { channelId: cid, hasUnread: false, mentionCount: 0, unreadCount: 0 });
            persistUnreadFallbacks();
        },
    },
});
