import { Devs } from "@utils/constants";
import definePlugin from "@utils/types";

definePlugin({
    name: "F8Break",
    description: "Pause the client when you press F8 with DevTools (+ breakpoints) open.",
    tags: ["Developers", "Shortcuts"],
    authors: [Devs.lewisakura],
    isVencord: true,
});
