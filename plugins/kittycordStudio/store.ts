import * as Storage from "@api/Storage";
import { registerStyle, unregisterStyle } from "@api/Styles";
import { API_URL } from "@utils/branding";
import { log } from "@utils/Logger";
import { showToast } from "@utils/native";

import { css, defaultFor, parseGalleryList, parseStoredTheme, type Base, type GalleryEntry } from "./palette";

const THEME_KEY = "theme";
const ON_KEY = "on";
const STYLE_ID = "kittycord-studio-theme";
const GALLERY_URL = `${API_URL}/themes/list?sort=top`;

export function saved(): Base {
    return parseStoredTheme(Storage.get<unknown>(THEME_KEY, null)) ?? defaultFor(false);
}

export function isOn(): boolean {
    return Storage.get<unknown>(ON_KEY, null) === "true";
}

export function showTheme(base: Base): string | null {
    unregisterStyle(STYLE_ID);
    try {
        registerStyle(STYLE_ID, css(base));
        return null;
    } catch (error) {
        return error instanceof Error ? error.message : String(error);
    }
}

export function applyTheme(base: Base): boolean {
    const error = showTheme(base);
    if (error !== null) {
        log.warn(error);
        showToast?.("Could not apply that theme.", "danger");
        return false;
    }
    Storage.set(THEME_KEY, JSON.stringify(base));
    Storage.set(ON_KEY, "true");
    return true;
}

export function turnOff() {
    unregisterStyle(STYLE_ID);
    Storage.set(ON_KEY, "false");
    showToast?.("Back to Discord's look.", "info");
}

export function clearTheme() {
    unregisterStyle(STYLE_ID);
}

export async function loadGallery(): Promise<GalleryEntry[] | null> {
    try {
        const response = await fetch(GALLERY_URL, { method: "GET" });
        if (response.status < 200 || response.status >= 300) return null;
        return parseGalleryList(await response.json<unknown>());
    } catch {
        return null;
    }
}
