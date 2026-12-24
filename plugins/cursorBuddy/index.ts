import { draw, viewport } from "@api/Overlay";
import { definePluginSettings, migratePluginSettings } from "@api/Settings";
import { Devs, EquicordDevs } from "@utils/constants";
import definePlugin, { OptionType } from "@utils/types";

function normalizeHex(raw: string, fallback: string): string {
    const trimmed = raw.trim();
    if (/^#[0-9a-f]{6}$/i.test(trimmed)) return trimmed.toUpperCase();
    if (/^[0-9a-f]{6}$/i.test(trimmed)) return `#${trimmed.toUpperCase()}`;
    return fallback;
}

const settings = definePluginSettings({
    buddy: {
        description: "Pick a cursor buddy",
        type: OptionType.SELECT,
        options: [
            { label: "Oneko", value: "oneko", default: true },
            { label: "Fatass Horse", value: "fathorse" },
        ],
    },
    speed: {
        description: "Speed of your buddy",
        type: OptionType.NUMBER,
        default: 10,
        isValid: (value: number) => value >= 0 || "Speed must be bigger than 0",
    },
    fps: {
        description: "Framerate of your buddy",
        type: OptionType.NUMBER,
        default: 24,
        isValid: (value: number) => value > 0 || "Framerate must be bigger than 0",
    },
    onekoSection: {
        type: OptionType.COMPONENT,
        description: "Oneko settings section",
        render(): Equicord.UiNode {
            return {
                type: "stack",
                gap: 6,
                children: [
                    { type: "heading", title: "Oneko" },
                    { type: "divider" },
                ],
            };
        },
    },
    onekoColorSettings: {
        type: OptionType.COMPONENT,
        description: "Oneko fur and outline colors",
        render(): Equicord.UiNode {
            return {
                type: "stack",
                gap: 8,
                children: [
                    {
                        type: "row",
                        gap: 12,
                        children: [
                            { type: "text", text: "Fur Color", size: 13, weight: 600, color: "muted", width: 120 },
                            {
                                type: "input",
                                id: "oneko-fur",
                                value: settings.store.furColor,
                                placeholder: "#FFFFFF",
                                action: "set-fur",
                            },
                        ],
                    },
                    {
                        type: "row",
                        gap: 12,
                        children: [
                            { type: "text", text: "Outline Color", size: 13, weight: 600, color: "muted", width: 120 },
                            {
                                type: "input",
                                id: "oneko-outline",
                                value: settings.store.outlineColor,
                                placeholder: "#000000",
                                action: "set-outline",
                            },
                        ],
                    },
                ],
            };
        },
        onAction(action: string, value?: string) {
            if (action === "set-fur" && typeof value === "string") {
                settings.store.furColor = normalizeHex(value, "#FFFFFF");
            }
            if (action === "set-outline" && typeof value === "string") {
                settings.store.outlineColor = normalizeHex(value, "#000000");
            }
        },
    },
    furColor: {
        description: "Fur hex color for Oneko",
        type: OptionType.STRING,
        default: "#FFFFFF",
        hidden: true,
        disabled() { return this.store.buddy !== "oneko"; },
    },
    outlineColor: {
        description: "Outline hex color for Oneko",
        type: OptionType.STRING,
        default: "#000000",
        hidden: true,
        disabled() { return this.store.buddy !== "oneko"; },
    },
    fathorseSection: {
        type: OptionType.COMPONENT,
        description: "Fatass Horse settings section",
        render(): Equicord.UiNode {
            return {
                type: "stack",
                gap: 6,
                children: [
                    { type: "heading", title: "Fatass Horse" },
                    { type: "divider" },
                ],
            };
        },
    },
    size: {
        description: "Size of the fatass horse",
        type: OptionType.NUMBER,
        default: 120,
        isValid: (value: number) => value > 0 || "Size must be bigger than 0",
        disabled() { return this.store.buddy !== "fathorse"; },
    },
    fade: {
        description: "If the horse should fade when the cursor is near",
        type: OptionType.BOOLEAN,
        default: true,
        disabled() { return this.store.buddy !== "fathorse"; },
    },
    freeroam: {
        description: "If the horse should roam freely when idle",
        type: OptionType.BOOLEAN,
        default: true,
        disabled() { return this.store.buddy !== "fathorse"; },
    },
    shake: {
        description: "If the horse should shake the window when it's walking",
        type: OptionType.BOOLEAN,
        default: false,
        disabled() { return this.store.buddy !== "fathorse"; },
    },
});

migratePluginSettings("CursorBuddy", "Oneko", "oneko");

definePlugin({
    name: "CursorBuddy",
    description: "Adds a sprite that follows your cursor.",
    tags: ["Appearance", "Customisation", "Fun"],
    authors: [Devs.Ven, Devs.adryd, EquicordDevs.nexpid, EquicordDevs.ZcraftElite],
    settings,
    start() {
        const cat = [
            [[3, 0], [3, 1]], [[5, 1], [5, 2]], [[6, 3], [7, 2]], [[5, 3], [6, 1]],
            [[4, 2], [4, 3]], [[1, 0], [1, 1]], [[1, 2], [1, 3]], [[0, 2], [0, 3]],
        ];
        let x = 16, y = 16, targetX = 0, targetY = 0;
        let mouseX = -1, mouseY = -1, lastMove = 0, nextMove = 0, frame = 0;
        let last = 0;
        setInterval(() => {
            const now = Date.now();
            if (now - last < 1000 / settings.store.fps) return;
            const view = viewport();
            if (!view) return;
            last = now;
            const horse = settings.store.buddy === "fathorse";
            const size = horse ? Math.min(settings.store.size, 512) : 32;
            if (mouseX !== view.x || mouseY !== view.y) {
                targetX = mouseX = view.x;
                targetY = mouseY = view.y;
                lastMove = now;
            }
            const roaming = horse && settings.store.freeroam && now - lastMove > 9000;
            if (roaming && now >= nextMove) {
                targetX = Math.random() * view.width;
                targetY = Math.random() * view.height;
                nextMove = now + 3000;
            }
            const dx = targetX - x, dy = targetY - y;
            const distance = Math.hypot(dx, dy);
            const speed = Math.min(settings.store.speed, roaming ? 12 : distance);
            const moving = distance > Math.max(speed, horse ? size * 0.7 : 16);
            const direction = (Math.round(Math.atan2(dy, dx) * 4 / Math.PI) + 8) % 8;
            frame = moving ? frame + 1 : 0;
            if (moving && (!horse || frame % 2 || distance > Math.hypot(view.width, view.height) / 2)) {
                x += dx * speed / distance;
                y += dy * speed / distance;
            }
            x = Math.max(size / 2, Math.min(view.width - size / 2, x));
            y = Math.max(size / 2, Math.min(view.height - size / 2, y));
            const [column, row] = moving ? cat[direction][frame % 2] : [3, 3];
            draw([{
                x: x - size / 2, y: y - size / 2, size,
                opacity: horse && settings.store.fade && Math.hypot(x - mouseX, y - mouseY) < size * 0.6 ? 0.3 : 1,
                sprite: horse ? {
                    url: "https://raw.githubusercontent.com/nexpid/fatass-horse/08bc4042750d5f995c55327f7b6c6710158f5263/sheet.png",
                    columns: 9, rows: 8, column: frame % 9, row: direction,
                } : {
                    url: "https://raw.githubusercontent.com/adryd325/oneko.js/5281d057c4ea9bd4f6f997ee96ba30491aed16c0/oneko.gif",
                    columns: 8, rows: 4, column, row,
                },
            }]);
        }, 16);
    },
});
