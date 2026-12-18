import { sendGatewayPayload } from "@api/Gateway";
import { addHeaderBarButton, openHeaderBarButtonMenu, updateHeaderBarButton } from "@api/HeaderBar";
import { RestAPI } from "@api/RestAPI";
import { definePluginSettings, Settings } from "@api/Settings";
import * as Storage from "@api/Storage";
import { PresenceStore } from "@api/Stores";
import { addUserAreaButton, openUserAreaButtonMenu, updateUserAreaButton } from "@api/UserArea";
import { Devs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

const STORAGE_KEY = "showCurrentGame";
const BUTTON_ID = "game-activity-toggle";

const settings = definePluginSettings({
    oldIcon: {
        type: OptionType.BOOLEAN,
        description: "Use the old icon style before Discord icon redesign",
        default: false,
        onChange: refreshButton,
    },
    location: {
        type: OptionType.SELECT,
        description: "Where to show the game activity toggle button",
        options: [
            { label: "Next to Mute/Deafen", value: "PANEL", default: true },
            { label: "Kittycord Toolbox", value: "TOOLBOX" },
        ],
        onChange: registerButton,
        hidden: () => !Settings.plugins.KittycordToolbox?.enabled,
    },
});

let started = false;
let removeSlot: (() => void) | undefined;
let showGameActivity = true;
let lastPresence: Record<string, any> | undefined;
let injectedPresence: string | undefined;
let spotifyAccounts: Connection[] = [];
const spotifyOverrides = new Map<string, boolean>();

function filterGames(activities: any[]) {
    return showGameActivity ? activities : activities.filter(activity => activity?.type !== 0);
}

function applyPresence() {
    const cached = PresenceStore.getStatus();
    const presence = lastPresence ?? { status: cached?.status || "online", since: null, activities: cached?.activities ?? [], afk: false };
    const data = { ...presence, activities: filterGames(presence.activities) };
    injectedPresence = JSON.stringify(data);
    try {
        sendGatewayPayload(3, data);
    } catch {}
}

function currentSlot() {
    return settings.store.location === "TOOLBOX"
        ? { add: addHeaderBarButton, update: updateHeaderBarButton, openMenu: openHeaderBarButtonMenu }
        : { add: addUserAreaButton, update: updateUserAreaButton, openMenu: openUserAreaButtonMenu };
}

function buttonState() {
    return {
        icon: settings.store.oldIcon
            ? "icons/Joystick.svg"
            : showGameActivity ? "equicord/user-area/game-controller.svg" : "equicord/user-area/game-controller-slash.svg",
        tooltip: showGameActivity ? "Disable Game Activity" : "Enable Game Activity",
        slash: settings.store.oldIcon && !showGameActivity,
        contextMenu: true,
        redGlow: !showGameActivity,
    };
}

function refreshButton() {
    if (started && removeSlot) currentSlot().update(BUTTON_ID, buttonState());
}

async function loadSpotifyAccounts(): Promise<void> {
    try {
        const { body } = await RestAPI.get<Connection[]>("/users/@me/connections");
        if (!started || !Array.isArray(body)) return;
        spotifyAccounts = body.filter(c => c.type === "spotify" && !c.revoked);
    } catch {}
}

function spotifyMenu(): Equicord.UiMenuItem[] {
    return spotifyAccounts.map(account => {
        const checked = spotifyOverrides.get(account.id) ?? Boolean(account.show_activity);
        return {
            id: `vc-toggle-spotify-${account.id}`,
            label: spotifyAccounts.length === 1 ? "Share Spotify Activity" : `Share Spotify Activity (${account.name})`,
            checked,
            action() {
                spotifyOverrides.set(account.id, !checked);
                RestAPI.patch({ url: `/users/@me/connections/${account.type}/${account.id}`, body: { show_activity: !checked } })
                    .catch(() => spotifyOverrides.delete(account.id));
            },
        };
    });
}

async function openSpotifyMenu(): Promise<void> {
    if (spotifyAccounts.length) void loadSpotifyAccounts();
    else await loadSpotifyAccounts();
    if (started && removeSlot && spotifyAccounts.length) currentSlot().openMenu(BUTTON_ID, spotifyMenu);
}

function setGameActivity(enabled: boolean) {
    if (showGameActivity === enabled) return;
    showGameActivity = enabled;
    Storage.set(STORAGE_KEY, enabled);
    applyPresence();
    refreshButton();
}

function registerButton() {
    removeSlot?.();
    removeSlot = undefined;
    if (!started) return;
    removeSlot = currentSlot().add(BUTTON_ID, {
        ...buttonState(),
        onClick: () => setGameActivity(!showGameActivity),
        onContextMenu: () => {
            void openSpotifyMenu();
        },
    });
}

interface Connection {
    id: string;
    type: string;
    name?: string;
    revoked?: boolean;
    show_activity?: boolean;
}

definePlugin({
    name: "GameActivityToggle",
    description: "Adds a button next to the mic and deafen button to toggle game activity. Right click it to toggle Spotify activity.",
    tags: ["Activity", "Shortcuts"],
    authors: [Devs.Nuckyz, Devs.RuukuLada],
    isVencord: true,
    settings,

    start() {
        started = true;
        showGameActivity = Storage.get<boolean>(STORAGE_KEY, true);
        registerButton();
        void loadSpotifyAccounts();
        if (!showGameActivity) applyPresence();
    },

    stop() {
        started = false;
        removeSlot?.();
        removeSlot = undefined;
        if (!showGameActivity) {
            showGameActivity = true;
            applyPresence();
        }
        lastPresence = undefined;
        injectedPresence = undefined;
        spotifyAccounts = [];
        spotifyOverrides.clear();
    },

    gatewaySendBefore: {
        PRESENCE_UPDATE(data: Record<string, any>) {
            if (!Array.isArray(data?.activities)) return;
            if (JSON.stringify(data) === injectedPresence) {
                injectedPresence = undefined;
            } else {
                lastPresence = data;
            }
            if (!showGameActivity) return { ...data, activities: filterGames(data.activities) };
        },
    },
});
