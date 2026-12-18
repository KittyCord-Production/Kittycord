import { addUserAreaButton, updateUserAreaButton } from "@api/UserArea";
import { EquicordDevs } from "@utils/constants";
import { log } from "@utils/Logger";
import { setMicLoopback } from "@utils/native";
import definePlugin from "@utils/types";

const SLOT_ID = "mic-loopback-tester";
let removeButton: (() => void) | undefined;
let testing = false;
let unavailableLogged = false;

function syncButton(): void {
    updateUserAreaButton(SLOT_ID, {
        slash: !testing,
        redGlow: !testing,
    });
}

definePlugin({
    name: "MicLoopbackTester",
    description: "Adds mic loopback test icon to the user panel",
    tags: ["Utility", "Voice"],
    authors: [EquicordDevs.benjii],

    start() {
        testing = false;
        removeButton = addUserAreaButton(SLOT_ID, {
            icon: "icons/VoiceNormal.svg",
            tooltip: "Mic Test Loopback",
            slash: true,
            redGlow: true,
            onClick() {
                if (!setMicLoopback?.(!testing)) {
                    if (!unavailableLogged) log.warn("Mic loopback is not available on this build.");
                    unavailableLogged = true;
                    return;
                }
                testing = !testing;
                syncButton();
            },
        });
    },

    stop() {
        if (testing) setMicLoopback?.(false);
        testing = false;
        removeButton?.();
        removeButton = undefined;
    },
});
