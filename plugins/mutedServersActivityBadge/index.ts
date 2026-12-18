import { Devs } from "@utils/constants";
import definePlugin from "@utils/types";

definePlugin({
    name: "MutedServersActivityBadge",
    description: "Keeps the servers activity badge visible even when server is muted.",
    tags: ["Servers", "Appearance", "Activity", "Voice"],
    authors: [Devs.NiNoX],
    isVencord: true,
});
