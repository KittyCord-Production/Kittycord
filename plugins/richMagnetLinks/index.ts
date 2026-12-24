import { addMessageAccessory, removeMessageAccessory } from "@api/MessageAccessories";
import { EquicordDevs } from "@utils/constants";
import definePlugin from "@utils/types";

const MAGNET_RE = /magnet:\?\S+/g;

definePlugin({
    name: "RichMagnetLinks",
    description: "Renders magnet links like message links",
    authors: [EquicordDevs.cassie, EquicordDevs.mochienya, EquicordDevs.secp192k1],
    tags: ["Appearance", "Chat"],

    start() {
        addMessageAccessory("RichMagnetLinks", ({ message }) => {
            if (typeof message.content !== "string") return null;
            const links: string[] = message.content.match(MAGNET_RE) ?? [];
            if (!links.length) return null;
            return {
                type: "row" as const,
                gap: 4,
                wrap: true,
                children: links.map(link => {
                    let filename = "unknown filename";
                    try {
                        const dn = new URLSearchParams(link.split("?")[1]).get("dn");
                        if (dn) filename = decodeURIComponent(dn.replace(/\+/g, " "));
                    } catch {}
                    return {
                        type: "row" as const,
                        gap: 4,
                        align: "center" as const,
                        paddingX: 2,
                        radius: 3,
                        background: "#5865f24d",
                        children: [
                            { type: "icon" as const, icon: "icons/Link.svg", size: 14 },
                            { type: "text" as const, text: filename, weight: 500 },
                        ],
                    };
                }),
            };
        });
    },

    stop() {
        removeMessageAccessory("RichMagnetLinks");
    },
});
