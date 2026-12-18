import { Devs } from "@utils/constants";
import definePlugin from "@utils/types";

definePlugin({
    name: "NoUnblockToJump",
    description: "Allows you to jump to messages of blocked or ignored users and likely spammers without unblocking them",
    tags: ["Utility"],
    authors: [Devs.Rini],
    isVencord: true,
});
