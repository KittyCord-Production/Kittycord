import * as DataStore from "@api/DataStore";
import { pickFiles } from "@api/Files";
import { addKeyListener, type KeyboardEvent, removeKeyListener } from "@api/Keyboard";
import { isPluginEnabled, plugins } from "@api/PluginManager";
import { RestAPI } from "@api/RestAPI";
import { definePluginSettings, Settings } from "@api/Settings";
import * as Storage from "@api/Storage";
import { ChannelStore, RelationshipStore, SelectedChannelStore, UserStore, VoiceActions } from "@api/Stores";
import { getLegacyUserSetting, getUserSettingLazy, updateUserSettings } from "@api/UserSettings";
import { copyToClipboard } from "@utils/clipboard";
import { EquicordDevs } from "@utils/constants";
import { insertTextIntoChatInputBox } from "@utils/discord";
import { openModal } from "@utils/modal";
import { getDebugInfo, openChannel, openExternal, relaunch, showToast } from "@utils/native";
import definePlugin, { OptionType } from "@utils/types";

import { calculate } from "./calculator";

type Usage = Record<string, { last: number; count: number; }>;
let usage: Usage = {};
let pins: string[] = [];
let aliases: Record<string, string> = {};
let hotkeys: Record<string, string[]> = {};
interface CustomCommand {
    id: string;
    name: string;
    kind: "url" | "message" | "settings";
    value: string;
}

let customCommands: CustomCommand[] = [];

function fuzzyScore(query: string, text: string) {
    const target = text.toLowerCase();
    if (!query || !target) return 0;
    if (target === query) return 1000;
    if (target.startsWith(query)) return 800 + Math.max(0, 60 - target.length);
    const word = target.indexOf(" " + query);
    if (word >= 0) return 650 - Math.min(word, 100);
    const part = target.indexOf(query);
    if (part >= 0) return 450 - Math.min(part, 200);
    let start = -1;
    let end = 0;
    for (const char of query) {
        const match = target.indexOf(char, end);
        if (match < 0) return 0;
        if (start < 0) start = match;
        end = match + 1;
    }
    return 100 + Math.round(query.length / (end - start) * 100);
}

const DEFAULT_HOTKEY = [getDebugInfo?.()?.os === "macos" ? "meta" : "ctrl", "shift", "p"];
const saved = Storage.get<string>("hotkey", "").toLowerCase().split("+").map(key => key.trim()).filter(Boolean);
const statuses = [["online", "Online"], ["idle", "Idle"], ["dnd", "Do Not Disturb"], ["invisible", "Invisible"]];
const themes = [["light", "Light"], ["darker", "Ash"], ["dark", "Dark"], ["midnight", "Onyx"]];
let palette: Equicord.CustomModalHandle | undefined;
let handlePaletteKey: ((key: string, combo: string[]) => boolean) | undefined;

function closePalette() {
    palette?.close();
    palette = undefined;
    handlePaletteKey = undefined;
}

interface Item {
    id?: string;
    section?: string;
    sublabel?: string;
    answer?: string;
    recipient?: string;
    custom?: CustomCommand;
    label: string;
    keywords?: string;
    run?: () => unknown;
    page?: () => { placeholder: string; items: Item[]; };
    plugin?: Equicord.PluginInfo;
}

const settings = definePluginSettings({
    hotkey: {
        type: OptionType.COMPONENT,
        default: saved.length ? saved : DEFAULT_HOTKEY,
        render(): Equicord.UiNode {
            const current = settings.store.hotkey.map(key => key[0]?.toUpperCase() + key.slice(1)).join("+");
            return {
                type: "stack",
                gap: 6,
                children: [
                    { type: "text", text: "Open palette hotkey", weight: 600 },
                    {
                        type: "input",
                        id: "cp-hotkey",
                        value: current,
                        placeholder: DEFAULT_HOTKEY.join("+"),
                        action: "set-hotkey",
                    },
                ],
            };
        },
        onAction(action: string, value?: string) {
            if (action === "set-hotkey" && typeof value === "string") {
                const next = value.toLowerCase().split("+").map(key => key.trim()).filter(Boolean);
                settings.store.hotkey = next.length ? next : DEFAULT_HOTKEY;
            }
        },
    },
    closeAfterExecute: {
        description: "Close the palette after running a command.",
        type: OptionType.BOOLEAN,
        default: true,
    },
});

function onKeyDown(event: KeyboardEvent) {
    const key = event.key.toLowerCase();
    if (["meta", "control", "shift", "alt"].includes(key)) return;
    const keys = [];
    if (event.metaKey) keys.push("meta");
    if (event.ctrlKey) keys.push("ctrl");
    if (event.shiftKey) keys.push("shift");
    if (event.altKey) keys.push("alt");
    keys.push(key === " " ? "space" : key);
    if (handlePaletteKey?.(event.key, keys)) {
        event.preventDefault();
        return;
    }
    if (event.repeat || (event.textInputFocused && !event.ctrlKey && !event.metaKey && !event.altKey)) return;
    const combo = keys.sort().join("+");
    const toggle = combo === [...settings.store.hotkey].sort().join("+");
    const shortcut = !toggle && Object.keys(hotkeys).find(id => [...hotkeys[id]].sort().join("+") === combo);
    if (!toggle && !shortcut) return;
    if (toggle) {
        event.preventDefault();
        if (palette) {
            closePalette();
            return;
        }
    }

    const items: Item[] = [];
    const guildId = ChannelStore.getChannel(SelectedChannelStore.getChannelId() ?? "")?.guild_id;
    if (guildId && openChannel) {
        items.push({
            id: "navigation.channel",
            section: "Navigation",
            label: "Go to Channel",
            keywords: "channel jump",
            page: () => ({
                placeholder: "Search channels...",
                items: ChannelStore.getChannels(guildId)
                    .filter(channel => channel.name && [0, 5, 10, 11, 12, 15, 16].includes(channel.type))
                    .map(channel => ({ label: "#" + channel.name, run: () => openChannel?.(channel.id, guildId) })),
            }),
        });
    }
    function dmCommand(send: boolean): Item {
        return {
            id: send ? "messaging.sendDm" : "navigation.dm",
            section: send ? "Messaging" : "Navigation",
            label: send ? "Send DM" : "Open DM",
            keywords: send ? "dm message send direct message" : "dm message friend",
            page: () => ({
                placeholder: "Search friends...",
                items: RelationshipStore.getFriends().flatMap(friend => {
                    const user = friend.user ?? UserStore.getUser(friend.id);
                    if (!user?.id || !user.username) return [];
                    return [{
                        label: user.global_name || user.username,
                        sublabel: user.username,
                        recipient: send ? user.id : undefined,
                        run: send ? undefined : async () => {
                            const { body } = await RestAPI.post<{ id: string }>({
                                url: "/users/@me/channels",
                                body: { recipient_id: user.id },
                            });
                            if (body?.id) openChannel?.(body.id);
                        },
                    }];
                }),
            }),
        };
    }
    if (openChannel) items.push(dmCommand(false));
    items.push(
        { id: "discord.toggleMute", section: "Discord", label: "Toggle Mute", keywords: "mute microphone voice", run: VoiceActions.toggleSelfMute },
        { id: "discord.toggleDeafen", section: "Discord", label: "Toggle Deafen", keywords: "deafen audio voice", run: VoiceActions.toggleSelfDeaf },
        {
            id: "discord.setStatus",
            section: "Discord",
            keywords: "status online idle dnd invisible presence",
            label: "Set Status",
            page: () => ({
                placeholder: "Search statuses...",
                items: statuses.map(([value, label]) => ({
                    label,
                    async run() {
                        await getUserSettingLazy<string>("status", "status").updateSetting(value);
                        showToast?.("Status set to " + label + ".", "success");
                    },
                })),
            }),
        },
        {
            id: "discord.toggleTheme",
            section: "Discord",
            label: "Toggle Theme",
            keywords: "theme light ash dark onyx appearance",
            async run() {
                const current = getLegacyUserSetting("theme", "dark");
                const [theme, label] = themes[(themes.findIndex(([value]) => value === current) + 1) % themes.length];
                await updateUserSettings({ theme });
                showToast?.("Theme set to " + label + ".", "success");
            },
        },
        {
            id: "plugins.manage",
            section: "Plugins",
            label: "Manage Plugins",
            keywords: "plugins enable disable toggle",
            page: () => ({
                placeholder: "Search plugins...",
                items: Object.values(plugins).filter(plugin => !plugin.required)
                    .sort((a, b) => a.name.localeCompare(b.name))
                    .map(plugin => ({ label: plugin.name, plugin })),
            }),
        },
        dmCommand(true),
    );

    if (relaunch) items.push({
        id: "equicord.restart", section: "Kittycord", label: "Restart Discord",
        keywords: "restart reload refresh", run: relaunch,
    });
    items.push({
        id: "custom.create", section: "Custom", label: "Create Custom Command", keywords: "custom create new command",
    });
    function refreshCustomCommands() {
        items.splice(items.findIndex(item => item.id === "custom.create") + 1);
        for (const custom of customCommands) {
            if (custom.kind !== "message" && custom.kind !== "url") continue;
            items.push({
                custom, id: "custom." + custom.id, label: custom.name, section: "Custom",
                sublabel: custom.kind === "url" ? "Open URL" : "Insert Text in Chat",
                run() {
                    if (custom.kind === "message") insertTextIntoChatInputBox(custom.value);
                    else if (/^https?:\/\//i.test(custom.value)) openExternal?.(custom.value);
                },
            });
        }
    }
    refreshCustomCommands();

    const home = { placeholder: "Search for commands...", items };
    let page = home;
    let title = "Kittycord";
    let draft: CustomCommand | undefined;
    if (shortcut) {
        const item = items.find(entry => entry.id === shortcut);
        if (!item) return;
        event.preventDefault();
        usage[shortcut] = { count: (usage[shortcut]?.count ?? 0) + 1, last: Date.now() };
        void DataStore.set("CommandPalette_frecency", usage);
        if (item.id === "custom.create") {
            draft = { id: "", name: "", kind: "url", value: "" };
        } else if (!item.page) {
            void Promise.resolve(item.run?.()).catch(() => {});
            return;
        } else {
            page = item.page();
        }
        closePalette();
        title = item.label;
    }
    let selected = 0;
    let expanded = page !== home;
    let actions = false;
    let alias: string | undefined;
    let recording = false;
    let query = "";
    let results: Item[] = [];
    let recipient: Item | undefined;
    let message = "";
    let submitting = false;
    const files: { name: string; bytes: Uint8Array; }[] = [];
    function render(): Equicord.UiNode {
        if (draft) {
            const url = draft.kind === "url";
            return {
                type: "stack", gap: 6, children: [
                    { type: "text", text: "Name" },
                    { type: "input", id: "name", action: "name", placeholder: "Command name", value: draft.name },
                    { type: "text", text: "Action" },
                    {
                        type: "select", id: "kind", action: "kind", value: draft.kind,
                        options: [{ value: "url", label: "Open URL" }, { value: "message", label: "Insert Text in Chat" }],
                    },
                    { type: "text", text: url ? "URL" : "Text" },
                    {
                        type: "input", id: draft.kind, action: "value", multiline: !url, value: draft.value,
                        placeholder: url ? "https://example.com" : "Text to insert into the chat box",
                    },
                    { type: "button", id: "save", action: "save", label: draft.id ? "Save Command" : "Create Command" },
                ],
            };
        }
        const command = results[selected];
        if (command?.id && alias !== undefined) {
            return {
                type: "stack", gap: 6, children: [
                    { type: "text", text: "Alias for " + command.label },
                    { type: "input", id: "alias", action: "alias", placeholder: "Leave empty to remove", value: alias },
                    { type: "button", id: "save-alias", action: "save-alias", label: "Save Alias" },
                ],
            };
        }
        if (recording) return { type: "text", text: "Press a key combo, Backspace to clear, Esc to cancel" };
        if (recipient) {
            return {
                type: "stack", gap: 6,
                children: [
                    { type: "text", text: "Recipient", weight: 600 },
                    { type: "button", id: "recipient", label: recipient.label, action: "recipient", disabled: submitting },
                    { type: "text", text: "Message", weight: 600 },
                    { type: "input", id: "message", multiline: true, placeholder: "Message content", value: message, action: "message" },
                    { type: "button", id: "add-file", label: "Add file", action: "add-file", disabled: submitting },
                    ...files.map(({ name }, i): Equicord.UiNode => ({
                        type: "row", gap: 6, children: [
                            { type: "text", text: name },
                            { type: "button", id: "remove-" + i, action: "remove-" + i, label: "Remove", disabled: submitting },
                        ],
                    })),
                    { type: "button", id: "send-dm", label: "Send DM", action: "send-dm", disabled: submitting },
                ],
            };
        }
        const search = query.toLowerCase().trim();
        if (page === home && !expanded && !search) {
            results = [];
            return {
                type: "stack", children: [
                    { type: "input", id: "search", value: query, placeholder: page.placeholder, action: "search" },
                ],
            };
        }
        const ranked = page.items.map(item => {
            const entry = item.id && usage[item.id];
            const days = entry ? (Date.now() - entry.last) / 86400000 : Infinity;
            const recency = days < 1 ? 1 : days < 7 ? 0.6 : days < 30 ? 0.3 : 0.1;
            const bonus = entry ? Math.min(entry.count, 20) * recency * 8 : 0;
            if (!search) return { item, score: bonus };
            const score = Math.max(
                fuzzyScore(search, item.label),
                item.id ? fuzzyScore(search, aliases[item.id] ?? "") * 1.3 : 0,
                fuzzyScore(search, item.section ?? "") * 0.3,
                fuzzyScore(search, item.sublabel ?? "") * 0.5,
                ...(item.keywords?.split(" ") ?? []).map(word => fuzzyScore(search, word) * 0.7),
            );
            return { item, score: score && score + bonus + (item.id && pins.includes(item.id) ? 40 : 0) };
        }).filter(match => !search || match.score).sort((a, b) => b.score - a.score);
        results = ranked.map(match => match.item);
        if (page === home) {
            const sections = new Map<string, Item[]>();
            if (!search) {
                const pinned = pins.flatMap(id => items.filter(item => item.id === id));
                const suggested = results.filter(item => item.id && usage[item.id] && !pinned.includes(item)).slice(0, 6);
                sections.set("Pinned", pinned);
                sections.set("Suggestions", suggested);
                results = items.filter(item => !pinned.includes(item) && !suggested.includes(item));
            }
            for (const item of results) {
                const section = item.section ?? "";
                if (!sections.has(section)) sections.set(section, []);
                sections.get(section)!.push(item);
            }
            results = [...sections].flatMap(([section, entries]) => entries.map(item => ({ ...item, section })));
        }
        const answer = page === home && calculate(query);
        if (answer) {
            results.unshift({ label: answer.formatted, answer: answer.plain });
        }
        const id = results[selected]?.id;
        const footer: Equicord.UiNode[] = [];
        if (id && page === home) {
            footer.push({ type: "button", id: "actions", action: "actions", label: "Actions", variant: "secondary" });
            if (actions && results[selected].custom) footer.push(
                { type: "button", id: "edit", action: "edit", label: "Edit Command" },
                { type: "button", id: "delete", action: "delete", label: "Delete Command" },
            );
            if (actions) footer.push(
                { type: "button", id: "pin", action: "pin", label: pins.includes(id) ? "Unpin Command" : "Pin Command" },
                { type: "button", id: "set-alias", action: "set-alias", label: "Set Alias" },
                { type: "button", id: "hotkey", action: "hotkey", label: hotkeys[id] ? "Change Hotkey" : "Record Hotkey" },
            );
        }
        return {
            type: "stack",
            gap: 6,
            children: [
                { type: "input", id: "search", value: query, placeholder: page.placeholder, action: "search" },
                results.length ? {
                    type: "scroll",
                    maxHeight: 360,
                    children: results.map(({ id, label, plugin, answer, section }, index): Equicord.UiNode => {
                        if (answer) return {
                            type: "row", gap: 6, wrap: true, align: "center",
                            children: [
                                { type: "text", text: "Calculator" },
                                { type: "text", text: query.trim() + " = " + label },
                                { type: "button", id: "copy", action: String(index), label: "Copy Answer", active: selected === index },
                                { type: "button", id: "details", action: "details", label: "Open Details", variant: "secondary" },
                            ],
                        };
                        if (!plugin) {
                            const button: Equicord.UiNode = { type: "button", id: String(index), action: String(index), active: selected === index, label, variant: "secondary" };
                            if (!id) return button;
                            const children: Equicord.UiNode[] = [];
                            if (section && results[index - 1]?.section !== section) children.push({ type: "text", text: section, weight: 600 });
                            children.push(button);
                            if (aliases[id]) children.push({ type: "text", text: aliases[id], color: "muted" });
                            if (hotkeys[id]) children.push({ type: "text", text: hotkeys[id].join("+"), color: "muted" });
                            return { type: "stack", gap: 4, children };
                        }
                        return {
                            type: "row", gap: 6, wrap: true, align: "center",
                            children: [
                                { type: "text", text: label },
                                { type: "button", id: "toggle-" + label, action: String(index), active: selected === index, label: isPluginEnabled(label) ? "Disable Plugin" : "Enable Plugin", variant: "secondary" },
                                { type: "button", id: "settings-" + label, action: "settings:" + index, label: "Open Plugin Settings", variant: "secondary" },
                            ],
                        };
                    }),
                } : { type: "text", text: "No results" },
                ...footer,
            ],
        };
    }

    async function onAction(action: string, value?: string) {
        if (draft) {
            if (action === "name" || action === "value") {
                draft[action] = value ?? "";
                return;
            }
            if (action === "kind" && (value === "message" || value === "url")) {
                if (draft.kind !== value) draft.value = "";
                draft.kind = value;
                palette?.update({ body: render() });
                return;
            }
            if (action === "save") {
                draft.name = draft.name.trim();
                if (!draft.name) return void showToast?.("Name is required.", "danger");
                if (draft.kind === "url") {
                    draft.value = draft.value.trim();
                    try {
                        if (!/^https?:$/.test(new URL(draft.value).protocol)) throw new Error();
                    } catch {
                        return void showToast?.("Enter a valid URL.", "danger");
                    }
                } else if (!draft.value.trim()) return void showToast?.("Text is required.", "danger");
                const index = customCommands.findIndex(command => command.id === draft?.id);
                if (index < 0) {
                    draft.id = Date.now().toString(36);
                    customCommands.push(draft);
                } else customCommands[index] = draft;
                void DataStore.set("CommandPalette_customCommands", customCommands);
                refreshCustomCommands();
                showToast?.(index < 0 ? "Command created." : "Command saved.", "success");
            } else if (action !== "cancel") return;
            draft = undefined;
            selected = 0;
            palette?.update({ title: "Kittycord", body: render() });
            return;
        }
        const id = results[selected]?.id;
        const custom = results[selected]?.custom;
        if (custom && (action === "edit" || action === "delete")) {
            actions = false;
            if (action === "edit") {
                draft = { ...custom };
                palette?.update({ title: "Edit Custom Command", body: render() });
            } else {
                customCommands = customCommands.filter(entry => entry.id !== custom.id);
                void DataStore.set("CommandPalette_customCommands", customCommands);
                refreshCustomCommands();
                selected = 0;
                palette?.update({ body: render() });
                showToast?.("Command deleted.", "success");
            }
            return;
        }
        if (id && page === home && ["actions", "pin", "set-alias", "alias", "save-alias", "hotkey", "cancel"].includes(action)) {
            if (action === "alias") {
                alias = value ?? "";
                return;
            }
            actions = action === "actions" && !actions;
            recording = action === "hotkey";
            if (action === "pin") {
                pins = pins.includes(id) ? pins.filter(pin => pin !== id) : [...pins, id];
                void DataStore.set("CommandPalette_pins", pins);
            }
            if (action === "save-alias" && alias !== undefined) {
                if (alias.trim()) aliases[id] = alias.trim();
                else delete aliases[id];
                void DataStore.set("CommandPalette_aliases", aliases);
            }
            alias = action === "set-alias" ? aliases[id] ?? "" : undefined;
            palette?.update({ title: alias === undefined ? "Kittycord" : "Set Alias", body: render() });
            return;
        }
        actions = false;
        if (recipient) {
            const current = palette;
            if (submitting || !current) return;
            if (action === "message") {
                message = value ?? "";
                return;
            }
            if (action === "recipient") {
                recipient = undefined;
                query = "";
                selected = 0;
            } else if (action === "add-file") {
                const picked = await pickFiles({ multiple: true }).catch(() => null);
                if (!picked || current !== palette) return;
                files.push(...picked);
            } else if (action.startsWith("remove-")) {
                files.splice(Number(action.slice(7)), 1);
            } else if (action === "send-dm") {
                const user = recipient.recipient && UserStore.getUser(recipient.recipient);
                if (!user) return void showToast?.("Pick a recipient from the suggestions.", "danger");
                const content = message.trim();
                if (!content && !files.length) return void showToast?.("Add a message or a file.", "danger");
                submitting = true;
                current.update({ body: render() });
                try {
                    const { body } = await RestAPI.post<{ id: string }>({
                        url: "/users/@me/channels", body: { recipient_id: user.id },
                    });
                    if (!body?.id) throw new Error("Unable to open a DM with that user.");
                    const url = `/channels/${body.id}`;
                    const attachments = [];
                    if (files.length) {
                        const { body: data } = await RestAPI.post({
                            url: url + "/attachments",
                            body: { files: files.map((file, i) => ({ id: String(i), filename: file.name, file_size: file.bytes.byteLength })) },
                        });
                        for (const [i, file] of files.entries()) {
                            const upload = data.attachments.find((entry: { id: string }) => String(entry.id) === String(i));
                            if (!upload || !(await fetch(upload.upload_url, { method: "PUT", body: file.bytes })).ok) {
                                throw new Error("Unable to upload " + file.name);
                            }
                            attachments.push({ id: String(i), filename: file.name, uploaded_filename: upload.upload_filename });
                        }
                    }
                    await RestAPI.post({ url: url + "/messages", body: { content, attachments } });
                    showToast?.(`Message sent to ${user.global_name || user.username}.`, "success");
                    if (palette === current) closePalette();
                    return;
                } catch (error) {
                    showToast?.(String(error), "danger");
                } finally {
                    submitting = false;
                }
            }
            current.update({ body: render() });
            return;
        }
        if (action === "search") {
            selected = 0;
            query = value ?? "";
            palette?.update({ body: render() });
            return;
        }
        const item = results[action === "details" ? 0 : Number(action.replace(/^settings:/, ""))];
        if (item?.id) {
            usage[item.id] = { count: (usage[item.id]?.count ?? 0) + 1, last: Date.now() };
            void DataStore.set("CommandPalette_frecency", usage);
        }
        if (item?.answer) {
            const expression = query.trim();
            const result = item.answer;
            if (action === "details") {
                const details = openModal({
                    title: "Calculator",
                    body: {
                        type: "stack", gap: 6,
                        children: [
                            { type: "text", text: item.label, weight: 600 },
                            { type: "text", text: "Expression: " + expression },
                            { type: "text", text: "Result: " + result },
                            { type: "button", id: "answer", action: "answer", label: "Copy Answer" },
                            { type: "button", id: "expression", action: "expression", label: "Copy Expression" },
                        ],
                    },
                    onAction(key) {
                        const full = key === "expression";
                        if (copyToClipboard?.(full ? expression + " = " + result : result)) {
                            showToast?.(full ? "Calculation copied to clipboard." : "Answer copied to clipboard.", "success");
                        }
                        if (settings.store.closeAfterExecute) {
                            details.close();
                            closePalette();
                        }
                    },
                });
            } else {
                if (copyToClipboard?.(result)) showToast?.("Answer copied to clipboard.", "success");
                if (settings.store.closeAfterExecute) closePalette();
            }
            return;
        }
        if (item?.id === "custom.create") {
            draft = { id: "", name: "", kind: "url", value: "" };
            palette?.update({ title: item.label, body: render() });
        } else if (item?.plugin) {
            const { name, requiresRestart } = item.plugin;
            if (action.startsWith("settings:")) {
                openModal({ title: name, size: "lg", body: { type: "plugin_settings", name } });
                return;
            }
            const enabled = !isPluginEnabled(name);
            Settings.plugins[name].enabled = enabled;
            const result = name + (enabled ? " enabled." : " disabled.");
            if (requiresRestart) showToast?.(result + " Restart to apply.");
            else showToast?.(result, "success");
            palette?.update({ body: render() });
        } else if (item?.page) {
            selected = 0;
            page = item.page();
            query = "";
            palette?.update({ title: item.label, body: render() });
        } else if (item?.recipient) {
            recipient = item;
            palette?.update({ body: render() });
        } else if (item?.run) {
            void Promise.resolve(item.run()).catch(() => {});
            if (settings.store.closeAfterExecute) closePalette();
        }
    }

    palette = openModal({
        title,
        body: render(),
        onAction,
        onClose() {
            palette = undefined;
            handlePaletteKey = undefined;
        },
    });
    if (!palette.native) {
        palette = undefined;
        return;
    }
    handlePaletteKey = (key, combo) => {
        if (draft) {
            if (key !== "Escape") return false;
            void onAction("cancel");
            return true;
        }
        if (recipient) return false;
        const id = results[selected]?.id;
        if (id && recording) {
            if (key === "Backspace") delete hotkeys[id];
            else if (key !== "Escape" && combo.length > 1) hotkeys[id] = combo;
            else if (key !== "Escape") return true;
            if (key !== "Escape") void DataStore.set("CommandPalette_hotkeys", hotkeys);
            void onAction("cancel");
            return true;
        }
        if (alias !== undefined) {
            if (key !== "Escape" && key !== "Enter") return false;
            void onAction(key === "Escape" ? "cancel" : "save-alias");
            return true;
        }
        if (id && combo.length === 2 && combo[0] === DEFAULT_HOTKEY[0] && combo[1] === "k") {
            void onAction("actions");
            return true;
        }
        if (combo.length > 1) return false;
        if (actions && key === "Escape") {
            void onAction("cancel");
            return true;
        }
        if (key === "ArrowDown" && page === home && !expanded && !query.trim()) {
            expanded = true;
            palette?.update({ body: render() });
        } else if (key === "ArrowDown" || key === "ArrowUp") {
            selected = Math.max(0, Math.min(results.length - 1, selected + (key === "ArrowDown" ? 1 : -1)));
            palette?.update({ body: render() });
        } else if (key === "Enter") {
            onAction(String(selected));
        } else if (key === "Escape" && query) {
            expanded = false;
            onAction("search", "");
        } else if ((key === "Escape" || (key === "Backspace" && !query)) && page !== home) {
            files.length = 0;
            message = "";
            page = home;
            query = "";
            selected = 0;
            palette?.update({ title: "Kittycord", body: render() });
        } else {
            return false;
        }
        return true;
    };
}

definePlugin({
    name: "CommandPalette",
    description: "Raycast style command palette for running actions anywhere in Discord",
    tags: ["Customisation", "Commands", "Shortcuts"],
    authors: [EquicordDevs.justjxke],
    settings,
    start() {
        void DataStore.get<CustomCommand[]>("CommandPalette_customCommands").then(saved => customCommands = saved ?? []);
        void DataStore.get<string[]>("CommandPalette_pins").then(saved => pins = saved ?? []);
        void DataStore.get<Record<string, string>>("CommandPalette_aliases").then(saved => aliases = saved ?? {});
        void DataStore.get<Record<string, string[]>>("CommandPalette_hotkeys").then(saved => hotkeys = saved ?? {});
        void DataStore.get<Usage>("CommandPalette_frecency").then(saved => {
            usage = saved ?? {};
        });
        addKeyListener("keydown", onKeyDown);
    },
    stop() {
        removeKeyListener("keydown", onKeyDown);
        closePalette();
    },
});
