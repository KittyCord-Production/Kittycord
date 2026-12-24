import { UserStore } from "@api/Stores";
import { Devs } from "@utils/constants";
import { setStreamerMode } from "@utils/native";
import definePlugin from "@utils/types";

function toggleStreamerMode({ stream_key }: { stream_key?: string; }, value: boolean) {
    const me = UserStore.getCurrentUser()?.id;
    if (!me || typeof stream_key !== "string" || !stream_key.endsWith(String(me))) return;

    setStreamerMode?.(value);
}

definePlugin({
    name: "StreamerModeOn",
    description: "Automatically enables streamer mode when you start streaming in Discord",
    authors: [Devs.IcedMarina],
    isVencord: true,
    tags: ["Privacy", "Utility"],
    gateway: {
        STREAM_CREATE: d => toggleStreamerMode(d, true),
        STREAM_DELETE: d => toggleStreamerMode(d, false),
    },
});
