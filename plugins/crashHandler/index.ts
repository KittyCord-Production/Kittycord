import * as DataStore from "@api/DataStore";
import { getCurrentNotice, popNotice } from "@api/Notices";
import { showNotification } from "@api/Notifications";
import { definePluginSettings } from "@api/Settings";
import { Devs } from "@utils/constants";
import { log } from "@utils/Logger";
import definePlugin, { OptionType } from "@utils/types";

const settings = definePluginSettings({
    attemptToPreventCrashes: {
        type: OptionType.BOOLEAN,
        description: "Whether to attempt to prevent Discord crashes.",
        default: true,
    },
    attemptToNavigateToHome: {
        type: OptionType.BOOLEAN,
        description: "Whether to attempt to navigate to the home when preventing Discord crashes.",
        default: false,
    },
});

let hasCrashedOnce = false;
let isRecovering = false;
let shouldAttemptRecover = true;
let cooldownTimer: number | undefined;
let recoverTimer: number | undefined;

function handlePreventCrash(): void {
    try {
        showNotification({
            color: "#eed202",
            title: "Discord has crashed!",
            body: "Attempting to recover...",
            noPersist: true,
        });
    } catch {
        // ignore notification errors during crash recovery
    }

    try {
        while (getCurrentNotice()) {
            popNotice();
        }
    } catch (err) {
        log.warn("CrashHandler: failed to clear notices", err);
    }

    if (settings.store.attemptToNavigateToHome) {
        try {
            void DataStore.del("KeepCurrentChannel_previousData");
        } catch (err) {
            log.warn("CrashHandler: failed to reset saved channel for home navigation", err);
        }
    }

    isRecovering = false;
}

function handleCrash(reason?: unknown): void {
    void DataStore.del("KeepCurrentChannel_previousData");

    if (reason !== undefined) {
        log.error("CrashHandler caught error:", reason);
    }

    if (isRecovering) return;
    isRecovering = true;

    recoverTimer = setTimeout(() => {
        recoverTimer = undefined;
        try {
            if (!shouldAttemptRecover) {
                try {
                    showNotification({
                        color: "#eed202",
                        title: "Discord has crashed!",
                        body: "Awn :( Discord has crashed two times rapidly, not attempting to recover.",
                        noPersist: true,
                    });
                } catch {
                    // ignore
                }
                isRecovering = false;
                return;
            }

            shouldAttemptRecover = false;
            if (cooldownTimer !== undefined) clearTimeout(cooldownTimer);
            cooldownTimer = setTimeout(() => {
                cooldownTimer = undefined;
                shouldAttemptRecover = true;
            }, 1000);
        } catch {
            // ignore
        }

        if (!hasCrashedOnce) {
            hasCrashedOnce = true;
        }

        try {
            if (settings.store.attemptToPreventCrashes) {
                handlePreventCrash();
            } else {
                isRecovering = false;
            }
        } catch (err) {
            isRecovering = false;
            log.error("CrashHandler: failed to handle crash", err);
        }
    }, 1);
}

definePlugin({
    name: "CrashHandler",
    description: "Utility plugin for handling and possibly recovering from crashes without a restart",
    tags: ["Utility", "Developers"],
    authors: [Devs.Nuckyz],
    isVencord: true,
    enabledByDefault: true,
    settings,

    start() {
        hasCrashedOnce = false;
        isRecovering = false;
        shouldAttemptRecover = true;
    },

    stop() {
        if (cooldownTimer !== undefined) {
            clearTimeout(cooldownTimer);
            cooldownTimer = undefined;
        }
        if (recoverTimer !== undefined) {
            clearTimeout(recoverTimer);
            recoverTimer = undefined;
        }
        isRecovering = false;
        shouldAttemptRecover = true;
    },

    gateway: {
        APP_CRASH(data: any) {
            handleCrash(data);
        },
    },
});
