import { addHeaderBarButton, openHeaderBarButtonMenu, updateHeaderBarButton } from "@api/HeaderBar";
import { RestAPI } from "@api/RestAPI";
import { definePluginSettings, Settings } from "@api/Settings";
import { addUserAreaButton, openUserAreaButtonMenu, updateUserAreaButton } from "@api/UserArea";
import { getUserSettingLazy, onUserSettingsChange } from "@api/UserSettings";
import { Devs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

const ShowCurrentGame = getUserSettingLazy<boolean>("status", "showCurrentGame")!;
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
let removeSettingsListener: (() => void) | undefined;
let spotifyAccounts: Connection[] = [];
const spotifyOverrides = new Map<string, boolean>();

function currentSlot() {
    return settings.store.location === "TOOLBOX"
        ? { add: addHeaderBarButton, update: updateHeaderBarButton, openMenu: openHeaderBarButtonMenu }
        : { add: addUserAreaButton, update: updateUserAreaButton, openMenu: openUserAreaButtonMenu };
}

function buttonState() {
    const showGameActivity = ShowCurrentGame.getSetting() !== false;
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

function registerButton() {
    removeSlot?.();
    removeSlot = undefined;
    if (!started) return;
    removeSlot = currentSlot().add(BUTTON_ID, {
        ...buttonState(),
        onClick: () => {
            void ShowCurrentGame.updateSetting(old => old === false);
        },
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
        registerButton();
        removeSettingsListener = onUserSettingsChange(refreshButton);
        void loadSpotifyAccounts();
    },

    stop() {
        started = false;
        removeSlot?.();
        removeSlot = undefined;
        removeSettingsListener?.();
        removeSettingsListener = undefined;
        spotifyAccounts = [];
        spotifyOverrides.clear();
    },
});
