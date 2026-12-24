import { ApplicationCommandInputType, ApplicationCommandOptionType, findOption, registerCommand, sendBotMessage } from "@api/Commands";
import { definePluginSettings, migratePluginSettings } from "@api/Settings";
import { Devs } from "@utils/constants";
import { openModal } from "@utils/modal";
import { showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

interface Tag {
    name: string;
    message: string;
}

interface ParsedArg {
    name: string;
    defaultValue: string | null;
}

const ArgumentRegex = /\{\{(.+?)\}\}/g;
const COMMAND_NAME_RE = /^[a-z0-9-]{1,32}$/;
const RESERVED_COMMAND_NAMES = new Set([
    "tags",
    "giphy", "tenor", "me", "nick", "shrug", "spoiler",
    "tableflip", "unflip", "tts", "msg", "thread",
    "kick", "ban", "timeout", "leave", "mute", "apps",
]);
const EXAMPLE_RESPONSE = "Hello {{user}}! I am feeling {{mood = great}}.";
const registeredCommands = new Map<string, () => void>();

function validateCommandName(name: string): string | null {
    if (!name) return "Command name is required.";
    if (!COMMAND_NAME_RE.test(name)) {
        return "Command name must be 1-32 characters using only lowercase letters, numbers, and hyphens.";
    }
    if (RESERVED_COMMAND_NAMES.has(name)) {
        return `The command name "/${name}" is reserved and cannot be used.`;
    }
    return null;
}

let draftName = "";
let draftMessage = "";
let editingOriginalName: string | null = null;
let pluginRunning = false;

function getTagsMap(): Record<string, Tag> {
    const raw = settings.store.tagsList;
    if (!raw || typeof raw !== "object" || Array.isArray(raw)) return {};
    return raw as Record<string, Tag>;
}

function saveTagsMap(map: Record<string, Tag>): void {
    settings.store.tagsList = { ...map };
}

function parseTagArguments(message: string): ParsedArg[] {
    const args: ParsedArg[] = [];
    for (const [, value] of message.matchAll(ArgumentRegex)) {
        const [name, defaultValue] = value.split("=").map(s => s.trim());
        if (!name) continue;
        if (args.some(arg => arg.name === name)) continue;
        args.push({ name: name.toLowerCase(), defaultValue: defaultValue ?? null });
    }
    return args;
}

function unregisterTagCommand(name: string): void {
    const unsub = registeredCommands.get(name);
    if (unsub) {
        unsub();
        registeredCommands.delete(name);
    }
}

function registerTagCommand(tag: Tag): void {
    if (!pluginRunning) return;
    if (validateCommandName(tag.name)) return;
    unregisterTagCommand(tag.name);

    const unsub = registerCommand({
        name: tag.name,
        description: tag.name,
        options: [
            ...parseTagArguments(tag.message).map(arg => ({
                name: arg.name,
                description: arg.name,
                type: ApplicationCommandOptionType.STRING,
                required: arg.defaultValue === null,
            })),
            {
                name: "ephemeral",
                description: "Whether the response should only be visible to you",
                type: ApplicationCommandOptionType.BOOLEAN,
                required: false,
            },
        ],
        execute(args, { channel }) {
            const response = tag.message
                .replace(ArgumentRegex, (fullMatch, value: string) => {
                    const [argName, defaultValue] = value.split("=").map(s => s.trim());
                    return findOption<string | null>(args, argName, null) ?? defaultValue ?? fullMatch;
                })
                .replaceAll("\\n", "\n");

            if (findOption(args, "ephemeral", false)) {
                sendBotMessage(channel.id, { content: response });
                return;
            }
            return { content: response };
        },
    });
    registeredCommands.set(tag.name, unsub);
}

function addOrUpdateTag(tag: Tag, previousName?: string | null): void {
    const map = getTagsMap();
    if (previousName && previousName !== tag.name) {
        delete map[previousName];
        unregisterTagCommand(previousName);
    }
    map[tag.name] = tag;
    saveTagsMap(map);
    registerTagCommand(tag);
}

function removeTag(name: string): boolean {
    const map = getTagsMap();
    if (!map[name]) return false;
    delete map[name];
    saveTagsMap(map);
    unregisterTagCommand(name);
    return true;
}

function openCreateTagModal(initialValue: Tag = { name: "", message: "" }): void {
    let name = initialValue.name;
    let message = initialValue.message.replaceAll("\\n", "\n");
    let guideOpen = false;
    const isEdit = Boolean(initialValue.name);

    const normalizedName = () => name.trim().toLowerCase().replace(/^\/+/, "");
    const canSave = () => {
        const detected = parseTagArguments(message);
        return Boolean(normalizedName()) && !validateCommandName(normalizedName()) && Boolean(message) && !detected.some(arg => arg.name === "ephemeral");
    };
    const buildFooter = (): Equicord.CustomModalFooterButton[] => [
        { id: "cc-cancel", label: "Cancel", variant: "secondary", action: "cancel" },
        { id: "cc-save", label: isEdit ? "Save" : "Create", variant: "primary", disabled: !canSave(), action: "save" },
    ];
    const buildBody = (): Equicord.UiNode => {
        const detectedArguments = parseTagArguments(message);
        const nameError = normalizedName() ? validateCommandName(normalizedName()) : null;
        const notice = nameError
            ?? (detectedArguments.some(arg => arg.name === "ephemeral")
                ? 'The argument name "ephemeral" is reserved and cannot be used.'
                : normalizedName() !== initialValue.name && getTagsMap()[normalizedName()]
                    ? `A tag with the name "${normalizedName()}" already exists and will be overwritten.`
                    : null);

        const children: Equicord.UiNode[] = [
            { type: "text", text: isEdit ? "Edit your custom command." : "Create a new tag which will be registered as a slash command.", color: "muted" },
        ];
        if (notice) children.push({ type: "notice", color: "danger", text: notice });
        children.push(
            { type: "heading", title: "Name" },
            { type: "input", id: "cc-name", value: name, placeholder: "greet", action: "name" },
            { type: "heading", title: "Response" },
            { type: "input", id: "cc-msg", value: message, placeholder: EXAMPLE_RESPONSE, multiline: true, action: "message" },
        );
        if (detectedArguments.length > 0) {
            children.push({ type: "heading", title: "Detected Arguments" });
            for (const arg of detectedArguments) {
                children.push({ type: "text", text: `${arg.name}${arg.defaultValue ? ` (default: ${arg.defaultValue})` : ""}` });
            }
        }
        const guide: Equicord.UiNode[] = [
            { type: "text", text: "Your response can include variables wrapped in double curly braces which will become command arguments, for example:" },
            { type: "code", text: "Hello {{user}}" },
            { type: "text", text: "You can specify arguments with default values by using an equals sign, for example:" },
            { type: "code", text: "Hello {{user = pal}}" },
            { type: "text", text: "Example Command response:", weight: 600 },
            { type: "code", text: EXAMPLE_RESPONSE },
            { type: "text", text: "Example usage:", weight: 600 },
            { type: "code", text: "/greet user:@Clyde" },
            { type: "text", text: "Example output:", weight: 600 },
            { type: "code", text: "Hello @Clyde! I am feeling great." },
        ];
        children.push({
            type: "card",
            gap: 12,
            children: [
                {
                    type: "row",
                    action: "guide",
                    radius: 4,
                    children: [
                        { type: "icon", icon: "icons/CircleInformation.svg", size: 16, color: "muted" },
                        { type: "text", text: "View Arguments guide", flexGrow: 1 },
                        { type: "icon", icon: guideOpen ? "icons/ChevronSmallDown.svg" : "icons/ChevronSmallRight.svg", size: 16, color: "muted" },
                    ],
                },
                ...(guideOpen ? guide : []),
            ],
        });
        return { type: "stack", gap: 12, children };
    };

    const modal = openModal({
        title: isEdit ? "Edit Tag" : "Create New Tag",
        size: "md",
        body: buildBody(),
        footer: buildFooter(),
        onAction(action, value) {
            if (action === "cancel") {
                modal.close();
                return;
            }
            if (action === "save") {
                if (!canSave()) return;
                addOrUpdateTag({ name: normalizedName(), message }, isEdit ? initialValue.name : null);
                modal.close();
                return;
            }
            if (action === "guide") guideOpen = !guideOpen;
            if (action === "name") name = value ?? "";
            if (action === "message") message = value ?? "";
            modal.update({ body: buildBody(), footer: buildFooter() });
        },
    });
}

function renderTagManager(): Equicord.UiNode {
    const map = getTagsMap();
    const tags = Object.values(map);
    const normalizedName = draftName.trim().toLowerCase().replace(/^\/+/, "");
    const nameError = normalizedName ? validateCommandName(normalizedName) : null;
    const detectedArgs = parseTagArguments(draftMessage);
    const hasReservedEphemeral = detectedArgs.some(arg => arg.name === "ephemeral");
    const nameExists = Boolean(normalizedName && !nameError && normalizedName !== editingOriginalName && map[normalizedName]);

    const children: Equicord.UiNode[] = [
        {
            type: "heading",
            title: editingOriginalName ? `Edit Tag /${editingOriginalName}` : "Create Custom Command / Tag",
            description: "Use /<name> in chat to expand a tag. Supports {{arg=default}} placeholders, ephemeral:true, and \\n newlines.",
        },
    ];

    if (nameError) {
        children.push({
            type: "notice",
            icon: "icons/Warning.svg",
            color: "danger",
            text: nameError,
        });
    } else if (hasReservedEphemeral) {
        children.push({
            type: "notice",
            icon: "icons/Warning.svg",
            color: "danger",
            text: 'The argument name "ephemeral" is reserved and cannot be used.',
        });
    } else if (nameExists) {
        children.push({
            type: "notice",
            icon: "icons/CircleInformation.svg",
            color: "warn",
            text: `A tag with the name "${normalizedName}" already exists and will be overwritten.`,
        });
    }

    children.push(
        {
            type: "row",
            gap: 12,
            children: [
                { type: "text", text: "Name", size: 13, weight: 600, color: "muted", width: 136 },
                { type: "input", id: "cc-name", value: draftName, placeholder: "greet", action: "draftName" },
            ],
        },
        {
            type: "row",
            gap: 12,
            children: [
                { type: "text", text: "Response", size: 13, weight: 600, color: "muted", width: 136 },
                {
                    type: "input",
                    id: "cc-msg",
                    value: draftMessage,
                    placeholder: "Hello {{user}}! I am feeling {{mood = great}}.",
                    action: "draftMessage",
                },
            ],
        },
    );

    if (detectedArgs.length > 0) {
        children.push({
            type: "text",
            text: `Detected Arguments: ${detectedArgs.map(a => (a.defaultValue !== null ? `${a.name} (default: ${a.defaultValue})` : a.name)).join(", ")}`,
            size: 12,
            color: "muted",
        });
    }

    const actionButtons: Equicord.UiNode[] = [
        {
            type: "button",
            id: "cc-add",
            label: editingOriginalName ? "Save" : "Create Tag",
            icon: editingOriginalName ? "icons/Save.svg" : "icons/PlusSmall.svg",
            variant: "primary",
            size: "small",
            disabled: !normalizedName || Boolean(nameError) || !draftMessage.trim() || hasReservedEphemeral,
            action: "add",
        },
    ];
    if (editingOriginalName) {
        actionButtons.push({
            type: "button",
            id: "cc-cancel-edit",
            label: "Cancel",
            variant: "secondary",
            size: "small",
            action: "cancelEdit",
        });
    }

    children.push({ type: "row", gap: 8, children: actionButtons });

    if (tags.length > 0) {
        children.push({ type: "divider" });
        children.push({ type: "heading", title: `Registered Tags (${tags.length})` });
        for (const tag of tags) {
            children.push({
                type: "card",
                gap: 4,
                padding: 10,
                bordered: true,
                children: [
                    {
                        type: "row",
                        gap: 8,
                        justify: "between",
                        children: [
                            { type: "text", text: `/${tag.name}`, size: 14, weight: 700, color: "text" },
                            {
                                type: "row",
                                gap: 6,
                                children: [
                                    {
                                        type: "button",
                                        id: `cc-edit-${tag.name}`,
                                        label: "Edit",
                                        icon: "icons/Pencil.svg",
                                        variant: "secondary",
                                        size: "small",
                                        action: `edit:${tag.name}`,
                                    },
                                    {
                                        type: "button",
                                        id: `cc-del-${tag.name}`,
                                        label: "Delete",
                                        icon: "icons/Trash.svg",
                                        variant: "danger_secondary",
                                        size: "small",
                                        action: `delete:${tag.name}`,
                                    },
                                ],
                            },
                        ],
                    },
                    { type: "text", text: tag.message.slice(0, 140), size: 12, color: "muted" },
                ],
            });
        }
    }

    return { type: "stack", gap: 10, children };
}

const settings = definePluginSettings({
    tagsList: {
        type: OptionType.CUSTOM,
        description: "",
        default: {} as Record<string, Tag>,
    },
    tagComponent: {
        type: OptionType.COMPONENT,
        description: "Manage custom commands / tags",
        render: () => renderTagManager(),
        onAction: (action, value) => {
            if (action === "draftName") {
                draftName = value ?? "";
            } else if (action === "draftMessage") {
                draftMessage = value ?? "";
            } else if (action === "cancelEdit") {
                draftName = "";
                draftMessage = "";
                editingOriginalName = null;
            } else if (action === "add") {
                const name = draftName.trim().toLowerCase().replace(/^\/+/, "");
                const msg = draftMessage.trim();
                if (!name || !msg) return;
                const nameErr = validateCommandName(name);
                if (nameErr) {
                    showToast?.(nameErr, "danger");
                    return;
                }
                if (parseTagArguments(msg).some(a => a.name === "ephemeral")) {
                    showToast?.('The argument name "ephemeral" is reserved and cannot be used.', "danger");
                    return;
                }
                addOrUpdateTag({ name, message: msg }, editingOriginalName);
                draftName = "";
                draftMessage = "";
                editingOriginalName = null;
            } else if (action.startsWith("edit:")) {
                const name = action.slice("edit:".length);
                const existing = getTagsMap()[name];
                if (existing) {
                    draftName = existing.name;
                    draftMessage = existing.message;
                    editingOriginalName = existing.name;
                }
            } else if (action.startsWith("delete:")) {
                const name = action.slice("delete:".length);
                removeTag(name);
                if (editingOriginalName === name) {
                    draftName = "";
                    draftMessage = "";
                    editingOriginalName = null;
                }
            }
        },
    },
});

migratePluginSettings("CustomCommands", "MessageTags");
definePlugin({
    name: "CustomCommands",
    description: "Allows you to create custom slash commands / tags",
    authors: [Devs.Ven, Devs.Luna],
    isVencord: true,
    tags: ["Commands", "Customisation", "Utility"],
    settings,

    start() {
        pluginRunning = true;
        for (const tag of Object.values(getTagsMap())) {
            if (tag?.name && typeof tag.message === "string") {
                registerTagCommand(tag);
            }
        }
    },

    stop() {
        pluginRunning = false;
        for (const unsub of registeredCommands.values()) {
            unsub();
        }
        registeredCommands.clear();
        draftName = "";
        draftMessage = "";
        editingOriginalName = null;
    },

    commands: [
        {
            name: "tags",
            description: "Manage all custom commands",
            inputType: ApplicationCommandInputType.BUILT_IN,
            options: [
                {
                    name: "create",
                    description: "Create a new tag",
                    type: ApplicationCommandOptionType.SUB_COMMAND,
                    execute() {
                        openCreateTagModal();
                    },
                },
                {
                    name: "list",
                    description: "List all your tags",
                    type: ApplicationCommandOptionType.SUB_COMMAND,
                    options: [],
                    execute(_, ctx) {
                        const content = Object.values(getTagsMap())
                            .map(tag => `\`${tag.name}\`: ${tag.message.slice(0, 72).replaceAll("\\n", " ")}${tag.message.length > 72 ? "..." : ""}`)
                            .join("\n");

                        sendBotMessage(ctx.channel.id, {
                            content: content || "Woops! There are no tags yet, use `/tags create` to create one!",
                        });
                    },
                },
                {
                    name: "delete",
                    description: "Remove a tag by name",
                    type: ApplicationCommandOptionType.SUB_COMMAND,
                    options: [
                        {
                            name: "tag-name",
                            description: "The name of the tag",
                            type: ApplicationCommandOptionType.STRING,
                            required: true,
                        },
                    ],
                    execute(args, ctx) {
                        const name: string = findOption(args, "tag-name", "");

                        if (!removeTag(name)) {
                            sendBotMessage(ctx.channel.id, {
                                content: `A Tag with the name **${name}** does not exist!`,
                            });
                            return;
                        }

                        sendBotMessage(ctx.channel.id, {
                            content: `Successfully deleted the tag **${name}**!`,
                        });
                    },
                },
            ],
            execute() { },
        },
    ],
});
