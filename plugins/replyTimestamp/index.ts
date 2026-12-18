import { registerStyle } from "@api/Styles";
import { Devs } from "@utils/constants";
import definePlugin from "@utils/types";

let removeStyle: (() => void) | null = null;

definePlugin({
    name: "ReplyTimestamp",
    description: "Shows a timestamp on replied-message previews",
    tags: ["Chat", "Appearance"],
    authors: [Devs.Kyuuhachi],
    isVencord: true,

    start() {
        removeStyle = registerStyle(
            "vc-reply-timestamp",
            ".vc-reply-timestamp { margin-inline-end: 0.5rem; width: unset !important; }",
        );
    },

    stop() {
        removeStyle?.();
        removeStyle = null;
    },
});
