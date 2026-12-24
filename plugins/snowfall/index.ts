import { draw, viewport } from "@api/Overlay";
import { definePluginSettings } from "@api/Settings";
import { WindowStore } from "@api/Stores";
import { EquicordDevs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

const settings = definePluginSettings({
    typeOfSnow: {
        description: "Change the type of snow displayed (Affects performance).",
        type: OptionType.SELECT,
        options: [
            { label: "Solid (Highest Performance)", value: "solid" },
            { label: "Text (Medium Performance)", value: "text", default: true },
            { label: "Image (Lowest Performance)", value: "image" },
        ],
    },
    maxSize: {
        description: "Maximum snowflake size",
        type: OptionType.SLIDER,
        default: 30,
        markers: [10, 20, 30, 40, 50],
    },
    speed: {
        description: "Snowfall speed (higher = faster fall)",
        type: OptionType.SLIDER,
        default: 50,
        markers: [50, 100, 200, 300, 400, 500],
    },
    flakesPerSecond: {
        description: "Snowflakes per second (higher = denser snowfall)",
        type: OptionType.SLIDER,
        default: 5,
        markers: [1, 5, 10, 20, 40, 60],
        min: 1,
        max: 60,
    },
});

definePlugin({
    name: "Snowfall",
    description: "Let it snow on Discord",
    tags: ["Appearance"],
    authors: [EquicordDevs.ZcraftElite, EquicordDevs.square],
    settings,
    settingsAboutComponent(): Equicord.UiNode {
        return {
            type: "stack",
            gap: 8,
            children: [
                { type: "heading", title: "Information" },
                { type: "text", text: "This plugin adds a christmas-y snowfall effect on top of Discord's interface. You can change the type of snow in the settings below." },
                { type: "text", text: "NOTE: While on most computers this plugin will not impact performance any more than your average Kittycord extension, it may cause some lag on lower end systems." },
            ],
        };
    },
    start() {
        const flakes: { x: number; drift: number; size: number; opacity: number; progress: number }[] = [];
        let last = Date.now();
        let due = 0;
        setInterval(() => {
            const now = Date.now();
            const elapsed = Math.min(now - last, 100);
            last = now;
            const view = viewport();
            if (!view) return;
            const { width, height } = view;
            const { typeOfSnow, maxSize, speed, flakesPerSecond } = settings.store;
            if (WindowStore.isFocused()) due += elapsed * flakesPerSecond / 1000;
            while (due >= 1 && flakes.length < 512) {
                flakes.push({
                    x: Math.random(), drift: Math.random() * 200 - 100,
                    size: 10 + Math.random() * (maxSize - 10),
                    opacity: 0.5 + Math.random() / 2, progress: 0,
                });
                due--;
            }
            due %= 1;
            for (const flake of flakes) flake.progress += elapsed * speed / (500 * height);
            while (flakes[0]?.progress >= 1) flakes.shift();
            draw(flakes.map(({ x, drift, size, opacity, progress }) => ({
                x: x * (width - size) + drift * progress,
                y: progress * (height + 2 * size) - 2 * size,
                size, opacity: opacity * (1 - progress), round: true,
                text: typeOfSnow === "solid" ? undefined : "❄",
            })));
        }, 33);
    },
});
