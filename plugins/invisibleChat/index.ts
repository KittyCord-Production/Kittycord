import { addChatBarButton } from "@api/ChatButtons";
import { updateMessage } from "@api/MessageUpdater";
import { RestAPI } from "@api/RestAPI";
import { definePluginSettings } from "@api/Settings";
import { Devs } from "@utils/constants";
import { openModal, showAlert } from "@utils/modal";
import definePlugin, { OptionType } from "@utils/types";
import { getContextMessage } from "../viewRaw/messageContext";

const URL_REGEX = /https?:\/\/[-a-zA-Z0-9@:%._+~#=]{2,256}\.[a-z]{2,6}\b[-a-zA-Z0-9@:%_+.~#?&//=]*/;

// Zero-width binary steganography with XOR key stream (no external runtime dependencies).
const ZW0 = "\u200c"; // bit 0
const ZW1 = "\u200d"; // bit 1
const ZW_START = "\u2060";
const ZW_END = "\u2061";
const MAGIC = "IC1:";
const STEGO_RE = /\u2060([\u200c\u200d]+)\u2061/;

const settings = definePluginSettings({
    savedPasswords: {
        type: OptionType.STRING,
        default: "password, Password",
        description: "Saved Passwords (Seperated with a , )",
    },
});

const cleanups: Array<() => void> = [];

function xorBytes(data: Uint8Array, password: string): Uint8Array {
    const key = new TextEncoder().encode(password || "password");
    const out = new Uint8Array(data.length);
    for (let i = 0; i < data.length; i++) {
        out[i] = data[i] ^ key[i % key.length] ^ ((i * 31) & 0xff);
    }
    return out;
}

function encodeStego(secret: string, password: string): string {
    const plain = new TextEncoder().encode(MAGIC + secret);
    const cipher = xorBytes(plain, password);
    let bits = "";
    for (let i = 0; i < cipher.length; i++) {
        const b = cipher[i];
        for (let bit = 7; bit >= 0; bit--) {
            bits += (b >> bit) & 1 ? ZW1 : ZW0;
        }
    }
    return ZW_START + bits + ZW_END;
}

function decodeStego(encoded: string, password: string): string | null {
    if (encoded.length % 8 !== 0 || encoded.length === 0) return null;
    const bytes = new Uint8Array(encoded.length / 8);
    for (let i = 0; i < bytes.length; i++) {
        let val = 0;
        for (let bit = 0; bit < 8; bit++) {
            val = (val << 1) | (encoded[i * 8 + bit] === ZW1 ? 1 : 0);
        }
        bytes[i] = val;
    }
    try {
        const text = new TextDecoder("utf-8", { fatal: true }).decode(xorBytes(bytes, password));
        if (!text.startsWith(MAGIC)) return null;
        return text.slice(MAGIC.length);
    } catch {
        return null;
    }
}

function tryDecrypt(content: string, customPassword?: string): string | null {
    const match = STEGO_RE.exec(content);
    if (!match) return null;
    if (customPassword) {
        return decodeStego(match[1], customPassword);
    }
    const passwords = settings.store.savedPasswords
        .split(",")
        .map(p => p.trim())
        .filter(Boolean);
    if (!passwords.includes("password")) passwords.push("password");
    for (const pw of passwords) {
        const plain = decodeStego(match[1], pw);
        if (plain !== null) return plain;
    }
    return null;
}

function makeDecryptedEmbed(revealed: string) {
    return {
        type: "rich",
        title: "Decrypted Message",
        color: 0x45f5f5,
        description: revealed,
        footer: { text: "Made with ❤️ by c0dine and Sammy!" },
    };
}

async function fetchUrlEmbed(url: string): Promise<Record<string, any> | null> {
    try {
        const res = await RestAPI.post<{ embeds?: Record<string, any>[]; }>({
            url: "/unfurl-embed-urls",
            body: { urls: [url] },
        });
        const embed = res.body?.embeds?.[0];
        return embed && typeof embed === "object" ? embed : null;
    } catch {
        return null;
    }
}

function attachDecryptedEmbed(msg: Record<string, any>) {
    if (typeof msg?.content !== "string") return;
    const revealed = tryDecrypt(msg.content);
    if (revealed === null) return;
    if (!Array.isArray(msg.embeds)) msg.embeds = [];
    const alreadyDecrypted = msg.embeds.some(
        (e: any) => e?.title === "Decrypted Message"
            && (e?.footer?.text === "Made with ❤️ by c0dine and Sammy!" || e?.footer?.text === "InvisibleChat"),
    );
    if (alreadyDecrypted) return;
    msg.embeds.push(makeDecryptedEmbed(revealed));
    return msg;
}

async function buildEmbed(msg: Record<string, any> | undefined, revealed: string) {
    if (msg?.channel_id && msg?.id) {
        const embeds = Array.isArray(msg.embeds) ? [...msg.embeds] : [];
        const hasDecrypted = embeds.some(
            (e: any) => e?.title === "Decrypted Message"
                && (e?.footer?.text === "Made with ❤️ by c0dine and Sammy!" || e?.footer?.text === "InvisibleChat"),
        );
        if (!hasDecrypted) {
            embeds.push(makeDecryptedEmbed(revealed));
            const urlMatch = revealed.match(URL_REGEX);
            if (urlMatch?.[0]) {
                const unfurled = await fetchUrlEmbed(urlMatch[0]);
                if (unfurled) embeds.push(unfurled);
            }
            updateMessage(String(msg.channel_id), String(msg.id), { embeds });
        }
    }
}

function openEncryptModal(channelId: string): void {
    let secret = "";
    let cover = "";
    let password = settings.store.savedPasswords.split(",")[0]?.trim() || "password";
    let noCover = false;
    const buildBody = (): Equicord.UiNode => ({
        type: "stack",
        gap: 8,
        children: [
            { type: "text", text: "Secret" },
            { type: "input", id: "ic-secret", value: secret, action: "secret" },
            ...(noCover ? [] : [
                { type: "text", text: "Cover (2 or more Words!!)" },
                { type: "input", id: "ic-cover", value: cover, action: "cover" },
            ] as Equicord.UiNode[]),
            { type: "text", text: "Password" },
            { type: "input", id: "ic-password", value: password, action: "password" },
            { type: "switch", id: "ic-no-cover", label: "Don't use a Cover", value: noCover, action: "no-cover" },
        ],
    });
    const modal = openModal({
        title: "Encrypt Message",
        size: "sm",
        body: buildBody(),
        footer: [
            { id: "ic-cancel", label: "Cancel", variant: "secondary", action: "cancel" },
            { id: "ic-send", label: "Send", variant: "primary", action: "send" },
        ],
        onAction(action, value) {
            if (action === "cancel") {
                modal.close();
                return;
            }
            if (action === "send") {
                const words = cover.trim().split(/\s+/);
                if (!secret || (!noCover && words.length < 2)) return;
                const hidden = encodeStego(secret, password || "password");
                const content = noCover ? hidden : `${words[0]}${hidden} ${words.slice(1).join(" ")}`;
                modal.close();
                void RestAPI.post({ url: `/channels/${channelId}/messages`, body: { content } });
                return;
            }
            if (action === "secret") secret = value ?? "";
            if (action === "cover") cover = value ?? "";
            if (action === "password") password = value ?? "";
            if (action === "no-cover") noCover = value === "true";
            modal.update({ body: buildBody() });
        },
    });
}

definePlugin({
    name: "InvisibleChat",
    description: "Encrypt your Messages in a non-suspicious way!",
    authors: [Devs.SammCheese],
    tags: ["Chat"],
    settings,

    messagePopoverButton: {
        icon: "icons/LockUnlocked.svg",
        render(message) {
            if (message.author && !STEGO_RE.test(typeof message.content === "string" ? message.content : "")) return null;
            return {
                label: "Decrypt Message",
                icon: "icons/LockUnlocked.svg",
                async onClick(event) {
                    const msg = await getContextMessage(event);
                    const content = typeof msg?.content === "string" ? msg.content : "";
                    if (!STEGO_RE.test(content)) return;
                    const revealed = tryDecrypt(content);
                    if (revealed === null) {
                        let password = "password";
                        const modal = openModal({
                            title: "Decrypt Message",
                            size: "sm",
                            body: {
                                type: "stack",
                                gap: 8,
                                children: [
                                    { type: "text", text: "Message with Encryption" },
                                    { type: "text", text: content },
                                    { type: "text", text: "Password" },
                                    { type: "input", id: "ic-dec-password", value: "", action: "password" },
                                ],
                            },
                            footer: [
                                { id: "ic-decrypt", label: "Decrypt", variant: "primary", action: "decrypt" },
                                { id: "ic-dec-cancel", label: "Cancel", variant: "secondary", action: "cancel" },
                            ],
                            onAction(action, value) {
                                if (action === "password") password = value ?? "";
                                if (action === "cancel") modal.close();
                                if (action !== "decrypt") return;
                                const plain = tryDecrypt(content, password);
                                if (plain === null) return;
                                modal.close();
                                void buildEmbed(msg, plain);
                            },
                        });
                        return;
                    }
                    await buildEmbed(msg, revealed);
                    showAlert("Decrypted Message", revealed);
                },
            };
        },
    },

    start() {
        cleanups.push(
            addChatBarButton("invisible-chat", {
                chat: "main",
                icon: "icons/Lock.svg",
                tooltip: "Encrypt Message",
                onClick({ channelId }) {
                    if (channelId) openEncryptModal(channelId);
                },
            }),
        );
    },

    stop() {
        for (const off of cleanups.splice(0)) off();
    },

    gatewayBefore: {
        MESSAGE_CREATE(msg: Record<string, any>) {
            return attachDecryptedEmbed(msg);
        },
        MESSAGE_UPDATE(msg: Record<string, any>) {
            return attachDecryptedEmbed(msg);
        },
    },
});
