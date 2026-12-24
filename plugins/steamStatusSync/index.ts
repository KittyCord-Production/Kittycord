import { definePluginSettings } from "@api/Settings";
import { getUserSettingLazy } from "@api/UserSettings";
import { Devs } from "@utils/constants";
import { openExternal } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const SteamStatus = {
    Online: "online",
    Away: "away",
    Invisible: "invisible",
    Offline: "offline",
    None: "none",
} as const;

const Status = getUserSettingLazy<string>("status", "status");
const ShowCurrentGame = getUserSettingLazy<boolean>("status", "showCurrentGame");
let lastStatus: string;
let lastShowGame: boolean;

const settings = definePluginSettings({
    onlineStatus: {
        type: OptionType.SELECT,
        description: "Steam status when on Online",
        options: [
            { label: "Online", value: SteamStatus.Online, default: true },
            { label: "Away", value: SteamStatus.Away },
            { label: "Invisible", value: SteamStatus.Invisible },
            { label: "Offline (Disconnect Steam Chat)", value: SteamStatus.Offline },
            { label: "Disabled", value: SteamStatus.None },
        ],
    },
    idleStatus: {
        type: OptionType.SELECT,
        description: "Steam status when on Idle",
        options: [
            { label: "Online", value: SteamStatus.Online },
            { label: "Away", value: SteamStatus.Away, default: true },
            { label: "Invisible", value: SteamStatus.Invisible },
            { label: "Offline (Disconnect Steam Chat)", value: SteamStatus.Offline },
            { label: "Disabled", value: SteamStatus.None },
        ],
    },
    dndStatus: {
        type: OptionType.SELECT,
        description: "Steam status when on Do Not Disturb",
        options: [
            { label: "Online", value: SteamStatus.Online },
            { label: "Away", value: SteamStatus.Away },
            { label: "Invisible", value: SteamStatus.Invisible },
            { label: "Offline (Disconnect Steam Chat)", value: SteamStatus.Offline },
            { label: "Disabled", value: SteamStatus.None, default: true },
        ],
    },
    invisibleStatus: {
        type: OptionType.SELECT,
        description: "Steam status when on Invisible",
        options: [
            { label: "Online", value: SteamStatus.Online },
            { label: "Away", value: SteamStatus.Away },
            { label: "Invisible", value: SteamStatus.Invisible, default: true },
            { label: "Offline (Disconnect Steam Chat)", value: SteamStatus.Offline },
            { label: "Disabled", value: SteamStatus.None },
        ],
    },
    goInvisibleIfActivityIsHidden: {
        type: OptionType.BOOLEAN,
        description: "Always go invisible if hiding game activity on Discord",
        default: false,
    },
});

function rememberStatus() {
    lastStatus = Status.getSetting();
    lastShowGame = ShowCurrentGame.getSetting();
}

definePlugin({
    name: "SteamStatusSync",
    description: "Sync your status to Steam! (Online, Away, Invisible, or Offline.)",
    tags: ["Activity", "Appearance", "Customisation"],
    authors: [Devs.niko],
    settings,

    start: rememberStatus,

    gateway: {
        READY: rememberStatus,
        USER_SETTINGS_PROTO_UPDATE() {
            const previousStatus = lastStatus;
            const previousShowGame = lastShowGame;
            rememberStatus();
            if (lastStatus === previousStatus && lastShowGame === previousShowGame) return;
            if (lastStatus !== "online" && lastStatus !== "idle" && lastStatus !== "invisible" && lastStatus !== "dnd") return;
            const target = settings.store.goInvisibleIfActivityIsHidden && lastShowGame === false
                ? SteamStatus.Invisible
                : settings.store[`${lastStatus}Status`];
            if (target !== SteamStatus.None) openExternal?.(`steam://friends/status/${target}`);
        },
    },
});
