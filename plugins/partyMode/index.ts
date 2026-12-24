import { addKeyListener } from "@api/Keyboard";
import { draw, viewport } from "@api/Overlay";
import { definePluginSettings } from "@api/Settings";
import { Devs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

const Intensity = {
    Normal: 0,
    Better: 1,
    ProjectX: 2,
} as const;

const settings = definePluginSettings({
    superIntensePartyMode: {
        description: "Party intensity",
        type: OptionType.SELECT,
        options: [
            { label: "Normal", value: Intensity.Normal, default: true },
            { label: "Better", value: Intensity.Better },
            { label: "Project X", value: Intensity.ProjectX },
        ],
        restartNeeded: false,
    },
});

definePlugin({
    name: "PartyMode",
    description: "Allows you to use party mode cause the party never ends ✨",
    tags: ["Fun"],
    authors: [Devs.UwUDev],
    settings,
    start() {
        const pieces: { x: number; y: number; dx: number; dy: number; size: number; color: string }[] = [];
        const colors = ["#ff699a", "#ffda65", "#54e0ba", "#849cff"];
        let combo = 0, last = 0;
        addKeyListener("keydown", event => {
            if (event.ctrlKey || event.altKey || event.metaKey || event.key.length !== 1) return;
            const view = viewport();
            if (!view) return;
            const now = Date.now();
            combo = now - last > 1500 ? 1 : combo + 1;
            last = now;
            const level = settings.store.superIntensePartyMode;
            if (combo < (level === Intensity.Normal ? 5 : 1)) return;
            for (let i = 0; i < [5, 8, 15][level] && pieces.length < 512; i++) {
                pieces.push({
                    x: view.width / 2, y: view.height,
                    dx: Math.random() * 28 - 14, dy: -8 - Math.random() * 14,
                    size: [16, 12, 25][level], color: colors[Math.floor(Math.random() * colors.length)],
                });
            }
        }, { passive: true });
        setInterval(() => {
            if (!pieces.length) return;
            const view = viewport();
            if (!view) return;
            for (let i = pieces.length - 1; i >= 0; i--) {
                const piece = pieces[i];
                piece.x += piece.dx;
                piece.y += piece.dy;
                piece.dy += 1;
                if (piece.y > view.height) pieces.splice(i, 1);
            }
            draw(pieces);
        }, 33);
    },
});
