import { addKeyListener, removeKeyListener } from "@api/Keyboard";
import { definePluginSettings } from "@api/Settings";
import { UserStore, VoiceStateStore } from "@api/Stores";
import { addSurfacePropsProvider } from "@api/SurfaceClasses";
import { EquicordDevs } from "@utils/constants";
import { log } from "@utils/Logger";
import { relaunch } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

let lastActivity = 0;
let intervalId: ReturnType<typeof setInterval> | null = null;
let removeMouseProvider: (() => void) | null = null;

const settings = definePluginSettings({
    isEnabled: {
        description: "Enable automatic restart after idle",
        type: OptionType.BOOLEAN,
        default: true,
    },
    idleMinutes: {
        description: "Minutes of inactivity before restarting (when not in VC)",
        type: OptionType.SLIDER,
        markers: [5, 10, 15, 30, 60, 120],
        stickToMarkers: false,
        default: 30,
    },
});

function onActivity() {
    lastActivity = Date.now();
}

definePlugin({
    name: "IdleAutoRestart",
    description: "Automatically restarts the client after being idle for a configurable amount of time, but avoids restarting while you are in VC.",
    tags: ["Utility"],
    authors: [EquicordDevs.SteelTech],
    settings,

    toolboxActions() {
        return {
            [settings.store.isEnabled ? "Disable Auto Idle Restart" : "Enable Auto Idle Restart"]() {
                settings.store.isEnabled = !settings.store.isEnabled;
            },
        };
    },

    gateway: {
        "equicord:wheel": onActivity,
    },

    start() {
        lastActivity = Date.now();

        removeMouseProvider = addSurfacePropsProvider("base", () => ({
            onMouseMoveCapture: onActivity,
            onMouseDownCapture: onActivity,
        }));
        addKeyListener("keydown", onActivity, { passive: true });

        if (intervalId) clearInterval(intervalId);
        intervalId = setInterval(() => {
            const meId = UserStore.getCurrentUser()?.id;
            if (!settings.store.isEnabled || (meId && VoiceStateStore.getVoiceStateForUser(meId)?.channel_id)) return;

            const idleMs = settings.store.idleMinutes * 60_000;
            if (Date.now() - lastActivity >= idleMs) {
                log.info("Idle timeout reached, reloading client");
                relaunch?.();
            }
        }, 30_000);
    },

    stop() {
        if (intervalId) {
            clearInterval(intervalId);
            intervalId = null;
        }

        removeMouseProvider?.();
        removeMouseProvider = null;
        removeKeyListener("keydown", onActivity);
    },
});
