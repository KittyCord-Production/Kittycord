import { Devs } from "@utils/constants";
import definePlugin from "@utils/types";

definePlugin({
    name: "NormalizeMessageLinks",
    description: "Strip canary/ptb from message links",
    authors: [Devs.bb010g],
    tags: ["Chat"],
});
