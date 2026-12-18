import { addContextMenuItem } from "@api/ContextMenu";
import * as DataStore from "@api/DataStore";
import { definePluginSettings } from "@api/Settings";
import { ChannelStore, UserStore } from "@api/Stores";
import { registerStyle } from "@api/Styles";
import { setUiExtensionHidden } from "@api/UI";
import { Devs } from "@utils/constants";
import { showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const PinOrder = {
    LastMessage: 0,
    Custom: 1,
} as const;

const DEFAULT_COLOR = 10070709;
const LEGACY_STORE_KEY = "PinDMs_pinnedChannels";
const STYLE_ID = "pin-dms";
const STYLE_CSS = [
    ".vc-pindms-section-container { box-sizing: border-box; text-overflow: ellipsis; white-space: nowrap; overflow: hidden; font-size: 14px; line-height: 16px; letter-spacing: 0.02em; font-weight: 500; cursor: pointer; }",
    ".vc-pindms-collapse-icon { width: 16px; height: 16px; transform: rotate(90deg); }",
    ".vc-pindms-collapsed .vc-pindms-collapse-icon { transform: rotate(0deg); }",
].join("\n");

interface Category {
    id: string;
    name: string;
    color: number;
    collapsed?: boolean;
    channels: string[];
}

const cleanups: (() => void)[] = [];
let stopped = false;

function syncCustomOrderMenuVisibility(): void {
    const hide = settings.store.pinOrder !== PinOrder.Custom;
    for (const id of ["vc-pin-dm-move-up", "vc-pin-dm-move-down", "vc-pin-gdm-move-up", "vc-pin-gdm-move-down"]) {
        setUiExtensionHidden("context_menu", id, hide);
    }
}

const settings = definePluginSettings({
    pinOrder: {
        type: OptionType.SELECT,
        description: "Which order should pinned DMs be displayed in?",
        options: [
            { label: "Most recent message", value: PinOrder.LastMessage, default: true },
            { label: "Custom (right click channels to reorder)", value: PinOrder.Custom },
        ],
        onChange: () => syncCustomOrderMenuVisibility(),
    },
    canCollapseDmSection: {
        displayName: "Can Collapse DM Section",
        type: OptionType.BOOLEAN,
        description: "Allow uncategorised DMs section to be collapsable",
        default: false,
    },
    dmSectionCollapsed: {
        displayName: "DM Section Collapsed",
        type: OptionType.BOOLEAN,
        description: "Collapse DM section",
        default: false,
        hidden: true,
    },
    friendsSidebarGroupDms: {
        type: OptionType.BOOLEAN,
        description: "Show pinned group DMs in the friends sidebar.",
        default: true,
    },
    userBasedCategoryList: {
        type: OptionType.CUSTOM,
        default: {} as Record<string, Category[]>,
        description: "",
    },
});

function currentUserId(): string {
    return String(UserStore.getCurrentUser()?.id || "default");
}

function getCategoriesFor(userId: string): Category[] {
    const map = settings.store.userBasedCategoryList;
    const list = map && typeof map === "object" ? map[userId] : undefined;
    return Array.isArray(list) ? list : [];
}

function getCategories(): Category[] {
    return getCategoriesFor(currentUserId());
}

function saveCategoriesFor(userId: string, categories: Category[]): void {
    const existing = settings.store.userBasedCategoryList;
    const base = existing && typeof existing === "object" ? existing : {};
    settings.store.userBasedCategoryList = {
        ...base,
        [userId]: categories.map(c => ({ ...c, channels: [...c.channels] })),
    };
}

function saveCategories(categories: Category[]): void {
    saveCategoriesFor(currentUserId(), categories);
}

function getAllPinnedIds(userId = currentUserId()): string[] {
    return getCategoriesFor(userId).flatMap(c => c.channels);
}

function isPinned(channelId: string): boolean {
    return getCategories().some(c => c.channels.includes(channelId));
}

function ensureDefaultCategory(categories: Category[]): Category {
    if (categories.length > 0) return categories[0];
    const created: Category = {
        id: `cat-${Date.now()}`,
        name: "Pinned",
        color: DEFAULT_COLOR,
        collapsed: false,
        channels: [],
    };
    categories.push(created);
    return created;
}

function pinChannel(channelId: string, categoryName?: string): { pinned: boolean; total: number; categoryName: string; } {
    const categories = getCategories().map(c => ({ ...c, channels: [...c.channels] }));
    for (const c of categories) {
        c.channels = c.channels.filter(id => id !== channelId);
    }
    let target: Category | undefined;
    if (categoryName) {
        target = categories.find(c => c.name.toLowerCase() === categoryName.toLowerCase());
        if (!target) {
            target = {
                id: `cat-${Date.now()}-${categories.length + 1}`,
                name: categoryName,
                color: DEFAULT_COLOR,
                collapsed: false,
                channels: [],
            };
            categories.push(target);
        }
    } else {
        target = ensureDefaultCategory(categories);
    }
    target.channels.push(channelId);
    saveCategories(categories);
    return { pinned: true, total: categories.reduce((sum, c) => sum + c.channels.length, 0), categoryName: target.name };
}

function unpinChannel(channelId: string): { total: number; } {
    const categories = getCategories().map(c => ({
        ...c,
        channels: c.channels.filter(id => id !== channelId),
    }));
    saveCategories(categories);
    return { total: categories.reduce((sum, c) => sum + c.channels.length, 0) };
}

function togglePinChannel(channelId: string): { pinned: boolean; total: number; } {
    if (isPinned(channelId)) {
        const { total } = unpinChannel(channelId);
        return { pinned: false, total };
    }
    const { total } = pinChannel(channelId);
    return { pinned: true, total };
}

function moveChannel(channelId: string, direction: -1 | 1): boolean {
    const categories = getCategories().map(c => ({ ...c, channels: [...c.channels] }));
    const cat = categories.find(c => c.channels.includes(channelId));
    if (!cat) return false;
    const idx = cat.channels.indexOf(channelId);
    const nextIdx = idx + direction;
    if (nextIdx < 0 || nextIdx >= cat.channels.length) return false;
    [cat.channels[idx], cat.channels[nextIdx]] = [cat.channels[nextIdx], cat.channels[idx]];
    saveCategories(categories);
    return true;
}

function canMoveChannel(channelId: string | undefined, direction: -1 | 1): boolean {
    if (!channelId) return false;
    const cat = getCategories().find(c => c.channels.includes(channelId));
    if (!cat) return false;
    const nextIdx = cat.channels.indexOf(channelId) + direction;
    return nextIdx >= 0 && nextIdx < cat.channels.length;
}

function channelRecipientIds(ch: Record<string, any> | undefined): string[] {
    if (!ch) return [];
    if (Array.isArray(ch.recipient_ids)) return ch.recipient_ids.map(String);
    if (Array.isArray(ch.recipients)) {
        return ch.recipients
            .map((r: any) => (typeof r === "string" ? r : r?.id))
            .filter((id: unknown): id is string => typeof id === "string" || typeof id === "number")
            .map(String);
    }
    return [];
}

function findDmChannelForUser(userId: string): string | undefined {
    const dm = ChannelStore.getChannels().find(ch => Number(ch?.type) === 1 && channelRecipientIds(ch).includes(userId));
    return dm?.id ? String(dm.id) : undefined;
}

function resolveUserDmTarget(event: { channelId?: string; userId?: string; }): string | undefined {
    const ch = event.channelId ? ChannelStore.getChannel(event.channelId) : undefined;
    const isPrivate = ch && Number(ch.type) === 1 && event.userId && channelRecipientIds(ch).includes(event.userId);
    return (isPrivate ? event.channelId : undefined)
        || (event.userId ? findDmChannelForUser(event.userId) : undefined);
}

function handleGroupDmPin(event: Equicord.UiClickEvent) {
    const targetId = event.channelId;
    if (!targetId || Number(ChannelStore.getChannel(targetId)?.type) !== 3) {
        showToast?.("PinDMs: select a group DM channel.", "warning");
        return;
    }
    const { pinned: nowPinned, total } = togglePinChannel(targetId);
    const name = ChannelStore.getChannel(targetId)?.name || targetId;
    showToast?.(
        nowPinned
            ? `Pinned Group DM ${name} (${total} total).`
            : `Unpinned Group DM ${name} (${total} remaining).`,
        "success",
    );
}

function handleMoveDm(channelId: string | undefined, direction: -1 | 1) {
    if (!channelId || !isPinned(channelId)) {
        showToast?.("PinDMs: channel is not pinned.", "warning");
        return;
    }
    const moved = moveChannel(channelId, direction);
    showToast?.(
        moved
            ? `Moved pinned DM ${direction < 0 ? "up" : "down"}.`
            : `Cannot move pinned DM further ${direction < 0 ? "up" : "down"}.`,
        moved ? "success" : "info",
    );
}

async function migratePinsForUser(userId: string): Promise<void> {
    if (stopped || !userId || userId === "default") return;

    // Move any pins accidentally stored under "default" prior to READY into the authenticated user bucket.
    const defaultCats = getCategoriesFor("default");
    if (defaultCats.length > 0 && getCategoriesFor(userId).length === 0) {
        saveCategoriesFor(userId, defaultCats);
        const existing = settings.store.userBasedCategoryList;
        if (existing && typeof existing === "object") {
            const next = { ...existing };
            delete next.default;
            settings.store.userBasedCategoryList = next;
        }
    }

    const saved = await DataStore.get<string[]>(LEGACY_STORE_KEY);
    if (stopped) return;
    if (Array.isArray(saved) && saved.length > 0 && getAllPinnedIds(userId).length === 0) {
        const legacyIds = saved.filter(x => typeof x === "string");
        if (legacyIds.length > 0) {
            const categories = getCategoriesFor(userId).map(c => ({ ...c, channels: [...c.channels] }));
            const cat = ensureDefaultCategory(categories);
            for (const id of legacyIds) {
                if (!cat.channels.includes(id)) cat.channels.push(id);
            }
            saveCategoriesFor(userId, categories);
            await DataStore.del(LEGACY_STORE_KEY);
        }
    }
}

definePlugin({
    name: "PinDMs",
    description: "Allows you to pin private channels to the top of your DM list. To pin/unpin or re-order pins, right click DMs",
    tags: ["Friends", "Organisation"],
    authors: [Devs.Ven, Devs.Aria],
    isVencord: true,
    settings,

    start() {
        stopped = false;
        cleanups.splice(0).forEach(fn => fn());

        const meId = UserStore.getCurrentUser()?.id;
        if (typeof meId === "string" && meId) {
            void migratePinsForUser(meId);
        }

        cleanups.push(
            registerStyle(STYLE_ID, STYLE_CSS),
            addContextMenuItem("user-context", {
                icon: "icons/Pin.svg",
                id: "vc-pin-dm",
                label: "Pin / Unpin DM",
                render(context) {
                    const targetId = resolveUserDmTarget(context);
                    if (!targetId) return null;
                    return isPinned(targetId) ? { label: "Unpin DM", danger: true } : {};
                },
                onClick(event) {
                    const targetId = resolveUserDmTarget(event);
                    if (!targetId) {
                        showToast?.("PinDMs: no DM channel found for this user.", "warning");
                        return;
                    }
                    const { pinned: nowPinned, total } = togglePinChannel(targetId);
                    const user = event.userId ? UserStore.getUser(event.userId) : undefined;
                    const name = user?.username || ChannelStore.getChannel(targetId)?.name || targetId;
                    showToast?.(
                        nowPinned
                            ? `Pinned DM ${name} (${total} total).`
                            : `Unpinned DM ${name} (${total} remaining).`,
                        "success",
                    );
                },
            }),
            addContextMenuItem("user-context", {
                icon: "icons/ArrowLargeUp.svg",
                id: "vc-pin-dm-move-up",
                label: "Move Pinned DM Up",
                render: context => canMoveChannel(resolveUserDmTarget(context), -1) ? {} : null,
                onClick: event => handleMoveDm(resolveUserDmTarget(event), -1),
            }),
            addContextMenuItem("user-context", {
                icon: "icons/ArrowLargeDown.svg",
                id: "vc-pin-dm-move-down",
                label: "Move Pinned DM Down",
                render: context => canMoveChannel(resolveUserDmTarget(context), 1) ? {} : null,
                onClick: event => handleMoveDm(resolveUserDmTarget(event), 1),
            }),
            addContextMenuItem("gdm-context", {
                icon: "icons/Pin.svg",
                id: "vc-pin-gdm-context",
                label: "Pin / Unpin Group DM",
                render: ({ channelId }) => channelId && isPinned(channelId) ? { label: "Unpin DM", danger: true } : {},
                onClick: handleGroupDmPin,
            }),
            addContextMenuItem("gdm-context", {
                icon: "icons/ArrowLargeUp.svg",
                id: "vc-pin-gdm-move-up",
                label: "Move Pinned Group DM Up",
                render: ({ channelId }) => canMoveChannel(channelId, -1) ? {} : null,
                onClick: event => handleMoveDm(event.channelId, -1),
            }),
            addContextMenuItem("gdm-context", {
                icon: "icons/ArrowLargeDown.svg",
                id: "vc-pin-gdm-move-down",
                label: "Move Pinned Group DM Down",
                render: ({ channelId }) => canMoveChannel(channelId, 1) ? {} : null,
                onClick: event => handleMoveDm(event.channelId, 1),
            }),
            addContextMenuItem("channel-context", {
                icon: "icons/Pin.svg",
                id: "vc-pin-gdm",
                label: "Pin / Unpin Group DM",
                render({ channelId }) {
                    const channel = channelId ? ChannelStore.getChannel(channelId) : undefined;
                    if (channel && Number(channel.type) !== 3) return null;
                    return channelId && isPinned(channelId) ? { label: "Unpin DM", danger: true } : {};
                },
                onClick: handleGroupDmPin,
            }),
        );
        syncCustomOrderMenuVisibility();
    },

    stop() {
        stopped = true;
        cleanups.splice(0).forEach(fn => fn());
    },

    gateway: {
        READY(data: { user?: { id?: string } }) {
            if (typeof data?.user?.id === "string" && data.user.id) {
                void migratePinsForUser(data.user.id);
            }
        },
    },
});
