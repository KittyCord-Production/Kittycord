import { Devs } from "@utils/constants";
import definePlugin from "@utils/types";

definePlugin({
    name: "NoMiddleClickPaste",
    description: "Disable Linux middle-click paste - Linux only",
    tags: ["Accessibility"],
    authors: [Devs.Darxoon],
    isVencord: true,

    gatewayBefore: {
        "equicord:mouseup": (e: Equicord.MouseEvent) => e.button === 1 ? false : undefined,
    },
});
