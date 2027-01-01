/*
 * Vencord, a Discord client mod
 * Copyright (c) 2025 Vendicated and contributors
 * SPDX-License-Identifier: GPL-3.0-or-later
 */

import { Settings } from "@api/Settings";
import { Devs, EquicordDevs } from "@utils/constants";
import definePlugin from "@utils/types";

import { PluginButtons } from "./pluginButtons";
import { PluginCards } from "./pluginCards";

export default definePlugin({
    name: "EquicordHelper",
    description: "Used to provide support and fix discord caused crashes.",
    tags: ["Utility"],
    dependencies: ["MessageAccessoriesAPI"],
    authors: [
        Devs.thororen,
        Devs.nyx,
        EquicordDevs.Naibuu,
    ],
    required: true,
    patches: [
        // Fixes Unknown Resolution/FPS Crashing
        {
            find: "Unknown resolution:",
            replacement: [
                {
                    match: /throw Error\(`Unknown resolution: \$\{(\i)\}`\)/,
                    replace: "return $1;"
                },
                {
                    match: /throw Error\(`Unknown frame rate: \$\{(\i)\}`\)/,
                    replace: "return $1;"
                }
            ]
        },
        {
            find: ".USE_OSX_NATIVE_TRAFFIC_LIGHTS",
            noWarn: IS_REPORTER,
            replacement: {
                match: /case \i\.\i\.WINDOWS:/,
                replace: 'case "WEB":'
            },
            predicate: () => IS_DISCORD_DESKTOP && Settings.nativeTitleBar,
        },
        {
            find: '"refresh-title-bar-small"',
            noWarn: IS_REPORTER,
            replacement: [
                {
                    match: /\i===\i\.\i\.WINDOWS/g,
                    replace: "false"
                },
                {
                    match: /\i===\i\.\i\.WEB/g,
                    replace: "true"
                }
            ],
            predicate: () => IS_DISCORD_DESKTOP && Settings.nativeTitleBar,
        },
        // gif-picker context menu doesnt get full context so give it
        {
            find: "renderEmptyFavorite",
            replacement: [
                {
                    match: /(?<=handleContextMenu.{0,400})gif:(\i)\}/,
                    replace: "gif:$1, ...$1}"
                }
            ]
        },
        // then use the passed full context in the context menu
        {
            find: '"gif-picker"',
            replacement: [
                {
                    match: /link:\i\.url(?=[,}])/g,
                    replace: "...arguments[0].gif,$&"
                },
            ]
        },
        {
            find: 'id:"quiet-mode"',
            replacement: {
                match: /(\i)\?(\(0,\i\.jsxs\)\(\i\.Fragment,\{children:\[.{0,150}?id:"quiet-mode".{0,200}?badge:)/,
                replace: "true?$2!$1?void 0:"
            }
        }
    ],
    renderMessageAccessory(props) {
        return (
            <>
                <PluginButtons message={props.message} />
                <PluginCards message={props.message} />
            </>
        );
    }
});
