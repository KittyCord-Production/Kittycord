import { definePluginSettings } from "@api/Settings";
import { getUserSetting, onUserSettingsChange } from "@api/UserSettings";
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

type SteamStatusValue = (typeof SteamStatus)[keyof typeof SteamStatus];

let lastSynced = "";
let stopSettingsListener: (() => void) | null = null;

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

function mapDiscordStatus(discordStatus: string): SteamStatusValue | "" {
    switch (discordStatus) {
        case "online": return settings.store.onlineStatus as SteamStatusValue;
        case "idle": return settings.store.idleStatus as SteamStatusValue;
        case "dnd": return settings.store.dndStatus as SteamStatusValue;
        case "invisible": return settings.store.invisibleStatus as SteamStatusValue;
        default: return "";
    }
}

function syncToSteam(discordStatus: string, showCurrentGame?: boolean): void {
    const activityHidden = showCurrentGame === false
        || (showCurrentGame === undefined && getUserSetting<boolean>("show_current_game", true) === false);

    let target: SteamStatusValue | "";
    if (settings.store.goInvisibleIfActivityIsHidden && activityHidden) {
        target = SteamStatus.Invisible;
    } else {
        target = mapDiscordStatus(discordStatus);
    }

    if (!target || target === SteamStatus.None || target === lastSynced) return;
    lastSynced = target;
    openExternal?.(`steam://friends/status/${target}`);
}

definePlugin({
    name: "SteamStatusSync",
    description: "Sync your status to Steam! (Online, Away, Invisible, or Offline.)",
    tags: ["Activity", "Appearance", "Customisation"],
    authors: [Devs.niko],
    settings,

    start() {
        stopSettingsListener = onUserSettingsChange(data => {
            if (!data || typeof data !== "object") return;
            const status = typeof data.status === "string" ? data.status : getUserSetting<string>("status", "");
            const showGame = typeof data.show_current_game === "boolean" ? data.show_current_game : undefined;
            if (status || showGame !== undefined) {
                syncToSteam(status, showGame);
            }
        });
    },

    stop() {
        stopSettingsListener?.();
        stopSettingsListener = null;
        lastSynced = "";
    },

    gateway: {
        SESSIONS_REPLACE(data: { status?: string }[] | { sessions?: { status?: string }[] }) {
            const sessions = Array.isArray(data) ? data : data?.sessions;
            const st = Array.isArray(sessions) && typeof sessions[0]?.status === "string" ? sessions[0].status : "";
            if (st) syncToSteam(st);
        },
    },

    gatewaySend: {
        PRESENCE_UPDATE(d: Record<string, any>) {
            const st = typeof d?.status === "string" ? d.status : "";
            if (st) syncToSteam(st);
        },
    },
});
