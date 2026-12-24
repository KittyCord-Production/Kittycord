import { Devs } from "@utils/constants";
import definePlugin from "@utils/types";

definePlugin({
    name: "ReplyTimestamp",
    description: "Shows a timestamp on replied-message previews",
    tags: ["Chat", "Appearance"],
    authors: [Devs.Kyuuhachi],
    isVencord: true,
});
