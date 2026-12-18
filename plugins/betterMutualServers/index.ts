import { registerStyle } from "@api/Styles";
import { EquicordDevs } from "@utils/constants";
import definePlugin from "@utils/types";

const STYLE_CSS = `
.vc-bms-line {
    display: flex;
    align-items: center;
    gap: 8px;
    min-width: 0;
    color: var(--text-muted);
}
.vc-bms-role {
    display: flex;
    align-items: center;
    gap: 4px;
    min-width: 0;
}
.vc-bms-dot {
    flex-shrink: 0;
    width: 8px;
    height: 8px;
    border-radius: 50%;
    background-color: var(--text-muted);
}
`;

const cleanups: (() => void)[] = [];

definePlugin({
    name: "BetterMutualServers",
    description: "Shows roles and join dates in the Mutual Servers list.",
    tags: ["Roles", "Servers"],
    authors: [EquicordDevs.Z1xus],

    start() {
        cleanups.push(
            registerStyle("better-mutual-servers", STYLE_CSS),
        );
    },

    stop() {
        while (cleanups.length) cleanups.pop()?.();
    },
});
