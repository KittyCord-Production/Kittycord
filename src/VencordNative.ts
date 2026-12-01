/*
 * Vencord, a Discord client mod
 * Copyright (c) 2023 Vendicated and contributors
 * SPDX-License-Identifier: GPL-3.0-or-later
 */

import type { Settings } from "@api/Settings";
import type { CspRequestResult } from "@main/csp/manager";
import type { CustomPluginFile } from "@main/customPlugins";
import type { PluginIpcMappings } from "@main/ipcPlugins";
import type { UserThemeHeader } from "@main/themes";
import type { StoredChangelog } from "@main/updater/common";
import { IpcEvents } from "@shared/IpcEvents";
import type { IpcRes } from "@utils/types";
import { ipcRenderer } from "electron/renderer";

export function invoke<T = any>(event: IpcEvents, ...args: any[]) {
    return ipcRenderer.invoke(event, ...args) as Promise<T>;
}

export function sendSync<T = any>(event: IpcEvents, ...args: any[]) {
    return ipcRenderer.sendSync(event, ...args) as T;
}

const PluginHelpers = {} as Record<string, Record<string, (...args: any[]) => Promise<any>>>;
const pluginIpcMap = sendSync<PluginIpcMappings>(IpcEvents.GET_PLUGIN_IPC_METHOD_MAP);

for (const [plugin, methods] of Object.entries(pluginIpcMap)) {
    const map = PluginHelpers[plugin] = {};
    for (const [methodName, method] of Object.entries(methods)) {
        map[methodName] = (...args: any[]) => invoke(method as IpcEvents, ...args);
    }
}

export default {
    themes: {
        uploadTheme: async (fileName: string, fileData: string): Promise<void> => {
            throw new Error("uploadTheme is WEB only");
        },
        deleteTheme: async (fileName: string): Promise<void> => {
            throw new Error("deleteTheme is WEB only");
        },
        getThemesList: () => invoke<Array<UserThemeHeader>>(IpcEvents.GET_THEMES_LIST),
        getThemeData: (fileName: string) => invoke<string | undefined>(IpcEvents.GET_THEME_DATA, fileName),
        getSystemValues: () => invoke<Record<string, string>>(IpcEvents.GET_THEME_SYSTEM_VALUES),

        openFolder: () => invoke<void>(IpcEvents.OPEN_THEMES_FOLDER),
    },

    customPlugins: {
        getAll: () => sendSync<CustomPluginFile[]>(IpcEvents.GET_CUSTOM_PLUGINS),

        openFolder: () => invoke<void>(IpcEvents.OPEN_CUSTOM_PLUGINS_FOLDER),
    },

    updater: {
        getUpdates: (channel?: string) => invoke<IpcRes<Record<"hash" | "author" | "message", string>[]>>(IpcEvents.GET_UPDATES, channel),
        update: (channel?: string) => invoke<IpcRes<boolean>>(IpcEvents.UPDATE, channel),
        rebuild: () => invoke<IpcRes<boolean>>(IpcEvents.BUILD),
        getRepo: () => invoke<IpcRes<string>>(IpcEvents.GET_REPO),
    },

    settings: {
        get: () => sendSync<Settings>(IpcEvents.GET_SETTINGS),
        set: (settings: Settings, pathToNotify?: string) => invoke<void>(IpcEvents.SET_SETTINGS, settings, pathToNotify),
        getSettingsDir: () => invoke<string>(IpcEvents.GET_SETTINGS_DIR),

        openFolder: () => invoke<void>(IpcEvents.OPEN_SETTINGS_FOLDER),
    },

    quickCss: {
        get: () => invoke<string>(IpcEvents.GET_QUICK_CSS),
        set: (css: string) => invoke<void>(IpcEvents.SET_QUICK_CSS, css),

        addChangeListener(cb: (newCss: string) => void) {
            ipcRenderer.on(IpcEvents.QUICK_CSS_UPDATE, (_, css) => cb(css));
        },

        addThemeChangeListener(cb: () => void) {
            ipcRenderer.on(IpcEvents.THEME_UPDATE, () => cb());
        },

        openFile: () => invoke<void>(IpcEvents.OPEN_QUICKCSS),
        openEditor: () => invoke<void>(IpcEvents.OPEN_MONACO_EDITOR),
        getEditorTheme: () => sendSync<string>(IpcEvents.GET_MONACO_THEME),
    },

    native: {
        getVersions: () => process.versions as Partial<NodeJS.ProcessVersions>,
        supportsWindowsMaterial: () => sendSync<boolean>(IpcEvents.SUPPORTS_WINDOWS_MATERIAL),
        openExternal: (url: string) => invoke<void>(IpcEvents.OPEN_EXTERNAL, url),
        getRendererCss: () => invoke<string>(IpcEvents.GET_RENDERER_CSS),
        onRendererCssUpdate: (cb: (newCss: string) => void) => {
            if (!IS_DEV) return;

            ipcRenderer.on(IpcEvents.RENDERER_CSS_UPDATE, (_e, newCss: string) => cb(newCss));
        }
    },

    csp: {
        /**
         * Note: Only supports full explicit matches, not wildcards.
         *
         * If `*.example.com` is allowed, `isDomainAllowed("https://sub.example.com")` will return false.
         */
        isDomainAllowed: (url: string, directives: string[]) => invoke<boolean>(IpcEvents.CSP_IS_DOMAIN_ALLOWED, url, directives),
        removeOverride: (url: string) => invoke<boolean>(IpcEvents.CSP_REMOVE_OVERRIDE, url),
        requestAddOverride: (url: string | string[], directives: string[], callerName: string) =>
            invoke<CspRequestResult>(IpcEvents.CSP_REQUEST_ADD_OVERRIDE, url, directives, callerName),
    },

    tray: {
        setUpdateState: (available: boolean) => ipcRenderer.send(IpcEvents.SET_TRAY_UPDATE_STATE, available),
        onCheckUpdates: (cb: () => void) => { ipcRenderer.on(IpcEvents.TRAY_CHECK_UPDATES, cb); },
        onRepair: (cb: () => void) => { ipcRenderer.on(IpcEvents.TRAY_REPAIR, cb); },
        repairHost: () => invoke<boolean>(IpcEvents.REPATCH_HOST),
    },

    kittycordTelemetry: {
        getConsent: () => invoke<{ consent: boolean | null; endpointConfigured: boolean; }>(IpcEvents.GET_TELEMETRY_CONSENT),
        setConsent: (consent: boolean) => invoke<void>(IpcEvents.SET_TELEMETRY_CONSENT, consent),
    },

    kittycordCrash: {
        getConsent: () => invoke<{ consent: boolean | null; endpointConfigured: boolean; }>(IpcEvents.GET_CRASH_CONSENT),
        setConsent: (consent: boolean) => invoke<void>(IpcEvents.SET_CRASH_CONSENT, consent),
        report: (payload: { message: string; stack?: string; plugin?: string; }) => invoke<void>(IpcEvents.REPORT_CRASH, payload),
    },

    kittycordDeepLinks: {
        onLink: (cb: (action: { kind: string; value: string; }) => void) => {
            const listener = (_: unknown, action: { kind: string; value: string; }) => cb(action);
            ipcRenderer.on(IpcEvents.DEEP_LINK, listener);
            return () => { ipcRenderer.off(IpcEvents.DEEP_LINK, listener); };
        },
        poll: () => invoke<{ kind: string; value: string; } | null>(IpcEvents.DEEP_LINK_POLL),
    },

    kittycordShare: {
        getConsent: () => invoke<{ consent: boolean | null; endpointConfigured: boolean; }>(IpcEvents.GET_SHARE_CONSENT),
        setConsent: (consent: boolean) => invoke<void>(IpcEvents.SET_SHARE_CONSENT, consent),
        register: (id: string) => invoke<void>(IpcEvents.SHARE_REGISTER, id),
        unregister: (id: string) => invoke<void>(IpcEvents.SHARE_UNREGISTER, id),
        friendsCheck: (ids: string[]) => invoke<string[]>(IpcEvents.SHARE_FRIENDS_CHECK, ids),
    },

    kittycordPrivacy: {
        getRequestLog: () => invoke<{
            entries: { at: number; kind: string; method: string; host: string; path: string; status: number; bytesOut: number; purpose: string; plugin: string | null; }[];
            totals: Record<string, number>;
        }>(IpcEvents.GET_REQUEST_LOG),
        clearRequestLog: () => invoke<void>(IpcEvents.CLEAR_REQUEST_LOG),
    },

    kittycordBuild: {
        get: () => invoke<import("./main/buildInfo").BuildInfo>(IpcEvents.GET_BUILD_INFO),
    },

    kittycordChangelog: {
        getLast: () => invoke<StoredChangelog | null>(IpcEvents.GET_LAST_CHANGELOG),
    },

    kittycordBadges: {
        getBadges: () => invoke<{ id: string; emoji: string; label: string; slot: number; link: string | null; }[]>(IpcEvents.GET_CUSTOM_BADGES),
        setBadge: (id: string, emoji: string, label: string, slot: number, link: string | undefined, auth: string) => invoke<{ ok: boolean; error?: string; }>(IpcEvents.SET_CUSTOM_BADGE, id, emoji, label, slot, link, auth),
        clearBadge: (id: string, slot: number, auth: string) => invoke<void>(IpcEvents.CLEAR_CUSTOM_BADGE, id, slot, auth),
    },

    pluginHelpers: PluginHelpers
};
