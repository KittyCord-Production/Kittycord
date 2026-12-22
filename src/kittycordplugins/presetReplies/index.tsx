/*
 * Kittycord, a Discord client mod
 * Copyright (c) 2026 Vendicated and contributors
 * SPDX-License-Identifier: GPL-3.0-or-later
 */

import "./style.css";

import { ChatBarButton, type ChatBarButtonFactory } from "@api/ChatButtons";
import definePlugin, { type IconComponent } from "@utils/types";
import { Popout, useRef, useState } from "@webpack/common";

import { PresetPanel } from "./PresetPanel";

const PresetIcon: IconComponent = ({ width = 20, height = 20, className }) => (
    <svg viewBox="0 0 24 24" width={width} height={height} className={className} aria-hidden="true">
        <path
            fill="currentColor"
            fillRule="evenodd"
            d="M9 3.5A2.5 2.5 0 0 1 11.5 1h1A2.5 2.5 0 0 1 15 3.5V4h2.5A2.5 2.5 0 0 1 20 6.5v14a2.5 2.5 0 0 1-2.5 2.5h-11A2.5 2.5 0 0 1 4 20.5v-14A2.5 2.5 0 0 1 6.5 4H9v-.5Zm2.5-.5a1 1 0 0 0-1 1v1h3V4a1 1 0 0 0-1-1h-1ZM8 10a1 1 0 1 0 0 2h8a1 1 0 1 0 0-2H8Zm0 4a1 1 0 1 0 0 2h8a1 1 0 1 0 0-2H8Zm0 4a1 1 0 1 0 0 2h5a1 1 0 1 0 0-2H8Z"
        />
    </svg>
);

function PresetRepliesButton() {
    const buttonRef = useRef<HTMLDivElement>(null);
    const [show, setShow] = useState(false);

    return (
        <Popout
            position="top"
            align="right"
            spacing={12}
            nudgeAlignIntoViewport
            animation={Popout.Animation.NONE}
            shouldShow={show}
            onRequestClose={() => setShow(false)}
            targetElementRef={buttonRef}
            renderPopout={() => <PresetPanel onClose={() => setShow(false)} />}
        >
            {(_, { isShown }) => (
                <div ref={buttonRef}>
                    <ChatBarButton
                        tooltip="Preset replies"
                        onClick={() => setShow(v => !v)}
                        buttonProps={{ "aria-haspopup": "dialog", "aria-expanded": isShown }}
                    >
                        <PresetIcon />
                    </ChatBarButton>
                </div>
            )}
        </Popout>
    );
}

const PresetRepliesChatButton: ChatBarButtonFactory = ({ isAnyChat }) => isAnyChat ? <PresetRepliesButton /> : null;

export default definePlugin({
    name: "PresetReplies",
    description: "Save replies you send often and put them into the chat box with one click. Nothing is sent until you press enter.",
    authors: [{ name: "slowlytom", id: 981236725705748521n }],
    tags: ["Chat", "Organisation", "Utility"],
    searchTerms: ["quick replies", "canned responses", "templates", "snippets", "moderation"],
    dependencies: ["ChatInputButtonAPI"],

    chatBarButton: {
        icon: PresetIcon,
        render: PresetRepliesChatButton
    }
});
