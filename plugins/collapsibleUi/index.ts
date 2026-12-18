import { addChatBarButton, updateChatBarButton } from "@api/ChatButtons";
import { addContextMenuItem, updateContextMenuItem } from "@api/ContextMenu";
import { addHeaderBarButton, updateHeaderBarButton } from "@api/HeaderBar";
import { definePluginSettings } from "@api/Settings";
import { registerStyle } from "@api/Styles";
import { addSurfacePropsProvider, notifySurfaceClassesChanged } from "@api/SurfaceClasses";
import { EquicordDevs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

const PANEL_ORDER = [
    { id: "guildBar", classId: "guild-bar", label: "Guild Bar", key: "guildBarCollapsed" },
    { id: "channelList", classId: "channel-list", label: "Channel List", key: "channelListCollapsed" },
    { id: "membersList", classId: "members-list", label: "Members List", key: "membersListCollapsed" },
    { id: "chatButtons", classId: "chat-buttons", label: "Message Buttons", key: "chatButtonsCollapsed" },
    { id: "titleBar", classId: "title-bar", label: "Title Bar", key: "titleBarCollapsed" },
    { id: "headerBar", classId: "header-bar", label: "Header Bar", key: "headerBarCollapsed" },
    { id: "userArea", classId: "user-area", label: "User Area", key: "userAreaCollapsed" },
] as const;

type PanelEntry = typeof PANEL_ORDER[number];

const nativePanels = PANEL_ORDER.filter(panel => panel.id !== "chatButtons" && panel.id !== "channelList");

let started = false;
let removeHeaderBtn: (() => void) | null = null;
let removeChatRestoreBtn: (() => void) | null = null;
let removeMenuUnsubs: Array<() => void> = [];
let removeStyle: (() => void) | null = null;
let removeSurfaceProviders: Array<() => void> = [];
let syncTimer: ReturnType<typeof setTimeout> | undefined;

let viewport: Equicord.SurfaceElement | null = null;
let drag: {
    offsetX: number;
    offsetY: number;
    width: number;
    height: number;
    x: number;
    y: number;
    moved: boolean;
} | undefined;
let draggedPosition: { x: number; y: number } | undefined;
let savePositionTimer: number | undefined;

function persistPosition(): void {
    clearTimeout(savePositionTimer);
    savePositionTimer = undefined;
    if (!draggedPosition) return;
    const { x, y } = draggedPosition;
    settings.store.detachedUserAreaX = x;
    settings.store.detachedUserAreaY = y;
    draggedPosition = undefined;
}

function endDrag(): void {
    if (!drag) return;
    drag = undefined;
    persistPosition();
    notifySurfaceClassesChanged("base");
    notifySurfaceClassesChanged("userArea");
}

function startDrag(event: Equicord.SurfacePointerEvent): void {
    if (event.button !== 0) return;
    for (const node of event.composedPath()) {
        if (node.id === event.currentTarget.id) break;
        const id = node.nativeId;
        if (id && (id.startsWith("user-panel-") || id === "cog-target" || id === "account-popout")) return;
    }
    const bounds = event.currentTarget.getBoundingClientRect();
    if (bounds.width <= 0 || bounds.height <= 0) return;
    drag = {
        offsetX: event.clientX - bounds.left,
        offsetY: event.clientY - bounds.top,
        width: bounds.width,
        height: bounds.height,
        x: Math.round(bounds.left),
        y: Math.round(bounds.top),
        moved: false,
    };
    event.preventDefault();
    notifySurfaceClassesChanged("base");
    notifySurfaceClassesChanged("userArea");
}

function moveDrag(event: Equicord.SurfacePointerEvent): void {
    if (!drag) return;
    if (!(event.buttons & 1) || !settings.store.detachUserArea || settings.store.userAreaCollapsed) {
        endDrag();
        return;
    }
    const bounds = viewport?.getBoundingClientRect();
    if (!bounds) return;
    const maxX = Math.max(bounds.left, bounds.right - drag.width);
    const maxY = Math.max(bounds.top, bounds.bottom - drag.height);
    const x = Math.round(Math.max(bounds.left, Math.min(maxX, event.clientX - drag.offsetX)));
    const y = Math.round(Math.max(bounds.top, Math.min(maxY, event.clientY - drag.offsetY)));
    if (drag.x === x && drag.y === y) return;
    drag.x = x;
    drag.y = y;
    drag.moved = true;
    draggedPosition = { x, y };
    notifySurfaceClassesChanged("userArea");
    clearTimeout(savePositionTimer);
    savePositionTimer = setTimeout(persistPosition, 160);
}

function panelInteraction(surface: Equicord.SurfaceId, dependent: Equicord.SurfaceId[] = []) {
    let hovered = false;
    let focused = false;
    const update = (nextHover: boolean, nextFocus: boolean) => {
        const changed = (hovered || focused) !== (nextHover || nextFocus) || (surface === "sidebar" && focused !== nextFocus);
        hovered = nextHover;
        focused = nextFocus;
        if (started && changed) {
            notifySurfaceClassesChanged(surface);
            for (const id of dependent) notifySurfaceClassesChanged(id);
        }
    };
    const reset = () => update(false, false);
    const props: Equicord.SurfaceProvidedProps = {
        ref: element => { if (!element) reset(); },
        onMouseDownCapture: () => update(hovered, false),
        onMouseEnterCapture: () => update(true, focused),
        onMouseLeaveCapture: () => update(false, focused),
        onFocusCapture: event => update(hovered, event.focusVisible),
        onBlurCapture: event => {
            if (!event.currentTarget.contains(event.relatedTarget)) update(hovered, false);
        },
    };
    return { props, reset, get expanded() { return hovered || focused; }, get focused() { return focused; } };
}

const interactions = {
    sidebar: panelInteraction("sidebar"),
    guildBar: panelInteraction("guildBar"),
    membersList: panelInteraction("membersList"),
    titleBar: panelInteraction("titleBar"),
    headerBar: panelInteraction("headerBar"),
    userArea: panelInteraction("userArea", ["sidebar", "guildBar"]),
};

function sidebarProps(): Equicord.SurfaceProvidedProps {
    if (!settings.store.channelListCollapsed) return {};
    return {
        "data-vc-collapsible-ui-enabled": "",
        "data-vc-collapsible-ui-channel-list": "",
        "data-vc-collapsible-ui-interaction-expanded": interactions.sidebar.expanded ? "" : undefined,
        "data-vc-collapsible-ui-sidebar-focus": interactions.sidebar.focused ? "" : undefined,
        "data-vc-collapsible-ui-sidebar-account-reveal": interactions.userArea.expanded ? "" : undefined,
        ...interactions.sidebar.props,
    };
}

function surfaceProps(panel: typeof nativePanels[number]): Equicord.SurfaceProvidedProps | undefined {
    const store = settings.store;
    if (store[panel.key]) {
        const surface = panel.id;
        const interaction = interactions[surface];
        return {
            "data-vc-collapsible-ui-enabled": "",
            [`data-vc-collapsible-ui-${panel.classId}` as const]: "",
            "data-vc-collapsible-ui-title-drag-strip": surface === "titleBar" && store.headerBarCollapsed ? "" : undefined,
            "data-vc-collapsible-ui-interaction-expanded": interaction.expanded ? "" : undefined,
            "data-vc-collapsible-ui-account-reveal": surface === "userArea" && interaction.expanded ? "" : undefined,
            "data-vc-collapsible-ui-sidebar-account-reveal": surface === "guildBar" && interactions.userArea.expanded ? "" : undefined,
            ...interaction.props,
        };
    }
    if (panel.id !== "userArea" || !store.detachUserArea) return;
    const x = draggedPosition?.x ?? (store.detachedUserAreaX >= 0 ? store.detachedUserAreaX : 24);
    const y = draggedPosition?.y ?? (store.detachedUserAreaY >= 0 ? store.detachedUserAreaY : 88);
    return {
        "data-vc-collapsible-ui-user-area-detached": "",
        "data-vc-collapsible-ui-user-area-dragging": drag?.moved ? "" : undefined,
        onMouseDownCapture: startDrag,
        onMouseMoveCapture: drag ? moveDrag : undefined,
        style: { left: x, top: y, opacity: 1 },
    };
}

function hasAnyCollapsed(): boolean {
    const s = settings.store;
    return PANEL_ORDER.some(p => Boolean(s[p.key]));
}

const collapsibleCss = `
:root {
    --vc-cui-peek-size: 12px;
    --vc-cui-channel-width: var(--custom-guild-sidebar-width, 312px);
    --vc-cui-collapsed-height: 8px;
    --vc-cui-fade: opacity 240ms ease-in-out;
}

[data-vc-collapsible-ui-surface] {
    transition: var(--vc-cui-fade);
}

[data-vc-collapsible-ui-enabled]:not([data-vc-collapsible-ui-members-list]) > * {
    transform: translate(0px, 0px);
    transition: transform 300ms cubic-bezier(0.22, 1.24, 0.36, 1);
}

[data-vc-collapsible-ui-guild-bar],
[data-vc-collapsible-ui-channel-list] { --vc-cui-slide-x: -16px; }
[data-vc-collapsible-ui-members-list] { --vc-cui-slide-x: 16px; }
[data-vc-collapsible-ui-title-bar],
[data-vc-collapsible-ui-header-bar] { --vc-cui-slide-y: -12px; }
[data-vc-collapsible-ui-user-area] { --vc-cui-slide-y: 12px; }

[data-vc-collapsible-ui-enabled]:not([data-vc-collapsible-ui-interaction-expanded], [data-vc-collapsible-ui-native-width-motion], [data-vc-collapsible-ui-native-title], [data-vc-collapsible-ui-members-list]):is([data-vc-collapsible-ui-native-layout], :not(:hover, :focus-within)) > * {
    transform: translate(var(--vc-cui-slide-x, 0px), var(--vc-cui-slide-y, 0px));
    transition-duration: 0ms;
}

/* The native Header Bar clips its contents to the same animated height as the chat layout. */
[data-vc-collapsible-ui-enabled][data-vc-collapsible-ui-header-bar][data-vc-collapsible-ui-native-layout] > *,
[data-vc-collapsible-ui-native-title] > *,
[data-vc-collapsible-ui-account-foreground] > * {
    transform: none;
    transition: none;
}
[data-vc-collapsible-ui-account-foreground] > * {
    opacity: var(--vc-cui-account-content-opacity, 1);
}

:is([data-vc-collapsible-ui-guild-bar], [data-vc-collapsible-ui-channel-list], [data-vc-collapsible-ui-members-list]):not([data-vc-collapsible-ui-native-layout], [data-vc-collapsible-ui-interaction-expanded], [data-vc-collapsible-ui-native-width-motion], :hover, :focus-within) {
    width: var(--vc-cui-sidebar-peek-size, var(--vc-cui-peek-size)) !important;
    min-width: var(--vc-cui-sidebar-peek-size, var(--vc-cui-peek-size)) !important;
    max-width: var(--vc-cui-sidebar-peek-size, var(--vc-cui-peek-size)) !important;
    overflow: hidden !important;
    opacity: var(--vc-cui-sidebar-peek-opacity, 0);
    transition-duration: 0ms;
}
[data-vc-collapsible-ui-members-list] {
    --vc-cui-sidebar-peek-size: 24px;
    --vc-cui-sidebar-peek-opacity: 1;
}
[data-vc-collapsible-ui-members-list]:not([data-vc-collapsible-ui-native-layout], [data-vc-collapsible-ui-interaction-expanded], :hover, :focus-within) > * {
    opacity: 0;
    pointer-events: none;
}
[data-vc-collapsible-ui-native-width-motion] {
    overflow: hidden !important;
}
[data-vc-collapsible-ui-native-width-motion] > * {
    transition: none;
}
[data-vc-collapsible-ui-members-list]:not([data-vc-collapsible-ui-native-layout], [data-vc-collapsible-ui-interaction-expanded], :hover, :focus-within) {
    background-color: #80848e28;
}
[data-vc-collapsible-ui-native-layout]:not([data-vc-collapsible-ui-interaction-expanded], [data-vc-collapsible-ui-members-list]) > *,
[data-vc-collapsible-ui-account-foreground]:not([data-vc-collapsible-ui-interaction-expanded]) > *,
[data-vc-collapsible-ui-account-content-hidden] > *,
#window-controls[data-vc-collapsible-ui-native-title-hidden],
[data-vc-collapsible-ui-native-title-hidden] > *,
[data-vc-collapsible-ui-native-width-hidden] > * {
    pointer-events: none;
}
[data-vc-collapsible-ui-channel-list],
[data-vc-collapsible-ui-guild-bar] {
    height: 100% !important;
}

[data-vc-collapsible-ui-title-bar]:not(:is(:hover, :focus-within, [data-vc-collapsible-ui-interaction-expanded], [data-vc-collapsible-ui-native-title])),
[data-vc-collapsible-ui-header-bar]:not([data-vc-collapsible-ui-interaction-expanded]):is([data-vc-collapsible-ui-native-layout], :not(:hover, :focus-within)),
[data-vc-collapsible-ui-user-area]:not(:is(:hover, :focus-within, [data-vc-collapsible-ui-interaction-expanded], [data-vc-collapsible-ui-account-foreground])) {
    height: var(--vc-cui-collapsed-height) !important;
    min-height: var(--vc-cui-collapsed-height) !important;
    max-height: var(--vc-cui-collapsed-height) !important;
    overflow: hidden;
    opacity: 0.01;
    transition-duration: 0ms;
}
[data-vc-collapsible-ui-header-bar][data-vc-collapsible-ui-native-layout]:not([data-vc-collapsible-ui-interaction-expanded]) {
    opacity: 0;
}
[data-vc-collapsible-ui-user-area] { --vc-cui-collapsed-height: 12px; }
[data-vc-collapsible-ui-title-bar],
[data-vc-collapsible-ui-header-bar] { --vc-cui-collapsed-height: 14px; }
[data-vc-collapsible-ui-title-drag-strip] { --vc-cui-collapsed-height: 18px; }

[data-vc-collapsible-ui-user-area]:not([data-vc-collapsible-ui-interaction-expanded], [data-vc-collapsible-ui-account-foreground]):is([data-vc-collapsible-ui-native-indicator], :not(:hover, :focus-within)) > *,
#user-panels-host[data-vc-collapsible-ui-dock-collapsed] > :not(#user-panels, #account-row),
#user-panels[data-vc-collapsible-ui-dock-collapsed] > :not(#account-row),
#quest-bar[data-vc-collapsible-ui-dock-collapsed] {
    display: none !important;
}

[data-vc-collapsible-ui-dock-collapsed],
[data-vc-collapsible-ui-dock-foreground] {
    background-color: transparent;
}

[data-vc-collapsible-ui-user-area][data-vc-collapsible-ui-native-indicator]:not([data-vc-collapsible-ui-interaction-expanded], [data-vc-collapsible-ui-account-foreground]) {
    z-index: 2 !important;
    width: var(--vc-cui-indicator-width) !important;
    min-width: var(--vc-cui-indicator-width) !important;
    max-width: var(--vc-cui-indicator-width) !important;
    min-height: 8px !important;
    height: 8px !important;
    max-height: 8px !important;
    padding: 0;
    border-radius: 4px;
    background-color: #80848e;
    opacity: 1;
}

[data-vc-collapsible-ui-user-area-detached],
[data-vc-collapsible-ui-account-foreground] {
    position: fixed !important;
    z-index: 2 !important;
    border-radius: 8px;
    background-color: #232428;
}

[data-vc-collapsible-ui-user-area-detached] {
    width: var(--vc-cui-channel-width) !important;
    min-width: var(--vc-cui-channel-width) !important;
    max-width: var(--vc-cui-channel-width) !important;
}

[data-vc-collapsible-ui-account-foreground] {
    left: 6px;
    bottom: 6px;
    width: var(--vc-cui-account-width, var(--vc-cui-channel-width)) !important;
}
`;

function togglePanel(panel: PanelEntry): void {
    if (started) settings.store[panel.key] = !settings.store[panel.key];
}

function scheduleUiSync(): void {
    if (!started || syncTimer !== undefined) return;
    syncTimer = setTimeout(() => {
        syncTimer = undefined;
        syncUiState();
    }, 0);
}

function syncUiState(): void {
    if (!started) return;
    if (!settings.store.channelListCollapsed) interactions.sidebar.reset();
    for (const panel of nativePanels) {
        if (!settings.store[panel.key]) interactions[panel.id].reset();
    }
    if (!settings.store.detachUserArea || settings.store.userAreaCollapsed) endDrag();
    const anyCollapsed = hasAnyCollapsed();

    updateHeaderBarButton("collapsible-ui", {
        icon: anyCollapsed ? "icons/PanelClosed.svg" : "icons/PanelOpen.svg",
        active: anyCollapsed,
        color: anyCollapsed ? "brand" : "default",
    });

    for (const panel of PANEL_ORDER) {
        const collapsed = Boolean(settings.store[panel.key]);
        updateContextMenuItem("vc-collapsible-ui-toolbar-menu", `vc-collapsible-ui-${panel.classId}`, {
            checked: !collapsed,
        });
    }

    updateChatBarButton("collapsible-ui-restore", {
        collapseActions: Boolean(settings.store.chatButtonsCollapsed),
    });

    notifySurfaceClassesChanged("base");
    notifySurfaceClassesChanged("sidebar");
    for (const panel of nativePanels) notifySurfaceClassesChanged(panel.id);
}

const settings = definePluginSettings({
    detachUserArea: {
        type: OptionType.BOOLEAN,
        description: "Detach the user area so it can be moved freely when it is not collapsed.",
        default: false,
        onChange: scheduleUiSync,
    },
    detachedUserAreaX: {
        type: OptionType.NUMBER,
        description: "Persist the detached user area x position.",
        default: -1,
        hidden: true,
        onChange: scheduleUiSync,
    },
    detachedUserAreaY: {
        type: OptionType.NUMBER,
        description: "Persist the detached user area y position.",
        default: -1,
        hidden: true,
        onChange: scheduleUiSync,
    },
    guildBarCollapsed: {
        type: OptionType.BOOLEAN,
        description: "Persist the guild bar as collapsed.",
        default: false,
        hidden: true,
        onChange: scheduleUiSync,
    },
    channelListCollapsed: {
        type: OptionType.BOOLEAN,
        description: "Persist the channel list as collapsed.",
        default: false,
        hidden: true,
        onChange: scheduleUiSync,
    },
    membersListCollapsed: {
        type: OptionType.BOOLEAN,
        description: "Persist the members list as collapsed.",
        default: false,
        hidden: true,
        onChange: scheduleUiSync,
    },
    chatButtonsCollapsed: {
        type: OptionType.BOOLEAN,
        description: "Persist the message button row as collapsed.",
        default: false,
        hidden: true,
        onChange: scheduleUiSync,
    },
    titleBarCollapsed: {
        type: OptionType.BOOLEAN,
        description: "Persist the title bar as collapsed.",
        default: false,
        hidden: true,
        onChange: scheduleUiSync,
    },
    headerBarCollapsed: {
        type: OptionType.BOOLEAN,
        description: "Persist the header bar as collapsed.",
        default: false,
        hidden: true,
        onChange: scheduleUiSync,
    },
    userAreaCollapsed: {
        type: OptionType.BOOLEAN,
        description: "Persist the user area as collapsed.",
        default: false,
        hidden: true,
        onChange: scheduleUiSync,
    },
});

definePlugin({
    name: "CollapsibleUI",
    description: "Native collapsible channel, member, chat button, and user area surfaces.",
    tags: ["Appearance", "Customisation", "Chat", "Servers"],
    authors: [EquicordDevs.benjii],
    settings,
    gateway: { "equicord:collapsible-ui-drag-release": endDrag },

    start() {
        started = true;
        removeSurfaceProviders = nativePanels.map(panel =>
            addSurfacePropsProvider(panel.id, () => ({
                "data-vc-collapsible-ui-surface": "",
                ...surfaceProps(panel),
            }))
        );
        removeSurfaceProviders.push(
            addSurfacePropsProvider("base", () => {
                const props: Equicord.SurfaceProvidedProps = {};
                if (settings.store.detachUserArea && !settings.store.userAreaCollapsed) {
                    props.ref = element => { viewport = element; };
                    if (drag) {
                        props.onMouseDownCapture = endDrag;
                        props.onMouseMoveCapture = moveDrag;
                    }
                }
                return props;
            }),
            addSurfacePropsProvider("sidebar", () => ({
                "data-vc-collapsible-ui-surface": "",
                ...sidebarProps(),
            })),
        );
        removeStyle = registerStyle("collapsible-ui", collapsibleCss);
        const anyCollapsed = hasAnyCollapsed();
        removeHeaderBtn = addHeaderBarButton("collapsible-ui", {
            icon: anyCollapsed ? "icons/PanelClosed.svg" : "icons/PanelOpen.svg",
            location: "channeltoolbar",
            tooltip: "Collapsible UI",
            active: anyCollapsed,
            color: anyCollapsed ? "brand" : "default",
        });
        removeChatRestoreBtn = addChatBarButton("collapsible-ui-restore", {
            icon: "icons/PanelOpen.svg",
            tooltip: "Collapsible UI",
            collapseActions: Boolean(settings.store.chatButtonsCollapsed),
        });

        removeMenuUnsubs = PANEL_ORDER.map(panel => {
            const collapsed = Boolean(settings.store[panel.key]);
            return addContextMenuItem("vc-collapsible-ui-toolbar-menu", {
                id: `vc-collapsible-ui-${panel.classId}`,
                label: panel.label,
                checked: !collapsed,
                onClick: () => togglePanel(panel),
            });
        });

        syncUiState();
    },

    stop() {
        started = false;
        clearTimeout(syncTimer);
        syncTimer = undefined;
        endDrag();
        viewport = null;
        for (const interaction of Object.values(interactions)) interaction.reset();
        removeHeaderBtn?.();
        removeHeaderBtn = null;
        removeChatRestoreBtn?.();
        removeChatRestoreBtn = null;
        for (const unsub of removeMenuUnsubs) unsub();
        removeMenuUnsubs = [];
        for (const dispose of removeSurfaceProviders) dispose();
        removeSurfaceProviders = [];
        removeStyle?.();
        removeStyle = null;
    },
});
