import { ApplicationCommandInputType, ApplicationCommandOptionType, findOption, sendBotMessage } from "@api/Commands";
import { definePluginSettings } from "@api/Settings";
import { Devs } from "@utils/constants";
import { anonymisedUploads } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

const tarExtMatcher = /\.tar\.\w+$/;
const renamed = new Map<string, string[]>();

const settings = definePluginSettings({
    anonymiseByDefault: {
        description: "Whether to anonymise file names by default",
        type: OptionType.BOOLEAN,
        default: true,
    },
    spoilerMessages: {
        description: "Spoiler messages",
        type: OptionType.BOOLEAN,
        default: false,
    },
    method: {
        description: "Anonymising method",
        type: OptionType.SELECT,
        options: [
            { label: "Random Characters", value: 0, default: true },
            { label: "Consistent", value: 1 },
            { label: "Timestamp", value: 2 },
            { label: "Date", value: 3 },
        ],
    },
    randomisedLength: {
        description: "Random characters length",
        type: OptionType.NUMBER,
        default: 7,
        min: 1,
        disabled() { return this.store.method !== 0; },
    },
    consistent: {
        description: "Consistent filename",
        type: OptionType.STRING,
        default: "image",
        disabled() { return this.store.method !== 1; },
    },
    dateFormat: {
        description: "Date format (YYYY, MM, DD, HH, mm, ss, SSS are supported)",
        type: OptionType.STRING,
        default: "YYYY-MM-DD_HH-mm-ss-SSS",
        disabled() { return this.store.method !== 3; },
    },
});

function anonymise(originalFileName: string): string {
    const tarMatch = tarExtMatcher.exec(originalFileName);
    const extIdx = tarMatch?.index ?? originalFileName.lastIndexOf(".");
    const ext = extIdx !== -1 ? originalFileName.slice(extIdx) : "";
    const spoiler = settings.store.spoilerMessages || originalFileName.startsWith("SPOILER_");
    const addSpoilerPrefix = (str: string) => spoiler ? "SPOILER_" + str : str;

    switch (settings.store.method) {
        case 1:
            return addSpoilerPrefix(settings.store.consistent + ext);
        case 2:
            return addSpoilerPrefix(Date.now().toString() + ext);
        case 3: {
            const now = new Date();
            const format = settings.store.dateFormat
                .replace(/YYYY/g, now.getFullYear().toString())
                .replace(/MM/g, (now.getMonth() + 1).toString().padStart(2, "0"))
                .replace(/DD/g, now.getDate().toString().padStart(2, "0"))
                .replace(/HH/g, now.getHours().toString().padStart(2, "0"))
                .replace(/mm/g, now.getMinutes().toString().padStart(2, "0"))
                .replace(/ss/g, now.getSeconds().toString().padStart(2, "0"))
                .replace(/SSS/g, now.getMilliseconds().toString().padStart(3, "0"));
            return addSpoilerPrefix((format || Date.now().toString()) + ext);
        }
        default: {
            const chars = "0123456789bdfhjkmnpqrstvwxz";
            return addSpoilerPrefix(Array.from(
                { length: Math.max(1, Math.floor(settings.store.randomisedLength)) },
                () => chars[Math.floor(Math.random() * chars.length)],
            ).join("") + ext);
        }
    }
}

definePlugin({
    name: "AnonymiseFileNames",
    description: "Anonymise uploaded file names",
    authors: [Devs.fawn],
    isVencord: true,
    isModified: true,
    tags: ["Privacy", "Utility"],
    settings,

    stop() {
        renamed.clear();
    },

    commands: [
        {
            name: "Spoiler",
            description: "Toggle your spoiler",
            inputType: ApplicationCommandInputType.BUILT_IN,
            options: [
                {
                    name: "value",
                    description: "Toggle your Spoiler (default is toggle)",
                    required: false,
                    type: ApplicationCommandOptionType.BOOLEAN,
                },
            ],
            execute(args, ctx) {
                settings.store.spoilerMessages = !!findOption(args, "value", !settings.store.spoilerMessages);
                sendBotMessage(ctx.channel.id, {
                    content: settings.store.spoilerMessages ? "Spoiler enabled!" : "Spoiler disabled!",
                });
            },
        },
    ],

    onBeforeRestRequest(request) {
        const attachments: { filename: string; }[] | undefined = request.body?.attachments;
        if (request.method !== "POST" || !/^\/channels\/\d+\/messages(?:\?|$)/.test(request.url) || !attachments?.length) return;
        const nonce = String(request.body.nonce);
        const shown = anonymisedUploads?.() ?? [];
        const names = renamed.get(nonce) ?? attachments.map((attachment, i) =>
            shown[i] ?? settings.store.anonymiseByDefault ? anonymise(attachment.filename) : attachment.filename);
        renamed.set(nonce, names);
        if (renamed.size > 20) renamed.delete(renamed.keys().next().value!);
        attachments.forEach((attachment, i) => attachment.filename = names[i]);
    },
});
