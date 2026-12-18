import { definePluginSettings } from "@api/Settings";
import { Devs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

const settings = definePluginSettings({
    notificationVolume: {
        type: OptionType.SLIDER,
        description: "Notification volume",
        markers: [0, 25, 50, 75, 100],
        stickToMarkers: false,
        default: 100,
    },
});

definePlugin({
    name: "NotificationVolume",
    description: "Save your ears and set a separate volume for notifications and in-app sounds",
    tags: ["Notifications", "Voice"],
    authors: [Devs.philipbry],
    isVencord: true,
    settings,

    audioProcessor(data) {
        data.volume *= settings.store.notificationVolume / 100;
    },
});
