if (!globalThis.equicord) globalThis.equicord = {};
equicord.definePlugin = definePlugin;
const eventWildcards = { "equicord:out:": "equicord:out:*", "equicord:": null };

function declareMethods(namespace, methods) {
    let api = equicord;
    for (const key of namespace.split(".")) {
        if (!api[key]) api[key] = {};
        api = api[key];
    }
    if (typeof host !== "undefined") {
        if (namespace === "storage" && host.readStorage && host.writeStorage) return;
        if (namespace === "dataStore" && host.readDataStore && host.writeDataStore) return;
    }
    if (!methods) return;
    for (const name of methods.split(" ")) {
        if (!api[name]) api[name] = function () {
            throw "equicord." + namespace + "." + name + " is not granted";
        };
    }
}

declareMethods("native");
if (typeof host !== "undefined" && host.pluginName) {
    declareMethods("stores");
    declareMethods("messages");
    if (!equicord.messages.updateMessage) equicord.messages.updateMessage = () => false;
    for (const name of "me status user guild channel activeChannelId relationship voiceState presence message".split(" ")) {
        if (!equicord.stores[name]) equicord.stores[name] = () => null;
    }
    for (const name of "guilds channels cachedDmSummaries friends blocked voiceChannelUsers messages".split(" ")) {
        if (!equicord.stores[name]) equicord.stores[name] = () => [];
    }
    if (!equicord.stores.windowFocused) equicord.stores.windowFocused = () => false;
}
declareMethods("stores", "me status user guild guilds channel channels cachedDmSummaries unreadChannels joinedThreads activeChannelId windowFocused relationship friends blocked voiceState voiceChannelUsers presence messages message frecency loadFrecency profile");
declareMethods("composer");
declareMethods("commands.uploads");
declareMethods("settings");
declareMethods("images", "decode text canvas encodePng encodeGif");
declareMethods("audio", "soundpacks addAudioProcessor createAudioPlayer defaultAudioNames identifyAudioType playAudio removeAudioProcessor");
declareMethods("badges", "addProfileBadge get list removeProfileBadge");
declareMethods("commands", "generateId list register sendBotMessage unregister");
declareMethods("dataStore", "clear createStore del delMany entries get getMany keys set setMany update values");
declareMethods("files", "pickFiles pickJson saveBytes saveJson zipSync");
declareMethods("gateway", "beforeSend dispatch onSend send");
declareMethods("localSocket", "connectWs sendUdp");
declareMethods("memberListDecorators", "addMemberListDecorator refresh removeMemberListDecorator");
declareMethods("messages", "updateMessage");
declareMethods("notices", "current dismiss list pop show");
declareMethods("notifications", "clear delete getLog openLog show");
declareMethods("storage", "delete get set");
declareMethods("styles", "deleteTheme getQuickCss list onThemeChange readTheme setQuickCss writeTheme");
if (!equicord.styles.listThemes) equicord.styles.listThemes = () => [];
declareMethods("SurfaceClasses", "addSurfacePropsProvider getSurfaceData isAvailable notifySurfaceClassesChanged");
declareMethods("ui", "counts list setHidden");
declareMethods("ui.chatBox", "add list openMenu remove update");
declareMethods("ui.contextMenus", "add addGlobalPatch addPatch list remove removeGlobalPatch removePatch update");
declareMethods("ui.expressionPicker", "add list openMenu remove update");
declareMethods("ui.gifPicker", "add list openMenu remove update");
declareMethods("ui.headerBar", "addChannelToolbarButton addHeaderBarButton list openMenu remove update");
declareMethods("ui.memberList", "add list openMenu remove update");
declareMethods("ui.messageAccessories", "add addMessageAccessory list openMenu remove removeMessageAccessory update");
declareMethods("ui.messageDecorations", "list openMenu update addMessageDecoration refresh removeMessageDecoration");
declareMethods("ui.messagePopover", "add list openMenu remove update addMessagePopoverButton removeMessagePopoverButton");
declareMethods("ui.modals", "alert confirm open");
declareMethods("ui.overlay", "viewport");
if (!equicord.ui.overlay.draw) equicord.ui.overlay.draw = function (items) {
    if (!Array.isArray(items) || items.length) throw "equicord.ui.overlay.draw is not granted";
};
declareMethods("PluginManager", "isPluginEnabled isPluginRequired startPlugin stopPlugin");
declareMethods("ui.profileSections", "addProfileSection list openMenu removeProfileSection update");
declareMethods("ui.serverList", "add list openMenu remove update");
declareMethods("ui.userArea", "add list openMenu remove update");
declareMethods("users");
if (!equicord.users.get) equicord.users.get = id => equicord.stores.user(String(id));
declareMethods("userSettings", "definitions updateSetting getProto update");

equicord.PlainSettings = { plugins: {} };
equicord.Settings = equicord.PlainSettings;
const settingListeners = new Map();
equicord.SettingsStore = {
    store: equicord.Settings,
    plain: equicord.PlainSettings,
    addChangeListener(key, listener) {
        if (!settingListeners.size) subscribe("gateway", "equicord:setting", path => {
            for (const callback of settingListeners.get(path) ?? []) callback(path);
        });
        if (!settingListeners.has(key)) settingListeners.set(key, new Set());
        settingListeners.get(key).add(listener);
    },
    removeChangeListener(key, listener) { settingListeners.get(key)?.delete(listener); }
};
const stardustPluginName = typeof host !== "undefined" && host.pluginName ? host.pluginName() : undefined;
if (stardustPluginName !== undefined) equicord.PlainSettings.plugins[stardustPluginName] = pluginSettings.current;

if (typeof host !== "undefined" && host.userSettings) {
    equicord.userSettings.get = (key, fallback) => host.userSettings("get", String(key)) ?? fallback;
    equicord.userSettings.getAll = () => host.userSettings("getAll");
    equicord.userSettings.getSetting = (group, name) => host.userSettings("getSetting", String(group), String(name)) ?? undefined;
    equicord.userSettings.onChange = function (handler) {
        const off = subscribe("gateway", "USER_SETTINGS_UPDATE", handler);
        const offProto = subscribe("gateway", "USER_SETTINGS_PROTO_UPDATE", handler);
        return () => { off(); offProto(); };
    };
} else {
    equicord.userSettings.get = (key, fallback) => fallback;
    equicord.userSettings.getAll = () => ({});
    equicord.userSettings.getSetting = () => undefined;
    equicord.userSettings.onChange = () => () => {};
}

const savedKeys = Object.keys(pluginSettings.current);

if (!equicord.log) {
    const log = {};
    for (const level of ["info", "warn", "error"]) {
        log[level] = function (...args) {
            if (typeof host === "undefined" || !host.log) throw "logging is not granted";
            const message = args.map(item => {
                if (typeof item === "string") return item;
                if (item instanceof Error) return item.message;
                return JSON.stringify(item) ?? String(item);
            }).join(" ");
            host.log(level, message);
        };
    }
    equicord.log = Object.freeze(log);
}

const extraHooks = { gateway: {}, gatewayBefore: {} };
extraHooks.gatewayBefore["equicord:settings-bridge"] = function (request) {
    if ((request.op === "definitions" || request.op === "restart") && this.toolboxActions && typeof host !== "undefined" && host.extension) {
        const actions = new Map();
        extraHooks.gatewayBefore["equicord:toolbox"] = function (data) {
            if (data.label) actions.get(data.label)?.();
            const source = this.toolboxActions;
            actions.clear();
            for (const [label, run] of Object.entries((typeof source === "function" ? source() : source) ?? {})) {
                if (label.trim() && typeof run === "function") actions.set(label, run);
            }
            return [...actions.keys()];
        };
    }
    if (request.op === "restart") return;
    const defs = this.settings?.def ?? {};
    const key = request.key;
    const item = key === "$tab" ? this.settingsTab : key ? defs[key] : this;
    try {
        if (request.op === "definitions") {
            const definitions = [];
            for (const name of Object.keys(defs)) {
                const def = defs[name];
                const slider = def.type === "slider";
                const choices = slider
                    ? (def.markers ?? []).map(value => ({ label: String(value), value }))
                    : (def.options ?? []).map(option => ({ label: option.label, value: option.value }));
                definitions.push({
                    key: name, label: def.displayName ?? name.replace(/([a-z\d])([A-Z])/g, "$1 $2").replace(/^./, c => c.toUpperCase()), description: def.description ?? "",
                    default: this.settings.defaults[name], choices, marks: slider,
                    stick: slider && def.stickToMarkers !== false, custom: def.type === "custom",
                    component: def.type === "component", restartNeeded: !!def.restartNeeded, hidden: def.hidden === true
                });
            }
            return definitions;
        }
        if (request.op === "states") {
            const states = {};
            for (const name of Object.keys(defs)) {
                const def = defs[name];
                states[name] = {
                    hidden: typeof def.hidden === "function" ? !!def.hidden.bind(this.settings)() : !!def.hidden,
                    disabled: typeof def.disabled === "function" ? !!def.disabled.bind(this.settings)() : !!def.disabled,
                    placeholder: def.placeholder, multiline: def.multiline, password: def.componentProps?.type === "password"
                };
            }
            return JSON.stringify(states);
        }
        if (!item) return;
        if (request.op === "check") {
            if (typeof item.disabled === "function" ? item.disabled.bind(this.settings)() : item.disabled) return "";
            const value = item.type === "bigint" ? BigInt(JSON.parse(request.value)) : JSON.parse(request.value);
            if ((item.min !== undefined && value < item.min) || (item.max !== undefined && value > item.max)) return "Value outside allowed range";
            const answer = item.isValid?.bind(this.settings)(value) ?? true;
            if (answer !== true) return typeof answer === "string" ? answer : "Invalid input";
        } else if (request.op === "changed") {
            item.onChange?.(this.settings.store[key]);
        } else if (request.op === "render") {
            const tree = key ? item.render?.() : item.settingsAboutComponent?.();
            if (tree) return JSON.stringify(tree);
        } else if (request.op === "action") {
            if (key) item.onAction?.(request.action, request.value);
            else item.onAboutAction?.(request.action, request.value);
        }
    } catch (error) {
        if (request.op === "check") return "Invalid input";
        if (typeof host !== "undefined" && host.log) host.log("warn", String(error));
    }
};

function subscribe(group, event, handler) {
    if (typeof event !== "string" || !event || typeof handler !== "function") throw "invalid gateway listener";
    const hooks = extraHooks[group];
    if (!hooks[event]) {
        const listeners = new Set();
        hooks[event] = async function (data, name) {
            let changed = false;
            for (const entry of listeners) {
                const value = await entry.handler(data, name);
                if (group !== "gatewayBefore" || value === undefined) continue;
                if (value === false) return false;
                data = value;
                changed = true;
            }
            if (changed) return data;
        };
        hooks[event].listeners = listeners;
    }
    const listeners = hooks[event].listeners;
    const entry = { handler };
    listeners.add(entry);
    return () => {
        if (listeners.delete(entry) && !listeners.size) hooks[event] = undefined;
    };
}

if (!equicord.gateway.on) equicord.gateway.on = (event, handler) => subscribe("gateway", event, handler);
if (!equicord.gateway.before) equicord.gateway.before = (event, handler) => subscribe("gatewayBefore", event, handler);

function styleAction(action, id, css) {
    if (typeof host === "undefined" || typeof host.styleOp !== "function") throw "style access is not granted";
    const payload = { id: String(id) };
    if (action === "register") payload.css = String(css ?? "");
    if (action === "setEnabled") payload.enabled = Boolean(css);
    const reply = JSON.parse(host.styleOp(action, JSON.stringify(payload)));
    if (reply.error !== undefined) throw new Error(reply.error);
    return Boolean(reply.ok);
}

if (!equicord.styles.setEnabled) equicord.styles.setEnabled = function (id, enabled) {
    return styleAction("setEnabled", id, enabled);
};
if (!equicord.styles.unregister) equicord.styles.unregister = function (id) {
    return styleAction("unregister", id);
};
if (!equicord.styles.register) equicord.styles.register = function (id, css) {
    styleAction("register", id, css);
    return () => equicord.styles.unregister(id);
};

if (!equicord.commands.findOption) equicord.commands.findOption = function (args, key, fallback) {
    for (const item of args) if (item.name === key) return item.value ?? fallback;
    return fallback;
};

if (!equicord.commands.prepareOption) equicord.commands.prepareOption = function (option) {
    option.displayName ||= option.name;
    option.displayDescription ||= option.description;
    for (const child of option.options ?? []) {
        for (const choice of child.choices ?? []) choice.displayName ||= choice.name;
        equicord.commands.prepareOption(child);
    }
    return option;
};

function readStorage() {
    const raw = host.readStorage();
    if (raw) {
        try {
            const data = JSON.parse(raw);
            if (data && typeof data === "object" && !Array.isArray(data)) return data;
        } catch {}
    }
    return {};
}

if (typeof host !== "undefined" && host.readStorage && host.writeStorage) {
    const storage = equicord.storage;
    if (!storage.get) storage.get = function (key, fallback) {
        const value = readStorage()[key];
        return value === undefined ? fallback : value;
    };
    if (!storage.set) storage.set = function (key, value) {
        const data = readStorage();
        data[key] = value;
        host.writeStorage(JSON.stringify(data));
    };
    if (!storage.delete) storage.delete = function (key) {
        const data = readStorage();
        data[key] = undefined;
        host.writeStorage(JSON.stringify(data));
    };
}

if (typeof host !== "undefined" && host.readDataStore && host.writeDataStore) {
    function makeStore(name) {
        function keyOf(key) {
            if (typeof key !== "string" && !Number.isFinite(key)) throw "expected a string or number key";
            return JSON.stringify(key);
        }
        function read() {
            return JSON.parse(host.readDataStore())[name] ?? {};
        }
        function write(changes, removed) {
            const data = JSON.parse(host.readDataStore());
            const store = data[name] ?? {};
            for (const [key, value] of changes) store[keyOf(key)] = value;
            for (const key of removed) store[keyOf(key)] = undefined;
            data[name] = store;
            host.writeDataStore(JSON.stringify(data));
        }
        return Object.freeze({
            async get(key) { return read()[keyOf(key)]; },
            async getMany(keys) {
                const store = read();
                return keys.map(key => store[keyOf(key)]);
            },
            async set(key, value) { write([[key, value]], []); },
            async setMany(entries) { write(entries, []); },
            async update(key, fn) {
                let value = fn(read()[keyOf(key)]);
                if (typeof value?.then === "function") value = await value;
                write([[key, value]], []);
            },
            async del(key) { write([], [key]); },
            async delMany(keys) { write([], keys); },
            async clear() {
                const data = JSON.parse(host.readDataStore());
                data[name] = undefined;
                host.writeDataStore(JSON.stringify(data));
            },
            async keys() { return Object.keys(read()).map(key => JSON.parse(key)); },
            async values() { return Object.values(read()); },
            async entries() {
                const store = read();
                return Object.keys(store).map(key => [JSON.parse(key), store[key]]);
            }
        });
    }
    const api = equicord.dataStore;
    const store = makeStore("default");
    if (!api.createStore) api.createStore = function (db, name) {
        return makeStore(JSON.stringify([String(db), String(name)]));
    };
    for (const method of Object.keys(store)) {
        if (api[method]) continue;
        const arity = ({ get: 1, getMany: 1, set: 2, setMany: 1, update: 2, del: 1, delMany: 1 })[method] ?? 0;
        api[method] = function (...args) {
            return (args[arity] ?? store)[method](...args);
        };
    }
}

equicord.migratePluginSettings = function (name, ...previous) {
    if (savedKeys.length) return;
    for (const old of previous) {
        const source = pluginSettings.legacy[old];
        if (source && Object.keys(source).length) {
            for (const key of Object.keys(source)) pluginSettings.current[key] = source[key];
            return;
        }
    }
};

equicord.migratePluginSetting = function (name, key, previous) {
    const store = pluginSettings.current;
    if (store[previous] !== undefined && !savedKeys.includes(key)) {
        store[key] = store[previous];
        store[previous] = undefined;
    }
};

equicord.migrateSettingsFromPlugin = function (name, previous, ...keys) {
    const source = pluginSettings.legacy[previous];
    if (!source) return;
    for (const key of keys) {
        if (!savedKeys.includes(key) && source[key] !== undefined) pluginSettings.current[key] = source[key];
    }
};

equicord.migrateSettingFromStorage = function (key, previous, validate) {
    if (savedKeys.includes(key) || typeof host === "undefined" || typeof host.readStorage !== "function") return;
    const value = readStorage()[previous];
    if (value !== undefined && (!validate || validate(value))) pluginSettings.current[key] = value;
};
equicord.OptionType = Object.freeze({
    STRING: "string", NUMBER: "number", BIGINT: "bigint", BOOLEAN: "boolean",
    SELECT: "select", SLIDER: "slider", CUSTOM: "custom", COMPONENT: "component"
});

pluginSettings.defaults = {};
equicord.definePluginSettings = function (def) {
    const store = pluginSettings.current;
    const defaults = {};
    const keys = Object.keys(def);
    for (let i = 0; i < keys.length; i++) {
        const key = keys[i];
        const option = def[key];
        let value = option.default;
        if (value === undefined && option.type === "select") {
            const choices = option.options;
            value = choices[0].value;
            for (let j = 0; j < choices.length; j++) {
                if (choices[j].default) value = choices[j].value;
            }
        }
        if (value === undefined) {
            value = ({ string: "", number: 0, boolean: false, slider: 0, bigint: "0" })[option.type] ?? null;
        }
        if (option.type === "bigint") value = String(value);
        defaults[key] = value;
        pluginSettings.defaults[key] = value;
        if (store[key] === undefined) store[key] = value;
    }
    return { def, defaults, store, plain: store, withPrivateSettings() { return this; } };
};

equicord.commands.ApplicationCommandType = Object.freeze({
    CHAT_INPUT: 1, USER: 2, MESSAGE: 3, PRIMARY_ENTRY_POINT: 4
});
equicord.commands.ApplicationCommandInputType = Object.freeze({
    BUILT_IN: 0, BUILT_IN_TEXT: 1, BUILT_IN_INTEGRATION: 2, BOT: 3, PLACEHOLDER: 4
});
equicord.commands.ApplicationCommandOptionType = Object.freeze({
    SUB_COMMAND: 1, SUB_COMMAND_GROUP: 2, STRING: 3, INTEGER: 4, BOOLEAN: 5, USER: 6,
    CHANNEL: 7, ROLE: 8, MENTIONABLE: 9, NUMBER: 10, ATTACHMENT: 11
});
equicord.badges.BadgePosition = Object.freeze({ START: 0, END: 1 });
equicord.badges.BadgeRarity = Object.freeze({ COMMON: 1, RARE: 2, EPIC: 3, MYTHIC: 5 });
if (typeof host !== "undefined" && host.extension) {
    const owner = stardustPluginName ?? host.extension("owner", {});
    equicord.ui.setHidden = function (slot, id, hidden, targetOwner) {
        if (targetOwner && targetOwner !== owner) throw "cannot change another plugin's extension";
        return host.extension("setHidden", { slot, id, hidden: Boolean(hidden) });
    };
    equicord.memberListDecorators.refresh = function (userId) { return host.extension("refreshMembers", { userId: userId ?? null }); };
    equicord.ui.messageDecorations.refresh = function (userId) { return host.extension("refreshMessageDecorations", { userId: userId ?? null }); };
    const slots = {
        chatBox: "chat_button", contextMenus: "context_menu", expressionPicker: "expression_picker",
        gifPicker: "gif_picker", userArea: "user_area", memberList: "member_list", serverList: "server_list",
        headerBar: "header_bar", messagePopover: "message_popover", messageAccessories: "message_accessory",
        profileSections: "profile_section", messageDecorations: "message_decoration"
    };
    const callbacks = {
        click: "onClick", context: "onContextMenu", aux: "onAuxClick", action: "onAction",
        mouseenter: "onMouseEnter", mouseleave: "onMouseLeave", mousedown: "onMouseDown"
    };
    function serializable(value, depth = 0) {
        if (!value || typeof value !== "object") return value;
        if (depth > 24) throw "extension metadata is too deeply nested";
        if (Array.isArray(value)) return value.map(item => serializable(item, depth + 1));
        const result = {};
        for (const key of Object.keys(value)) {
            if (typeof value[key] === "function" || value[key] === undefined) continue;
            result[key] = serializable(value[key], depth + 1);
        }
        if (typeof value.render === "function") result.render = true;
        if (typeof value.onContextMenu === "function") result.contextMenu = true;
        if (typeof value.onAuxClick === "function") result.auxClick = true;
        if (typeof value.onMouseDown === "function") result.mouseDown = true;
        if (typeof value.onMouseEnter === "function" || typeof value.onMouseLeave === "function") result.hover = true;
        return result;
    }
    function localId(id) {
        return id.slice(id.indexOf(":") + owner.length + 2);
    }
    function makeSlot(slot) {
        const rows = new Map();
        function remove(id, target = "") {
            id = String(id);
            target = String(target ?? "");
            const key = JSON.stringify([target, id]);
            const row = rows.get(key);
            if (row) for (const dispose of row.listeners) dispose();
            rows.delete(key);
            return host.extension("unregister", { slot, id, target });
        }
        function add(id, meta = {}, target = "") {
            id = String(id);
            target = String(target ?? "");
            const key = JSON.stringify([target, id]);
            host.extension("register", { slot, id, target, meta: serializable(meta) });
            const old = rows.get(key);
            if (old) for (const dispose of old.listeners) dispose();
            const row = { meta, listeners: [] };
            rows.set(key, row);
            if (typeof meta.render === "function" && slot === "context_menu") {
                row.listeners.push(subscribe("gatewayBefore", "equicord:context-menu-open", data => {
                    for (const item of data.rows) {
                        if (item.owner !== owner || item.id !== id || item.target !== target) continue;
                        const patch = row.meta.render(data);
                        if (!data.answers[owner]) data.answers[owner] = {};
                        row.shown = patch ? { ...row.meta, ...patch } : {};
                        data.answers[owner][id] = patch ? serializable(patch) : null;
                    }
                    return data;
                }));
            }
            if (slot === "context_menu") {
                row.listeners.push(subscribe("gateway", "equicord:context-menu-click", data => {
                    if (data.owner !== owner || (data.target && data.target !== target)) return;
                    const shown = row.shown ?? row.meta;
                    if (data.id === id) return shown.onClick?.(data);
                    const items = [...(shown.children ?? [])];
                    while (items.length) {
                        const child = items.pop();
                        if (String(child.id ?? child.label) === data.id) return child.onClick?.(data);
                        if (child.children) items.push(...child.children);
                    }
                }));
            } else {
                for (const event of Object.keys(callbacks)) {
                    const method = callbacks[event];
                    if (typeof meta[method] !== "function") continue;
                    row.listeners.push(subscribe("gateway", "equicord:extension-" + event, data => {
                        if (data.owner !== owner || data.slot !== slot) return;
                        if ((slot === "message_accessory" ? localId(data.id) : data.id) !== id) return;
                        const match = data.target || data.messageId || data.userId || data.channelId || data.guildId;
                        if (target && match && String(match) !== target) return;
                        if (typeof row.meta[method] === "function") return row.meta[method](data);
                    }));
                }
            }
            return () => rows.get(key) === row && remove(id, target);
        }
        function update(id, patch = {}, target = "") {
            id = String(id);
            target = String(target ?? "");
            const row = rows.get(JSON.stringify([target, id]));
            const result = host.extension("update", { slot, id, target, meta: serializable(patch) });
            if (result && row) {
                row.meta = { ...row.meta, ...patch };
                row.shown = null;
            }
            return result;
        }
        function list(target = "") {
            return host.extension("list", { slot, target: String(target ?? "") });
        }
        function openMenu(id, items, target = "") {
            id = String(id);
            target = String(target ?? "");
            const row = rows.get(JSON.stringify([target, id]));
            if (!row) return false;
            row.items = items;
            if (!row.listening) {
                row.listening = true;
                row.listeners.push(subscribe("gateway", "equicord:extension-menu", async data => {
                    if (data.owner !== owner || data.slot !== slot || data.id !== id || (data.target ?? "") !== target) return;
                    const choices = typeof row.items === "function" ? row.items() : row.items;
                    const item = choices.find(choice => String(choice.id) === data.item);
                    if (item && !item.disabled && item.action) await item.action(data);
                    if (data.open && typeof row.items === "function") openMenu(id, row.items, target);
                }));
            }
            const choices = typeof items === "function" ? items() : items;
            const menu = choices.filter(item => item && item.id != null).map(item => ({
                ...item, id: String(item.id), label: String(item.label ?? item.id)
            }));
            return update(id, { menu: menu.length ? menu : null }, target);
        }
        return { add, update, remove, list, openMenu };
    }
    for (const name of Object.keys(slots)) {
        const slot = makeSlot(slots[name]);
        for (const key of Object.keys(slot)) equicord.ui[name][key] = slot[key];
    }
    equicord.ui.chatButtons = equicord.ui.chatBox;
    const menus = equicord.ui.contextMenus;
    const context = { ...menus };
    let sequence = 0;
    menus.add = (target, item) => context.add(item.id ?? String(target) + "-" + (++sequence), item, target);
    menus.update = (target, id, patch) => context.update(id, patch, target);
    menus.remove = (target, id) => context.remove(id, target);
    const header = equicord.ui.headerBar;
    const buttons = new Map();
    const removeButton = header.remove;
    header.remove = function (id, target) {
        buttons.get(id)?.();
        buttons.delete(id);
        return removeButton(id, target);
    };
    for (const name of ["addHeaderBarButton", "addChannelToolbarButton"]) {
        const location = name === "addHeaderBarButton" ? "headerbar" : "channeltoolbar";
        header[name] = function (id, render, priority = 0) {
            if (typeof render !== "function") return header.add(id, { location, ...render, priority });
            buttons.get(id)?.();
            const refresh = () => {
                const view = render() ?? { visible: false };
                header.add(id, { ...view, location, priority, render: true });
            };
            refresh();
            const stop = subscribe("gateway", "equicord:render-header-bar", refresh);
            buttons.set(id, stop);
            return () => buttons.get(id) === stop && header.remove(id);
        };
    }
    function uiNode(view) {
        if (Array.isArray(view)) {
            const children = view.map(uiNode).filter(Boolean);
            return children.length ? { type: "stack", children } : null;
        }
        if (typeof view === "string" || typeof view === "number") return { type: "text", text: String(view) };
        return typeof view?.type === "string" ? serializable(view) : null;
    }
    const profiles = equicord.ui.profileSections;
    const sections = new Map();
    profiles.addProfileSection = function (id, render, priority = 0) {
        if (typeof render !== "function") return profiles.add(id, render, priority);
        id = String(id);
        host.extension("addProfileSection", { id, priority });
        sections.get(id)?.();
        const stop = subscribe("gateway", "equicord:render-profile-sections", async data => {
            for (const entry of data.factories) {
                if (entry[0] !== owner || localId(entry[1]) !== id || entry[2]) continue;
                const node = uiNode(await render({ userId: data.userId, isSideBar: data.isSideBar }));
                host.extension("profileSectionResult", { userId: data.userId, isSideBar: data.isSideBar, request: data.request, id: entry[1], isCollection: false, node });
            }
        });
        sections.set(id, stop);
        return () => sections.get(id) === stop && profiles.removeProfileSection(id);
    };
    profiles.removeProfileSection = function (id, target) {
        id = String(id);
        if (!sections.has(id)) return profiles.remove(id, target);
        sections.get(id)();
        sections.delete(id);
        return host.extension("removeProfileSection", { id });
    };
    const accessories = equicord.ui.messageAccessories;
    const factories = new Map();
    accessories.addMessageAccessory = function (id, render, position, onAction) {
        id = String(id);
        accessories.add(id, { messageAccessoryFactory: true, position, onAction });
        factories.get(id)?.();
        const stop = subscribe("gateway", "equicord:render-message-accessories", async data => {
            for (const entry of data.factories) {
                if (entry[0] !== owner || localId(entry[1]) !== id) continue;
                const channelId = data.channelId;
                const messageId = data.messageId;
                const message = { id: messageId, channel_id: channelId, content: data.renderedContent };
                const send = (value, pending) => host.extension("messageAccessoryResult", { channelId, messageId, request: data.request, id: entry[1], pending, node: uiNode(value) });
                const view = render({ channelId, messageId, message }, loading => send(loading, true));
                send(await view, false);
            }
        });
        factories.set(id, stop);
        return () => factories.get(id) === stop && accessories.removeMessageAccessory(id);
    };
    accessories.removeMessageAccessory = function (id) {
        id = String(id);
        factories.get(id)?.();
        factories.delete(id);
        return accessories.remove(id);
    };
}
