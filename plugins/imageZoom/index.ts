import { addContextMenuItem, updateContextMenuItem } from "@api/ContextMenu";
import { definePluginSettings } from "@api/Settings";
import { registerStyle } from "@api/Styles";
import { Devs } from "@utils/constants";
import { showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const ZOOM_MARKERS = [1, 5, 10, 20, 30, 40, 50] as const;
const SIZE_MARKERS = [50, 100, 250, 500, 750, 1000] as const;
const SPEED_MARKERS = [0.1, 0.5, 1, 2, 3, 4, 5] as const;

const cleanups: Array<() => void> = [];
let unregisterStyle: (() => void) | null = null;
let running = false;
let sessionZoom: number | null = null;
let sessionSize: number | null = null;

function getCurrentZoom(): number {
    return sessionZoom ?? (Number(settings.store.zoom) || 2);
}

function getCurrentSize(): number {
    return sessionSize ?? (Number(settings.store.size) || 100);
}

function nextMarker(current: number, markers: readonly number[]): number {
    for (const m of markers) {
        if (m > current + 1e-6) return m;
    }
    return markers[0];
}

function buildLensCss(): string {
    const size = Math.max(50, Math.min(1000, getCurrentSize()));
    const zoom = Math.max(1, Math.min(50, getCurrentZoom()));
    return `:root {
    --vc-imgzoom-size: ${size}px;
    --vc-imgzoom-zoom: ${zoom};
}
.vc-imgzoom-lens {
    position: absolute;
    inset: 0;
    z-index: 9999;
    border: 2px solid grey;
    margin: -2px;
    border-radius: ${settings.store.square ? "0" : "50%"};
    overflow: hidden;
    cursor: none;
    box-shadow: inset 0 0 10px 2px grey;
    filter: drop-shadow(0 0 2px grey);
    pointer-events: none;
}
.vc-imgzoom-square {
    border-radius: 0;
}
.vc-imgzoom-nearest-neighbor > .vc-imgzoom-image {
    image-rendering: pixelated;
}
.vc-image-metadata {
    position: absolute;
    top: 0;
    right: 0;
    background: rgb(0 0 0 / 60%);
    color: white;
    padding: 4px 8px;
    font-size: 12px;
    z-index: 10;
    pointer-events: none;
}
.vc-image-wrapper {
    position: relative;
    display: inline-block;
}`;
}

function refreshStyle() {
    if (!running) return;
    unregisterStyle?.();
    unregisterStyle = registerStyle("vc-image-zoom", buildLensCss());
}

function refreshMenuLabels() {
    if (!running) return;
    updateContextMenuItem("image-context", "vc-square", {
        label: `Square Lens (${settings.store.square ? "On" : "Off"})`,
    });
    updateContextMenuItem("image-context", "vc-nearest-neighbour", {
        label: `Nearest Neighbour (${settings.store.nearestNeighbour ? "On" : "Off"})`,
    });
    updateContextMenuItem("image-context", "vc-zoom", {
        label: `Zoom (${getCurrentZoom().toFixed(1)}x)`,
    });
    updateContextMenuItem("image-context", "vc-size", {
        label: `Lens Size (${Math.round(getCurrentSize())}px)`,
    });
    updateContextMenuItem("image-context", "vc-zoom-speed", {
        label: `Zoom Speed (${Number(settings.store.zoomSpeed).toFixed(1)}x)`,
    });
    refreshStyle();
}

const settings = definePluginSettings({
    saveZoomValues: {
        type: OptionType.BOOLEAN,
        description: "Whether to save zoom and lens size values",
        default: true,
    },
    invertScroll: {
        type: OptionType.BOOLEAN,
        description: "Invert scroll",
        default: true,
    },
    nearestNeighbour: {
        type: OptionType.BOOLEAN,
        description: "Use Nearest Neighbour Interpolation when scaling images",
        default: false,
        onChange: refreshMenuLabels,
    },
    square: {
        type: OptionType.BOOLEAN,
        description: "Make the lens square",
        default: false,
        onChange: refreshMenuLabels,
    },
    zoom: {
        description: "Zoom of the lens",
        type: OptionType.SLIDER,
        markers: ZOOM_MARKERS,
        stickToMarkers: false,
        default: 2,
        onChange() {
            sessionZoom = null;
            refreshMenuLabels();
        },
    },
    size: {
        description: "Radius / Size of the lens",
        type: OptionType.SLIDER,
        markers: SIZE_MARKERS,
        stickToMarkers: false,
        default: 100,
        onChange() {
            sessionSize = null;
            refreshMenuLabels();
        },
    },
    zoomSpeed: {
        description: "How fast the zoom / lens size changes",
        type: OptionType.SLIDER,
        markers: SPEED_MARKERS,
        stickToMarkers: false,
        default: 0.5,
        onChange: refreshMenuLabels,
    },
});

definePlugin({
    name: "ImageZoom",
    description: "Lets you zoom in to images and gifs. Use scroll wheel to zoom in and shift + scroll wheel to increase lens radius / size",
    tags: ["Media", "Utility"],
    authors: [Devs.Aria],
    isVencord: true,
    settings,

    start() {
        running = true;
        refreshStyle();
        cleanups.push(
            addContextMenuItem("image-context", {
                icon: "icons/GridSquare.svg",
                id: "vc-square",
                label: `Square Lens (${settings.store.square ? "On" : "Off"})`,
                onClick() {
                    settings.store.square = !settings.store.square;
                    refreshMenuLabels();
                    showToast?.(`ImageZoom: Square Lens ${settings.store.square ? "enabled" : "disabled"}`, "info");
                },
            }),
            addContextMenuItem("image-context", {
                icon: "icons/ImageSparkle.svg",
                id: "vc-nearest-neighbour",
                label: `Nearest Neighbour (${settings.store.nearestNeighbour ? "On" : "Off"})`,
                onClick() {
                    settings.store.nearestNeighbour = !settings.store.nearestNeighbour;
                    refreshMenuLabels();
                    showToast?.(`ImageZoom: Nearest Neighbour ${settings.store.nearestNeighbour ? "enabled" : "disabled"}`, "info");
                },
            }),
            addContextMenuItem("image-context", {
                icon: "icons/MagnifyingGlassPlus.svg",
                id: "vc-zoom",
                label: `Zoom (${getCurrentZoom().toFixed(1)}x)`,
                onClick() {
                    const next = nextMarker(getCurrentZoom(), ZOOM_MARKERS);
                    if (settings.store.saveZoomValues) {
                        sessionZoom = null;
                        settings.store.zoom = next;
                    } else {
                        sessionZoom = next;
                    }
                    refreshMenuLabels();
                    showToast?.(`ImageZoom: Zoom set to ${next}x`, "info");
                },
            }),
            addContextMenuItem("image-context", {
                icon: "icons/Maximize.svg",
                id: "vc-size",
                label: `Lens Size (${Math.round(getCurrentSize())}px)`,
                onClick() {
                    const next = nextMarker(getCurrentSize(), SIZE_MARKERS);
                    if (settings.store.saveZoomValues) {
                        sessionSize = null;
                        settings.store.size = next;
                    } else {
                        sessionSize = next;
                    }
                    refreshMenuLabels();
                    showToast?.(`ImageZoom: Lens Size set to ${next}px`, "info");
                },
            }),
            addContextMenuItem("image-context", {
                icon: "icons/Speedometer.svg",
                id: "vc-zoom-speed",
                label: `Zoom Speed (${Number(settings.store.zoomSpeed).toFixed(1)}x)`,
                onClick() {
                    const next = nextMarker(Number(settings.store.zoomSpeed) || 0.5, SPEED_MARKERS);
                    settings.store.zoomSpeed = next;
                    refreshMenuLabels();
                    showToast?.(`ImageZoom: Zoom Speed set to ${next}x`, "info");
                },
            }),
        );
    },

    stop() {
        running = false;
        sessionZoom = null;
        sessionSize = null;
        unregisterStyle?.();
        unregisterStyle = null;
        for (const off of cleanups.splice(0)) off();
    },
});
