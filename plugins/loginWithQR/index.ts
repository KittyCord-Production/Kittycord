import { RestAPI } from "@api/RestAPI";
import { definePluginSettings } from "@api/Settings";
import { readClipboard } from "@utils/clipboard";
import { EquicordDevs } from "@utils/constants";
import { showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const remoteAuth = "/users/@me/remote-auth";
const tokenRegex = /^https:\/\/discord\.com\/ra\/([\w-]+)$/;

let link = "";
let active = false;
let pending = false;
let generation = 0;
let handshake: string | undefined;
let expiry: number | undefined;
let verifyState: "idle" | "verifying" | "logged_in" | "not_found" = "idle";

function cancelSession(nextState: "idle" | "not_found" = "idle") {
    generation++;
    pending = false;
    clearTimeout(expiry);
    expiry = undefined;
    const token = handshake;
    handshake = undefined;
    verifyState = nextState;
    if (token) cancelHandshake(token);
}

function cancelHandshake(token: string) {
    void RestAPI.post({
        url: `${remoteAuth}/cancel`,
        body: { handshake_token: token },
    }).catch(() => {});
}

async function beginSession(input: string) {
    if (!active || pending) return;
    const fingerprint = tokenRegex.exec(input.trim())?.[1];
    if (!fingerprint) {
        showToast?.("Paste a login QR link from discord.com (https://discord.com/ra/...).", "warning");
        return;
    }

    cancelSession();
    const request = generation;
    pending = true;
    link = "";
    try {
        const reply = await RestAPI.post<{ handshake_token?: string }>({
            url: remoteAuth,
            body: { fingerprint },
        });
        const token = reply.body?.handshake_token;
        if (!token) throw new Error("Missing remote authentication handshake");
        if (!active || generation !== request) {
            cancelHandshake(token);
            return;
        }
        handshake = token;
        verifyState = "verifying";
        expiry = setTimeout(() => cancelSession("not_found"), 30_000);
    } catch {
        if (active && generation === request) {
            verifyState = "not_found";
            showToast?.("Could not start Discord QR login. Generate a fresh QR code and try again.", "warning");
        }
    } finally {
        if (generation === request) pending = false;
    }
}

async function approveSession() {
    if (!active || pending || !handshake) return;
    const token = handshake;
    handshake = undefined;
    clearTimeout(expiry);
    expiry = undefined;
    pending = true;
    const request = generation;
    try {
        await RestAPI.post({
            url: `${remoteAuth}/finish`,
            body: { handshake_token: token },
        });
        if (active && generation === request) {
            verifyState = "logged_in";
            showToast?.("Discord QR login approved.", "success");
        }
    } catch {
        cancelHandshake(token);
        if (active && generation === request) {
            verifyState = "not_found";
            showToast?.("Discord QR login failed or expired.", "warning");
        }
    } finally {
        if (generation === request) pending = false;
    }
}

const settings = definePluginSettings({
    scanQr: {
        type: OptionType.COMPONENT,
        description: "Scan a QR code",
        render(): Equicord.UiNode {
            if (!active) {
                return {
                    type: "text",
                    text: "Enable the plugin to scan a login QR code.",
                    size: 13,
                    color: "muted",
                };
            }
            if (handshake) {
                return {
                    type: "stack",
                    gap: 8,
                    children: [
                        {
                            type: "notice",
                            icon: "icons/QrCode.svg",
                            color: "warn",
                            text: "Never scan a login QR code from another user or application. Approval gives that device access to your account.",
                        },
                        {
                            type: "row",
                            gap: 8,
                            children: [
                                {
                                    type: "button",
                                    id: "qr-approve",
                                    label: "Approve login",
                                    icon: "icons/CheckmarkSmall.svg",
                                    action: "approve",
                                    variant: "danger",
                                    disabled: pending,
                                },
                                {
                                    type: "button",
                                    id: "qr-cancel",
                                    label: "Cancel",
                                    icon: "icons/XSmall.svg",
                                    action: "cancel",
                                    variant: "secondary",
                                },
                            ],
                        },
                    ],
                };
            }
            if (verifyState === "logged_in" || verifyState === "not_found") {
                return {
                    type: "stack",
                    gap: 8,
                    children: [
                        {
                            type: "notice",
                            icon: verifyState === "logged_in" ? "icons/CheckmarkSmall.svg" : "icons/QrCode.svg",
                            color: verifyState === "logged_in" ? "info" : "warn",
                            text: verifyState === "logged_in"
                                ? "Discord QR login approved! Your other device is now logged in."
                                : "QR code not found or expired. Generate a fresh QR code and try again.",
                        },
                        {
                            type: "button",
                            id: "qr-reset",
                            label: verifyState === "logged_in" ? "Done" : "Try Again",
                            icon: "icons/QrCode.svg",
                            action: "reset",
                            variant: "secondary",
                        },
                    ],
                };
            }
            return {
                type: "stack",
                gap: 8,
                children: [
                    { type: "input", id: "qr-link", value: link, placeholder: "https://discord.com/ra/…", action: "link" },
                    {
                        type: "row",
                        gap: 8,
                        children: [
                            {
                                type: "button",
                                id: "qr-review",
                                label: "Review QR login",
                                icon: "icons/QrCode.svg",
                                variant: "primary",
                                action: "review",
                                disabled: !active || pending,
                            },
                            {
                                type: "button",
                                id: "qr-paste",
                                label: "Paste from Clipboard",
                                icon: "icons/ClipboardCheck.svg",
                                variant: "secondary",
                                action: "paste",
                                disabled: !active || pending,
                            },
                        ],
                    },
                ],
            };
        },
        onAction(action: string, value?: string) {
            if (action === "link") link = value ?? "";
            if (action === "review") void beginSession(link);
            if (action === "paste") {
                const clip = readClipboard?.()?.trim() ?? "";
                if (!clip) {
                    showToast?.("Clipboard is empty.", "warning");
                    return;
                }
                link = clip;
                void beginSession(clip);
            }
            if (action === "approve") void approveSession();
            if (action === "cancel" || action === "reset") cancelSession("idle");
        },
    },
});

definePlugin({
    name: "LoginWithQR",
    description: "Allows you to login to another device by scanning a login QR code, just like on mobile!",
    tags: ["Utility"],
    authors: [EquicordDevs.nexpid],
    settings,
    start() {
        active = true;
    },
    stop() {
        active = false;
        link = "";
        cancelSession();
    },
});
