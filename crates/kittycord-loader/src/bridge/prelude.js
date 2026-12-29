(function (host, manifest) {
    "use strict";

    const toolboxActions = new Map();

    const handlers = { before: new Map(), after: new Map() };
    const timers = new Map();
    const requests = new Map();
    function imageJob(op, items, width = 0, height = 0) {
        return new Promise((resolve, reject) => {
            const id = host.requestId();
            host.image(id, op, items, width, height);
            requests.set(id, { resolve, reject });
        });
    }
    const localWsCallbacks = new Map();
    const contextMenuHandlers = new Map();
    const contextMenuRenders = new Map();
    let contextMenuOpens = null;
    const navPatches = new Map();
    const globalPatches = new Set();
    const patchRowHandlers = new Map();
    let contextMenuPatching = false;
    const headerBarFactories = new Map();
    let headerBarRendering = false;
    const extensionHandlers = new Map();
    const accessoryFactories = new Map();
    let stopRenderingAccessories;
    const decorationFactories = new Map();
    let stopRenderingDecorations;
    const popoverFactories = new Map();
    const popoverItems = new Map();
    let stopRenderingPopover;
    const buttonMenus = new Map();
    const modalConfirmHandlers = new Map();
    const noticeCallbacks = new Map();
    const notificationCallbacks = new Map();
    let notificationsListening = false;
    const audioProcessorFunctions = {};
    const audioPlayers = new Map();
    const audioRequests = new Map();
    const profileBadges = new Map();
    const badgeAnswers = new Map();
    const memberDecorators = new Map();
    const decorationAnswers = new Map();
    let nextBadgeKey = 1;
    let badgesListening = false;
    let decoratorsListening = false;
    let menusListening = false;
    let nextModalId = 1;
    let plugin = null;

    const format = value => {
        if (typeof value === "string") return value;
        if (value instanceof Error) return value.stack ? `${value}\n${value.stack}`.trimEnd() : String(value);
        try {
            return JSON.stringify(value) ?? String(value);
        } catch {
            return String(value);
        }
    };
    const logger = level => (...args) => host.log(level, args.map(format).join(" "));
    const log = Object.freeze({ info: logger("info"), warn: logger("warn"), error: logger("error") });
    const guard = (what, fn) => {
        try {
            const result = fn();
            if (result instanceof Promise) result.catch(error => log.error(`${what}:`, error));
            return result;
        } catch (error) {
            log.error(`${what}:`, error);
        }
    };

    const listen = kind => (event, handler) => {
        if (typeof event !== "string" || typeof handler !== "function") throw new TypeError("expected an event name and a function");
        const map = handlers[kind];
        const entry = { handler, warned: false };
        if (!map.has(event)) {
            map.set(event, new Set());
            host.subscribe(kind, event);
        }
        map.get(event).add(entry);
        return () => {
            const set = map.get(event);
            if (!set?.delete(entry) || set.size) return;
            map.delete(event);
            host.unsubscribe(kind, event);
        };
    };

    const badgeFields = ["id", "description", "iconSrc", "link", "position", "key", "name", "detail", "infoLabel", "largeIconSrc", "obtainedAt", "rarity", "style", "contextMenu"];
    const plainBadge = badge => Object.fromEntries(badgeFields.filter(field => badge?.[field] != null).map(field => [field, badge[field]]));
    const answerBadges = payload => {
        const args = { userId: String(payload?.userId ?? ""), guildId: String(payload?.guildId ?? "") };
        if (badgeAnswers.size > 512) badgeAnswers.clear();
        const answered = [];
        for (const [key, badge] of profileBadges) {
            if (typeof badge.shouldShow !== "function" && typeof badge.getBadges !== "function") continue;
            const shown = guard("badges", () => {
                if (badge.shouldShow && !badge.shouldShow(args)) return [];
                return badge.getBadges ? badge.getBadges(args) : [badge];
            });
            const list = Array.isArray(shown) ? shown : [];
            badgeAnswers.set(`${args.userId}:${args.guildId}:${key}`, list);
            answered.push({ key, badges: list.map(plainBadge) });
        }
        if (answered.length) host.badgeOp("answer", JSON.stringify({ ...args, badges: answered }));
    };
    const clickBadge = payload => {
        if (payload?.owner !== manifest.name) return;
        const badge = profileBadges.get(payload.key);
        if (!badge) return;
        const args = { userId: String(payload.userId), guildId: String(payload.guildId ?? "") };
        const shown = badge.getBadges ? badgeAnswers.get(`${args.userId}:${args.guildId}:${payload.key}`)?.[payload.index] : badge;
        const handler = payload.context ? shown?.onContextMenu : shown?.onClick;
        if (typeof handler === "function") guard("badges", () => handler({ ...payload.event, preventDefault() {}, stopPropagation() {} }, { ...args, ...shown }));
    };
    const addProfileBadge = badge => {
        if (!badge || typeof badge !== "object") throw new TypeError("addProfileBadge expects a badge");
        if ([...profileBadges.values()].includes(badge)) return;
        const key = nextBadgeKey++;
        const dynamic = typeof badge.shouldShow === "function" || typeof badge.getBadges === "function";
        const res = JSON.parse(host.badgeOp("add", JSON.stringify({ key, dynamic, badge: plainBadge(badge) })));
        if (res.error !== undefined) throw new Error(res.error);
        profileBadges.set(key, badge);
        if (!badgesListening) {
            badgesListening = true;
            listen("after")("equicord:badges", answerBadges);
            listen("after")("equicord:badge-click", clickBadge);
        }
    };
    const removeProfileBadge = badge => {
        for (const [key, known] of profileBadges) {
            if (known !== badge) continue;
            profileBadges.delete(key);
            return Boolean(JSON.parse(host.badgeOp("remove", JSON.stringify({ key }))).ok);
        }
        return false;
    };

    const decorationFields = ["icon", "text", "color", "background", "size", "tooltip"];
    const decorationKey = (row, identifier) => `${row.type}:${row.guildId}:${row.channelId}:${row.userId}:${identifier}`;
    const decorate = row => {
        const dm = row.type === "dm";
        const channel = dm ? equicord.stores.channel(row.channelId) : undefined;
        const userId = dm ? (channel?.type === 1 ? channel.recipients?.[0]?.id ?? channel.recipient_ids?.[0] : undefined) : row.userId;
        const props = {
            type: row.type,
            user: userId ? equicord.stores.user(userId) ?? channel?.recipients?.[0] ?? { id: userId } : undefined,
            channel,
            isOwner: dm ? undefined : row.isOwner,
            guildId: row.guildId || undefined,
        };
        if (decorationAnswers.size > 4096) decorationAnswers.clear();
        const decorators = [];
        for (const [identifier, { render, onlyIn }] of memberDecorators) {
            if ((onlyIn === "guilds" && dm) || (onlyIn === "dms" && !dm)) continue;
            const items = [guard(`member list decorator ${identifier}`, () => render(props))].flat().filter(item => item && typeof item === "object" && !(item instanceof Promise));
            decorationAnswers.set(decorationKey(row, identifier), items);
            decorators.push({
                identifier,
                items: items.map(item => ({
                    ...Object.fromEntries(decorationFields.filter(field => item[field] != null).map(field => [field, item[field]])),
                    clickable: typeof item.onClick === "function",
                })),
            });
        }
        return { ...row, decorators };
    };
    const answerDecorators = payload => host.memberDecoratorOp("answer", JSON.stringify(payload.rows.map(decorate)));
    const clickDecorator = payload => {
        if (payload?.owner !== manifest.name) return;
        const item = decorationAnswers.get(decorationKey(payload, payload.identifier))?.[payload.index];
        if (typeof item?.onClick === "function") guard(`member list decorator ${payload.identifier}`, () => item.onClick());
    };
    const addMemberListDecorator = (identifier, render, onlyIn) => {
        if (typeof render !== "function") throw new TypeError("addMemberListDecorator expects a render function");
        const key = String(identifier);
        memberDecorators.set(key, { render, onlyIn });
        if (!decoratorsListening) {
            decoratorsListening = true;
            listen("after")("equicord:member-decorators", answerDecorators);
            listen("after")("equicord:member-decorator-click", clickDecorator);
        }
        const res = JSON.parse(host.memberDecoratorOp("add", JSON.stringify({ identifier: key, onlyIn })));
        if (res.error === undefined) return;
        memberDecorators.delete(key);
        throw new Error(res.error);
    };
    const removeMemberListDecorator = identifier => {
        if (memberDecorators.delete(String(identifier))) host.memberDecoratorOp("remove", JSON.stringify({ identifier: String(identifier) }));
    };

    const request = method => options => new Promise((resolve, reject) => {
        const { url, query, body, headers } = typeof options === "string" ? { url: options } : options;
        if (typeof url !== "string" || !url.startsWith("/") || url.startsWith("//")) {
            throw new TypeError("url must be an API path like /users/@me");
        }
        let path = url;
        const pairs = Object.entries(query ?? {})
            .filter(([, value]) => value != null)
            .map(([key, value]) => `${encodeURIComponent(key)}=${encodeURIComponent(value)}`);
        if (pairs.length) path += (path.includes("?") ? "&" : "?") + pairs.join("&");
        const id = host.requestId();
        requests.set(id, { resolve, reject });
        host.request(id, JSON.stringify({ method, path, body, headers }));
    });

    const _b64Table = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    const bytesToBase64 = bytes => {
        let out = "";
        for (let i = 0; i < bytes.length; i += 3) {
            const b0 = bytes[i];
            const b1 = i + 1 < bytes.length ? bytes[i + 1] : 0;
            const b2 = i + 2 < bytes.length ? bytes[i + 2] : 0;
            const n = (b0 << 16) | (b1 << 8) | b2;
            out += _b64Table[(n >> 18) & 63] + _b64Table[(n >> 12) & 63]
                + (i + 1 < bytes.length ? _b64Table[(n >> 6) & 63] : "=")
                + (i + 2 < bytes.length ? _b64Table[n & 63] : "=");
        }
        return out;
    };
    const base64ToBytes = str => {
        const clean = String(str).replace(/[^A-Za-z0-9+/=_-]/g, "");
        const out = [];
        let buf = 0, bits = 0;
        for (let i = 0; i < clean.length; i++) {
            const c = clean[i];
            if (c === "=") break;
            const idx = c === "-" ? 62 : c === "_" ? 63 : _b64Table.indexOf(c);
            if (idx < 0) continue;
            buf = (buf << 6) | idx;
            bits += 6;
            if (bits >= 8) {
                bits -= 8;
                out.push((buf >> bits) & 255);
            }
        }
        return new Uint8Array(out);
    };

    const loopbackHttpHost = /^http:\/\/(?:localhost|127\.0\.0\.1|\[::1\])(?::(\d+))?(?:[/?#]|$)/i;
    const isAllowedFetchUrl = url => {
        if (/^https:\/\/[^/?#\\]/.test(url)) return true;
        const loopback = url.startsWith("http://") ? loopbackHttpHost.exec(url) : null;
        return loopback !== null && (loopback[1] === undefined || Number(loopback[1]) <= 65535);
    };

    const fetch = (input, init = {}) => new Promise((resolve, reject) => {
        const url = String(input);
        if (!isAllowedFetchUrl(url)) throw new TypeError("fetch only reaches https:// or localhost http:// URLs");
        const { method = "GET", headers = {}, body } = init;
        const reqHeaders = headers && typeof headers === "object" ? { ...headers } : {};
        const hasContentType = Object.keys(reqHeaders).some(k => k.toLowerCase() === "content-type");
        let payloadBody = null;
        let bodyBase64 = null;
        if (body != null) {
            if (typeof body === "string") {
                payloadBody = body;
                if (!hasContentType) reqHeaders["Content-Type"] = "text/plain;charset=UTF-8";
            } else if (body instanceof ArrayBuffer) {
                bodyBase64 = bytesToBase64(new Uint8Array(body));
            } else if (ArrayBuffer.isView(body)) {
                bodyBase64 = bytesToBase64(new Uint8Array(body.buffer, body.byteOffset, body.byteLength));
            } else if (typeof body.append === "function" && typeof body.entries === "function" && typeof body.toString === "function") {
                payloadBody = body.toString();
                if (!hasContentType) reqHeaders["Content-Type"] = "application/x-www-form-urlencoded;charset=UTF-8";
            } else {
                throw new TypeError("body must be a string");
            }
        }
        const id = host.requestId();
        requests.set(id, { resolve, reject, url });
        host.fetch(id, JSON.stringify({
            method: String(method).toUpperCase(),
            path: url,
            headers: reqHeaders,
            body: payloadBody,
            ...(bodyBase64 !== null ? { bodyBase64 } : {}),
        }));
    });

    let urlApis = null;
    const getUrlApis = () => {
        if (urlApis) return urlApis;
        const wellFormed = text => String(text).replace(/[\uD800-\uDFFF]/gu, String.fromCharCode(0xfffd));
    const hex = code => "%" + code.toString(16).toUpperCase().padStart(2, "0");
    const escape = (text, extra) => wellFormed(text)
        .replace(new RegExp(`[^\\x21-\\x7e]|[${extra}]`, "gu"), c => c.length === 1 && c < "\x80" ? hex(c.charCodeAt(0)) : encodeURIComponent(c));
    const decodeForm = text => text.replace(/\+/g, " ").replace(/(?:%[\da-fA-F]{2})+/g, run => {
        try {
            return decodeURIComponent(run);
        } catch {
            return run;
        }
    });
    const encodeForm = text => encodeURIComponent(wellFormed(text)).replace(/[!'()~]|%20/g, c => c === "%20" ? "+" : hex(c.charCodeAt(0)));

    const paramLists = new WeakMap();
    class URLSearchParams {
        constructor(init = "") {
            let list;
            if (init instanceof URLSearchParams) list = [...init];
            else if (init !== null && typeof init === "object") {
                list = (Symbol.iterator in init ? [...init] : Object.entries(init)).map(pair => {
                    if (pair.length !== 2) throw new TypeError("each pair needs a name and a value");
                    return [wellFormed(pair[0]), wellFormed(pair[1])];
                });
            } else {
                list = String(init).replace(/^\?/, "").split("&").filter(Boolean).map(pair => {
                    const at = pair.indexOf("=");
                    return at < 0 ? [decodeForm(pair), ""] : [decodeForm(pair.slice(0, at)), decodeForm(pair.slice(at + 1))];
                });
            }
            paramLists.set(this, { list, update: null });
        }
        #changed() {
            paramLists.get(this).update?.(this.toString());
        }
        get size() {
            return paramLists.get(this).list.length;
        }
        append(name, value) {
            paramLists.get(this).list.push([wellFormed(name), wellFormed(value)]);
            this.#changed();
        }
        delete(name, value) {
            const state = paramLists.get(this);
            state.list = state.list.filter(([key, other]) => key !== String(name) || value !== undefined && other !== String(value));
            this.#changed();
        }
        get(name) {
            return paramLists.get(this).list.find(([key]) => key === String(name))?.[1] ?? null;
        }
        getAll(name) {
            return paramLists.get(this).list.filter(([key]) => key === String(name)).map(([, value]) => value);
        }
        has(name, value) {
            return paramLists.get(this).list.some(([key, other]) => key === String(name) && (value === undefined || other === String(value)));
        }
        set(name, value) {
            const state = paramLists.get(this);
            const at = state.list.findIndex(([key]) => key === String(name));
            if (at < 0) state.list.push([wellFormed(name), wellFormed(value)]);
            else {
                state.list = state.list.filter(([key], index) => index <= at || key !== String(name));
                state.list[at] = [wellFormed(name), wellFormed(value)];
            }
            this.#changed();
        }
        sort() {
            paramLists.get(this).list.sort(([a], [b]) => a < b ? -1 : a > b ? 1 : 0);
            this.#changed();
        }
        forEach(fn, self) {
            for (const [key, value] of this) fn.call(self, value, key, this);
        }
        *entries() {
            for (const [key, value] of paramLists.get(this).list) yield [key, value];
        }
        *keys() {
            for (const [key] of this.entries()) yield key;
        }
        *values() {
            for (const [, value] of this.entries()) yield value;
        }
        [Symbol.iterator]() {
            return this.entries();
        }
        toString() {
            return paramLists.get(this).list.map(([key, value]) => `${encodeForm(key)}=${encodeForm(value)}`).join("&");
        }
    }

    const ports = { "http:": "80", "https:": "443", "ws:": "80", "wss:": "443", "ftp:": "21", "file:": "" };
    const dots = path => {
        const segments = path.split("/").slice(1);
        const out = [];
        segments.forEach((segment, index) => {
            const dot = segment.replace(/%2e/gi, ".");
            const last = index === segments.length - 1;
            if (dot === "..") {
                out.pop();
                if (last) out.push("");
            } else if (dot === ".") {
                if (last) out.push("");
            } else out.push(segment);
        });
        return "/" + out.join("/");
    };
    const splitTail = text => {
        const hashAt = text.indexOf("#");
        const hash = hashAt < 0 ? null : text.slice(hashAt + 1);
        if (hashAt >= 0) text = text.slice(0, hashAt);
        const searchAt = text.indexOf("?");
        const search = searchAt < 0 ? null : text.slice(searchAt + 1);
        return [searchAt < 0 ? text : text.slice(0, searchAt), search, hash];
    };
    const authority = (parts, text) => {
        const at = text.lastIndexOf("@");
        if (at >= 0) {
            const userinfo = text.slice(0, at);
            const colon = userinfo.indexOf(":");
            parts.username = escape(colon < 0 ? userinfo : userinfo.slice(0, colon), "\"#<>?`{}/:;=@[\\\\\\]^|");
            parts.password = colon < 0 ? "" : escape(userinfo.slice(colon + 1), "\"#<>?`{}/:;=@[\\\\\\]^|");
            text = text.slice(at + 1);
        }
        const match = /^(\[[^\]]*\]|[^:]*)(?::(.*))?$/s.exec(text);
        if (!match) return false;
        let [, hostname, port = ""] = match;
        if (/[\s#%/:<>?@[\\\]^|]/.test(hostname.replace(/^\[|\]$/g, "").replace(/:/g, "")) || hostname.startsWith("[") && !/^\[[\da-fA-F:.]+\]$/.test(hostname)) return false;
        if (!/^\d*$/.test(port) || port && Number(port) > 65535) return false;
        if (parts.protocol in ports) {
            hostname = hostname.toLowerCase();
            if (!hostname && parts.protocol !== "file:") return false;
        }
        port = port && String(Number(port));
        parts.hostname = hostname;
        parts.port = port === ports[parts.protocol] ? "" : port;
        return true;
    };
    const parseUrl = (input, base) => {
        const text = String(input).replace(/^[\0-\x20]+|[\0-\x20]+$/g, "").replace(/[\t\n\r]/g, "");
        const scheme = /^([a-zA-Z][a-zA-Z\d+.-]*):/.exec(text);
        const parts = { protocol: "", username: "", password: "", hostname: null, port: "", pathname: "", search: "", hash: "", opaque: false };
        let [rest, search, hash] = splitTail(scheme ? text.slice(scheme[0].length) : text);
        if (scheme) parts.protocol = scheme[1].toLowerCase() + ":";
        else {
            if (!base) return null;
            if (base.opaque && !text.startsWith("#")) return null;
            Object.assign(parts, base, { hash: "" });
        }
        const special = parts.protocol in ports;
        if (special) rest = rest.replace(/\\/g, "/");
        if (scheme && special && parts.protocol !== "file:") {
            const slashes = /^\/*/.exec(rest)[0].length;
            const end = rest.indexOf("/", slashes);
            if (!authority(parts, end < 0 ? rest.slice(slashes) : rest.slice(slashes, end))) return null;
            rest = end < 0 ? "" : rest.slice(end);
        } else if (rest.startsWith("//")) {
            const end = rest.indexOf("/", 2);
            parts.username = parts.password = "";
            if (!authority(parts, end < 0 ? rest.slice(2) : rest.slice(2, end))) return null;
            rest = end < 0 ? "" : rest.slice(end);
        } else if (scheme) {
            if (special) parts.hostname = "";
            else parts.opaque = true;
        } else if (rest) {
            if (!rest.startsWith("/")) rest = base.pathname.slice(0, base.pathname.lastIndexOf("/") + 1) + rest;
        } else {
            rest = base.pathname;
            if (search === null) search = base.search.slice(1) || null;
        }
        if (parts.opaque) parts.pathname = escape(rest.replace(/^\s+|\s+$/g, ""), "");
        else if (special || rest) parts.pathname = escape(dots(rest.startsWith("/") ? rest : "/" + rest), "\"<>`{}");
        else parts.pathname = "";
        parts.search = search ? "?" + escape(search, special ? "\"#<>'" : "\"#<>") : "";
        parts.hash = hash ? "#" + escape(hash, "\"<>`") : "";
        return parts;
    };

    class URL {
        #parts;
        #params = new URLSearchParams();
        constructor(url, base) {
            const root = base === undefined ? undefined : parseUrl(base);
            const parsed = root === null ? null : parseUrl(url, root);
            if (!parsed) throw new TypeError(`Invalid URL: ${url}`);
            this.#apply(parsed);
        }
        static canParse(url, base) {
            return URL.parse(url, base) !== null;
        }
        static parse(url, base) {
            try {
                return new URL(url, base);
            } catch {
                return null;
            }
        }
        #link() {
            const state = paramLists.get(this.#params);
            state.list = paramLists.get(new URLSearchParams(this.#parts.search)).list;
            state.update = query => this.#parts.search = query ? "?" + query : "";
        }
        #apply(parsed) {
            this.#parts = parsed;
            this.#link();
        }
        get href() {
            const { protocol, username, password, hostname, pathname, search, hash } = this.#parts;
            const userinfo = username || password ? username + (password ? ":" + password : "") + "@" : "";
            const authority = hostname === null ? "" : "//" + userinfo + this.host;
            return protocol + authority + pathname + search + hash;
        }
        set href(value) {
            const parsed = parseUrl(value);
            if (!parsed) throw new TypeError(`Invalid URL: ${value}`);
            this.#apply(parsed);
        }
        get origin() {
            return this.#parts.protocol in ports && this.#parts.protocol !== "file:" ? `${this.protocol}//${this.host}` : "null";
        }
        get protocol() {
            return this.#parts.protocol;
        }
        set protocol(value) {
            const scheme = /^[a-zA-Z][a-zA-Z\d+.-]*/.exec(String(value))?.[0].toLowerCase();
            const parsed = scheme && `${scheme}:` in ports === this.#parts.protocol in ports
                && parseUrl(`${scheme}:${this.href.slice(this.#parts.protocol.length)}`);
            if (parsed) this.#apply(parsed);
        }
        get username() {
            return this.#parts.username;
        }
        set username(value) {
            if (this.#parts.hostname) this.#parts.username = escape(value, "\"#<>?`{}/:;=@[\\\\\\]^|");
        }
        get password() {
            return this.#parts.password;
        }
        set password(value) {
            if (this.#parts.hostname) this.#parts.password = escape(value, "\"#<>?`{}/:;=@[\\\\\\]^|");
        }
        get host() {
            return (this.#parts.hostname ?? "") + (this.#parts.port ? ":" + this.#parts.port : "");
        }
        set host(value) {
            if (this.#parts.opaque) return;
            const parts = { ...this.#parts };
            if (authority(parts, String(value).split(/[/?#\\]/)[0])) this.#parts = parts;
        }
        get hostname() {
            return this.#parts.hostname ?? "";
        }
        set hostname(value) {
            if (this.#parts.opaque) return;
            const parts = { ...this.#parts };
            if (authority(parts, String(value).split(/[/?#\\:]/)[0] + (parts.port ? ":" + parts.port : ""))) this.#parts = parts;
        }
        get port() {
            return this.#parts.port;
        }
        set port(value) {
            const port = /^\d*/.exec(String(value))[0];
            if (this.#parts.hostname && Number(port) <= 65535) this.#parts.port = port && String(Number(port)) !== ports[this.#parts.protocol] ? String(Number(port)) : "";
        }
        get pathname() {
            return this.#parts.pathname;
        }
        set pathname(value) {
            if (this.#parts.opaque) return;
            const text = this.#parts.protocol in ports ? String(value).replace(/\\/g, "/") : String(value);
            const path = text.replace(/[?#]/g, c => hex(c.charCodeAt(0)));
            this.#parts.pathname = escape(dots(path.startsWith("/") ? path : "/" + path), "\"<>`{}");
        }
        get search() {
            return this.#parts.search;
        }
        set search(value) {
            const search = String(value).replace(/^\?/, "");
            this.#parts.search = search ? "?" + escape(search, this.#parts.protocol in ports ? "\"#<>'" : "\"#<>") : "";
            this.#link();
        }
        get searchParams() {
            return this.#params;
        }
        get hash() {
            return this.#parts.hash;
        }
        set hash(value) {
            const hash = String(value).replace(/^#/, "");
            this.#parts.hash = hash ? "#" + escape(hash, "\"<>`") : "";
        }
        toString() {
            return this.href;
        }
        toJSON() {
            return this.href;
        }
    }
        urlApis = { URL, URLSearchParams };
        return urlApis;
    };

    let codecApis = null;
    const getCodecApis = () => {
        if (codecApis) return codecApis;
        const wellFormed = text => String(text).replace(/[\uD800-\uDFFF]/gu, String.fromCharCode(0xfffd));

    class TextEncoder {
        get encoding() {
            return "utf-8";
        }
        encode(text = "") {
            const bytes = [];
            for (const char of wellFormed(text)) {
                const code = char.codePointAt(0);
                if (code < 0x80) bytes.push(code);
                else if (code < 0x800) bytes.push(0xc0 | code >> 6, 0x80 | code & 63);
                else if (code < 0x10000) bytes.push(0xe0 | code >> 12, 0x80 | code >> 6 & 63, 0x80 | code & 63);
                else bytes.push(0xf0 | code >> 18, 0x80 | code >> 12 & 63, 0x80 | code >> 6 & 63, 0x80 | code & 63);
            }
            return new Uint8Array(bytes);
        }
    }

    class TextDecoder {
        #fatal;
        #ignoreBOM;
        constructor(label = "utf-8", { fatal = false, ignoreBOM = false } = {}) {
            if (!/^\s*(utf-?8|unicode-1-1-utf-8)\s*$/i.test(label)) throw new RangeError(`unsupported encoding ${label}`);
            this.#fatal = !!fatal;
            this.#ignoreBOM = !!ignoreBOM;
        }
        get encoding() {
            return "utf-8";
        }
        decode(input = new Uint8Array()) {
            const bytes = ArrayBuffer.isView(input)
                ? new Uint8Array(input.buffer, input.byteOffset, input.byteLength)
                : new Uint8Array(input);
            let text = "";
            for (let at = 0; at < bytes.length;) {
                const lead = bytes[at];
                const size = lead < 0x80 ? 1 : lead >= 0xc2 && lead < 0xe0 ? 2 : lead >= 0xe0 && lead < 0xf0 ? 3 : lead >= 0xf0 && lead < 0xf5 ? 4 : 0;
                let code = size === 1 ? lead : lead & (0xff >> (size + 1));
                let read = 1;
                while (size > 1 && read < size && (bytes[at + read] & 0xc0) === 0x80) code = code << 6 | bytes[at + read++] & 63;
                const valid = size > 0 && read === size && !(size === 3 && (code < 0x800 || code >= 0xd800 && code < 0xe000))
                    && !(size === 4 && (code < 0x10000 || code > 0x10ffff));
                if (!valid && this.#fatal) throw new TypeError("the data is not valid utf-8");
                text += valid ? String.fromCodePoint(code) : String.fromCharCode(0xfffd);
                at += valid ? size : Math.max(read, 1);
            }
            return !this.#ignoreBOM && text.charCodeAt(0) === 0xfeff ? text.slice(1) : text;
        }
    }

    const BASE64 = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    const invalidCharacter = message => Object.assign(new Error(message), { name: "InvalidCharacterError" });
    const btoa = data => {
        const text = String(data);
        if (/[^\0-\xff]/.test(text)) throw invalidCharacter("btoa takes Latin-1 text only");
        let out = "";
        for (let at = 0; at < text.length; at += 3) {
            const [a, b, c] = [0, 1, 2].map(offset => text.charCodeAt(at + offset));
            const word = a << 16 | (b || 0) << 8 | (c || 0);
            out += BASE64[word >> 18] + BASE64[word >> 12 & 63]
                + (Number.isNaN(b) ? "=" : BASE64[word >> 6 & 63]) + (Number.isNaN(c) ? "=" : BASE64[word & 63]);
        }
        return out;
    };
    const atob = data => {
        let text = String(data).replace(/[\t\n\f\r ]/g, "");
        if (text.length % 4 === 0) text = text.replace(/==?$/, "");
        if (text.length % 4 === 1 || /[^A-Za-z\d+/]/.test(text)) throw invalidCharacter("atob got invalid base64");
        let out = "";
        let bits = 0;
        let word = 0;
        for (const char of text) {
            word = word << 6 | BASE64.indexOf(char);
            bits += 6;
            if (bits >= 8) {
                bits -= 8;
                out += String.fromCharCode(word >> bits & 0xff);
            }
        }
        return out;
    };
        codecApis = { TextEncoder, TextDecoder, atob, btoa };
        return codecApis;
    };

    const schedule = repeat => (fn, delay, ...args) => {
        if (typeof fn !== "function") throw new TypeError("expected a function");
        const wait = Math.max(Number(delay) || 0, repeat ? 10 : 0);
        const id = host.setTimer(wait);
        timers.set(id, { fn, args, repeat: repeat ? wait : -1 });
        return id;
    };
    const cancel = id => {
        if (timers.delete(id)) host.clearTimer(id);
    };

    let data = null;
    const loadData = () => {
        if (data !== null) return data;
        const raw = host.readStorage();
        if (!raw) return data = {};
        try {
            const parsed = JSON.parse(raw);
            data = parsed && typeof parsed === "object" && !Array.isArray(parsed) ? parsed : {};
        } catch {
            data = {};
        }
        return data;
    };
    const storage = Object.freeze({
        get(key, fallback) {
            const values = loadData();
            return Object.hasOwn(values, key) ? values[key] : fallback;
        },
        set(key, value) {
            loadData()[key] = value;
            host.writeStorage(JSON.stringify(data));
        },
        delete(key) {
            delete loadData()[key];
            host.writeStorage(JSON.stringify(data));
        },
    });

    const OptionType = Object.freeze({
        STRING: "string", NUMBER: "number", BIGINT: "bigint", BOOLEAN: "boolean", SELECT: "select", SLIDER: "slider", CUSTOM: "custom", COMPONENT: "component",
    });
    const fallback = def => {
        if (def.type === OptionType.SELECT) {
            return def.default ?? (def.options.find(option => option.default) ?? def.options[0])?.value;
        }
        if (def.type === OptionType.CUSTOM) return def.default ?? null;
        if (def.type === OptionType.COMPONENT) return def.default ?? null;
        if (def.type === OptionType.BIGINT) return def.default !== undefined ? String(def.default) : "0";
        return def.default ?? { string: "", number: 0, boolean: false, slider: 0 }[def.type];
    };

    // Equicord saves a change made inside a stored object or array. The same text gives the same objects.
    const liveSettings = new Map();
    const liveSetting = (path, raw, save) => {
        if (raw[0] !== "{" && raw[0] !== "[") return JSON.parse(raw);
        const known = liveSettings.get(path);
        if (known?.raw === raw) return known.value;
        const root = JSON.parse(raw);
        const entry = { raw };
        const proxies = new WeakMap();
        const changed = () => {
            entry.raw = JSON.stringify(root);
            if (save(entry.raw) !== false) return true;
            liveSettings.delete(path);
            return false;
        };
        const wrap = value => {
            if (value === null || typeof value !== "object") return value;
            if (!proxies.has(value)) {
                proxies.set(value, new Proxy(value, {
                    get: (target, key) => wrap(target[key]),
                    set(target, key, next) {
                        target[key] = next;
                        return changed();
                    },
                    deleteProperty(target, key) {
                        delete target[key];
                        return changed();
                    },
                }));
            }
            return proxies.get(value);
        };
        entry.value = wrap(root);
        liveSettings.set(path, entry);
        return entry.value;
    };

    const definePluginSettings = (def, checks) => {
        for (const [key, check] of Object.entries(checks ?? {})) Object.assign(def[key], check);
        for (const [key, option] of Object.entries(def)) {
            if (!/^[A-Za-z_]\w*$/.test(key) || key === "enabled") throw new TypeError(`invalid setting name ${key}`);
            if (!Object.values(OptionType).includes(option.type)) throw new TypeError(`setting ${key} has an unknown type`);
            if (option.type === OptionType.SELECT && !option.options?.length) throw new TypeError(`setting ${key} has no options`);
        }
        const pluginStore = quiet => {
            const proxy = new Proxy({}, {
                get: (_, key) => {
                    if (typeof key !== "string" || key.includes(".")) return undefined;
                    const option = Object.hasOwn(def, key) ? def[key] : undefined;
                    const raw = host.getSetting(key) ?? (option ? JSON.stringify(fallback(option)) : undefined);
                    if (raw === undefined) return undefined;
                    const path = `plugins.${manifest.name}.${key}`;
                    const value = liveSetting(quiet ? `plain:${path}` : path, raw, next => quiet
                        ? (settingSeen.delete(path), host.setSetting(key, next, true))
                        : changing(path, () => host.setSetting(key, next, false)));
                    if (option?.type !== OptionType.BIGINT) return value;
                    try {
                        return BigInt(value);
                    } catch {
                        return BigInt(option.default ?? 0);
                    }
                },
                set: (_, key, value) => {
                    if (typeof key !== "string" || key.includes(".")) return false;
                    const normalized = typeof value === "bigint" ? String(value) : value;
                    let encoded;
                    try {
                        encoded = JSON.stringify(normalized);
                    } catch {
                        return false;
                    }
                    if (encoded === undefined) return false;
                    const path = `plugins.${manifest.name}.${key}`;
                    if (!quiet) return changing(path, () => host.setSetting(key, encoded, false));
                    settingSeen.delete(path);
                    return host.setSetting(key, encoded, true);
                },
                has: (_, key) => Object.hasOwn(def, key),
                ownKeys: () => Reflect.ownKeys(def),
                getOwnPropertyDescriptor: (_, key) => Object.hasOwn(def, key)
                    ? { enumerable: true, configurable: true, value: proxy[key] }
                    : undefined,
            });
            return proxy;
        };
        const store = pluginStore(false);
        return Object.freeze({
            def,
            store,
            pluginName: manifest.name,
            plain: pluginStore(true),
            withPrivateSettings() {
                return this;
            },
        });
    };

    const settingsOp = (op, path, value, quiet) => {
        const res = JSON.parse(host.settingsOp(op, JSON.stringify({ path, value, quiet })));
        if (res?.error !== undefined) throw new Error(res.error);
        return res;
    };
    // A quiet write is one to PlainSettings, which no listener hears.
    const writeSetting = (op, path, value, quiet) => {
        if (!quiet) return changing(path, () => settingsOp(op, path, value));
        settingSeen.delete(path);
        return settingsOp(op, path, value, true);
    };
    const settingsNode = (path, quiet) => new Proxy({}, {
        get: (_, key) => {
            if (typeof key !== "string") return undefined;
            const child = path ? `${path}.${key}` : key;
            const res = settingsOp("get", child);
            if (res.node) return settingsNode(child, quiet);
            if (res.value === undefined) return undefined;
            return liveSetting(quiet ? `plain:${child}` : child, JSON.stringify(res.value),
                next => void writeSetting("set", child, JSON.parse(next), quiet));
        },
        set: (_, key, value) => {
            writeSetting("set", path ? `${path}.${key}` : key, value, quiet);
            return true;
        },
        deleteProperty: (_, key) => {
            writeSetting("delete", path ? `${path}.${key}` : key, undefined, quiet);
            return true;
        },
        has: (_, key) => settingsOp("keys", path).value.includes(key),
        ownKeys: () => settingsOp("keys", path).value,
        getOwnPropertyDescriptor(target, key) {
            return this.has(target, key) ? { enumerable: true, configurable: true, writable: true, value: this.get(target, key) } : undefined;
        },
    });
    const Settings = settingsNode("", false);
    const PlainSettings = settingsNode("", true);

    const settingWatchers = new Set();
    const settingSeen = new Map();
    let settingsListening = false;
    const notifySetting = key => {
        const { value } = settingsOp("get", key);
        const raw = JSON.stringify(value);
        if (settingSeen.get(key) === raw) return;
        settingSeen.set(key, raw);
        for (const watcher of settingWatchers) {
            if (watcher.kind === "path" && key !== watcher.path) continue;
            if (watcher.kind === "prefix" && key !== watcher.path && !key.startsWith(`${watcher.path}.`)) continue;
            guard(`setting ${key}`, () => watcher.callback(watcher.kind === "global" ? Settings : value, key));
        }
    };
    // The plugin's own writes are heard at once, the event that follows finds nothing new.
    const changing = (path, write) => {
        const read = () => JSON.stringify(settingsOp("get", path).value);
        const before = settingWatchers.size ? read() : undefined;
        const done = write();
        settingSeen.delete(path);
        if (settingWatchers.size && read() !== before) notifySetting(path);
        return done;
    };
    const watchSettings = (kind, path, callback) => {
        if (!settingsListening) {
            settingsListening = true;
            listen("after")("equicord:setting", notifySetting);
        }
        settingWatchers.add({ kind, path, callback });
    };
    const unwatchSettings = (kind, path, callback) => {
        for (const watcher of settingWatchers) {
            if (watcher.kind === kind && watcher.path === path && watcher.callback === callback) settingWatchers.delete(watcher);
        }
    };
    const SettingsStore = Object.freeze({
        store: Settings,
        plain: PlainSettings,
        addChangeListener: (path, callback) => watchSettings("path", path, callback),
        addPrefixChangeListener: (path, callback) => watchSettings("prefix", path, callback),
        addGlobalChangeListener: callback => watchSettings("global", "", callback),
        removeChangeListener: (path, callback) => unwatchSettings("path", path, callback),
        removePrefixChangeListener: (path, callback) => unwatchSettings("prefix", path, callback),
        removeGlobalChangeListener: callback => unwatchSettings("global", "", callback),
        markAsChanged() {
            for (const watcher of settingWatchers) {
                if (watcher.kind === "global") guard("setting", () => watcher.callback(PlainSettings, ""));
            }
        },
    });

    const storedSettings = name => settingsOp("stored", `plugins.${name}`).value;
    const migrateSettingFromStorage = (key, storageKey, accepts) => {
        const value = storage.get(storageKey);
        if (value === undefined || !accepts(value)) return;
        if (!storedSettings(manifest.name).includes(key) && !host.setSetting(key, JSON.stringify(value), false)) return;
        storage.delete(storageKey);
    };
    const moveSetting = (from, fromKey, to, toKey) => {
        if (storedSettings(from).includes(fromKey) && !storedSettings(to).includes(toKey)) {
            settingsOp("move", `plugins.${from}.${fromKey}`, `plugins.${to}.${toKey}`);
        }
    };
    const migratePluginSettings = (name, ...oldNames) => {
        if (storedSettings(name).length) return;
        const oldName = oldNames.find(old => storedSettings(old).length);
        if (oldName === undefined) return;
        log.info(`Migrating settings from old name ${oldName} to ${name}`);
        for (const key of storedSettings(oldName)) moveSetting(oldName, key, name, key);
    };
    const migratePluginSetting = (pluginName, newSetting, oldSetting) => moveSetting(pluginName, oldSetting, pluginName, newSetting);
    const migratePluginToSettings = (deleteOldSettings, newName, oldName, ...settingNames) => {
        if (settingsOp("get", `plugins.${oldName}.enabled`).value !== true) return;
        for (const settingName of settingNames) settingsOp("set", `plugins.${newName}.${settingName}`, true);
        settingsOp("set", `plugins.${newName}.enabled`, true);
        if (deleteOldSettings) settingsOp("delete", `plugins.${oldName}`);
    };
    const migrateSettingToPlugin = (newName, oldName, settingName) => {
        if (settingsOp("get", `plugins.${oldName}.enabled`).value !== true) return;
        if (!settingsOp("get", `plugins.${oldName}.${settingName}`).value) return;
        settingsOp("delete", `plugins.${oldName}.${settingName}`);
        settingsOp("set", `plugins.${newName}.enabled`, true);
    };
    const migrateSettingsFromPlugin = (newPlugin, oldPlugin, ...settings) => {
        for (const setting of settings) moveSetting(oldPlugin, setting, newPlugin, setting);
    };
    const migrateOldSettingToNewPlugin = (newPlugin, newSetting, oldPlugin, oldSetting) => moveSetting(oldPlugin, oldSetting, newPlugin, newSetting);

    const pluginInfo = name => {
        const info = JSON.parse(host.pluginInfo(name));
        return info && Object.freeze({ ...info, authors: Object.freeze(info.authors.map(Object.freeze)), tags: Object.freeze(info.tags) });
    };
    const isSettingHidden = (settings, setting) => "hidden" in setting
        && (typeof setting.hidden === "function" ? Boolean(setting.hidden.call(settings)) : Boolean(setting.hidden));
    const setPluginRunning = (plugin, running) => {
        const info = pluginInfo(String(plugin?.name ?? plugin));
        if (!info || info.started === running || (!running && info.required)) return false;
        writeSetting("set", `plugins.${info.name}.enabled`, running);
        return true;
    };
    const PluginManager = Object.freeze({
        plugins: new Proxy({}, {
            get: (_, key) => typeof key === "string" ? pluginInfo(key) ?? undefined : undefined,
            set: () => false,
            deleteProperty: () => false,
            has: (_, key) => typeof key === "string" && pluginInfo(key) !== null,
            ownKeys: () => JSON.parse(host.pluginInfo(null)),
            getOwnPropertyDescriptor(_, key) {
                const info = typeof key === "string" ? pluginInfo(key) : null;
                return info ? { enumerable: true, configurable: true, writable: false, value: info } : undefined;
            },
        }),
        isPluginEnabled: name => pluginInfo(String(name))?.required === true || settingsOp("get", `plugins.${name}.enabled`).value === true,
        isPluginRequired: name => pluginInfo(String(name))?.required ?? false,
        pluginRequiresRestart: plugin => plugin.requiresRestart === true,
        startPlugin: plugin => setPluginRunning(plugin, true),
        stopPlugin: plugin => setPluginRunning(plugin, false),
        startDependenciesRecursive: () => ({ restartNeeded: false, failures: [] }),
        isSettingHidden,
        isSettingDisabled: (settings, setting) => "disabled" in setting
            && (typeof setting.disabled === "function" ? Boolean(setting.disabled.call(settings)) : Boolean(setting.disabled)),
        hasAnyVisibleSettings: ({ settings }) => !!settings && Object.values(settings.def).some(setting => !isSettingHidden(settings, setting)),
    });

    const syncOp = (op, payload) => {
        const res = JSON.parse(host.syncOp(op, JSON.stringify(payload ?? {})));
        if (res.error !== undefined) throw new Error(res.error);
        return res.value;
    };
    const cloudRequest = (op, payload) => new Promise((resolve, reject) => {
        const id = host.requestId();
        requests.set(id, { resolve, reject, cloud: true });
        host.cloudRequest(op, id, JSON.stringify(payload ?? {}));
    });
    const settingsSync = Object.freeze({
        async importSettings(data, type = "all", cloud = false) {
            syncOp("import", { data: String(data), type, cloud: !!cloud });
        },
        async exportSettings({ syncDataStore = true, type = "all", minify = false } = {}) {
            return syncOp("export", { syncDataStore, type, minify });
        },
        async downloadSettingsBackup(type = "all", { minify = false } = {}) {
            await cloudRequest("download", { type, minify });
        },
        async uploadSettingsBackup(type = "all", showToast = true) {
            await cloudRequest("upload", { type, quiet: !showToast });
        },
        status: () => syncOp("status"),
        getCloudUrl: () => new (getUrlApis().URL)(syncOp("status").url),
        checkCloudUrlCsp: async () => true,
        areLocalSettingsDirty: () => syncOp("dirty"),
        markLocalSettingsDirty() {
            syncOp("setDirty", { dirty: true });
        },
        markLocalSettingsClean() {
            syncOp("setDirty", { dirty: false });
        },
        async authorizeCloud() {
            await cloudRequest("authorize");
        },
        async deauthorizeCloud() {
            await cloudRequest("deauthorize");
        },
        async putCloudSettings(manual) {
            await cloudRequest("push", { quiet: !manual });
        },
        getCloudSettings: (shouldNotify = true, force = false) => cloudRequest("pull", { quiet: !shouldNotify, force: !!force }),
        async deleteCloudSettings() {
            await cloudRequest("delete");
        },
        async eraseAllCloudData() {
            await cloudRequest("erase");
        },
        getAuthorization: () => cloudRequest("authorization"),
        getCloudAuth: () => cloudRequest("cloudAuth"),
        getCloudSyncDirection: () => syncOp("status").direction,
        setCloudSyncDirection(direction) {
            syncOp("direction", { direction });
        },
        shouldCloudSync: direction => [direction, "both"].includes(syncOp("status").direction),
    });

    const definePlugin = definition => {
        if (plugin) throw new Error("definePlugin was already called");
        plugin = definition;
        const settings = Object.entries(definition.settings?.def ?? {}).map(([key, def]) => ({
            key,
            label: def.displayName ?? key.replace(/([a-z\d])([A-Z])/g, "$1 $2").replace(/^./, c => c.toUpperCase()),
            description: def.description ?? "",
            default: fallback(def),
            choices: def.type === OptionType.SLIDER
                ? (def.markers ?? []).map(value => ({ label: String(value), value }))
                : def.options?.map(({ label, value }) => ({ label, value })) ?? [],
            marks: def.type === OptionType.SLIDER,
            stick: def.type === OptionType.SLIDER && def.stickToMarkers !== false,
            custom: def.type === OptionType.CUSTOM,
            component: def.type === OptionType.COMPONENT,
            restartNeeded: !!def.restartNeeded,
            hidden: typeof def.hidden !== "function" && !!def.hidden,
            // The settings page asks the plugin about these, see settingStates and checkSetting.
            checked: typeof def.hidden === "function" || !!def.disabled || !!def.isValid || !!def.placeholder || !!def.multiline || def.componentProps?.type === "password"
                || def.min !== undefined || def.max !== undefined,
        }));
        host.defineSettings(JSON.stringify(settings));
    };

    const native = {};
    for (const name of host.natives()) {
        native[name] = (...args) => {
            const result = JSON.parse(host.callNative(name, JSON.stringify(args)));
            if ("error" in result) throw new Error(result.error);
            return result.value ?? undefined;
        };
    }

    const queryStore = (op, a = "", b = "") => {
        const raw = host.storeQuery(String(op), String(a ?? ""), String(b ?? ""));
        const parsed = raw ? JSON.parse(raw) : null;
        return parsed === null ? undefined : parsed;
    };

    const sql = (query, args = []) => new Promise((resolve, reject) => {
        if (typeof query !== "string") throw new TypeError("query must be a string");
        if (args != null && !Array.isArray(args)) throw new TypeError("args must be an array");
        const id = host.requestId();
        requests.set(id, { resolve, reject, sql: true });
        host.sqlQuery(id, query, JSON.stringify(args ?? []));
    });

    const stores = Object.freeze({
        sql,
        me: () => queryStore("me"),
        status: () => queryStore("status") ?? { status: "online", activities: [] },
        user: id => queryStore("user", String(id)),
        guild: id => queryStore("guild", String(id)),
        guilds: () => queryStore("guilds") ?? [],
        channel: id => queryStore("channel", String(id)),
        channels: guildId => queryStore("channels", guildId ? String(guildId) : "") ?? [],
        cachedDmSummaries: () => queryStore("cachedDmSummaries") ?? [],
        unreadChannels: batch => queryStore("unreadChannels", batch === undefined ? "" : JSON.stringify(batch)) ?? [],
        joinedThreads: parentId => queryStore("joinedThreads", String(parentId)) ?? [],
        activeChannelId: () => queryStore("activeChannelId") ?? null,
        windowFocused: () => queryStore("windowFocused") ?? true,
        relationship: userId => queryStore("relationship", String(userId)),
        friends: () => queryStore("relationships", "1") ?? [],
        blocked: () => queryStore("relationships", "2") ?? [],
        voiceState: userId => queryStore("voiceState", String(userId)),
        voiceChannelUsers: channelId => queryStore("voiceChannelUsers", String(channelId)) ?? [],
        presence: userId => queryStore("presence", String(userId)),
        messages: (channelId, limit = 50) => queryStore("messages", String(channelId), String(limit)) ?? [],
        message: (channelId, messageId) => queryStore("message", String(channelId), String(messageId)),
        frecency: () => JSON.parse(host.frecencyOp("get", "")) ?? undefined,
        loadFrecency: async () => stores.frecency()
            ?? JSON.parse(host.frecencyOp("set", String((await request("GET")("/users/@me/settings-proto/2")).body?.settings ?? ""))),
        profile: (userId, guildId) => queryStore("profile", String(userId), guildId ? String(guildId) : ""),
    });

    const generateId = () => host.generateId();

    const dispatchLocal = (event, data) => {
        const error = host.dispatchLocal(String(event), JSON.stringify(data));
        if (error !== undefined) throw new Error(error);
    };

    const sendBotMessage = (channelId, options) => JSON.parse(host.sendBotMessage(String(channelId), JSON.stringify(options ?? {})));

    const ApplicationCommandType = Object.freeze({ CHAT_INPUT: 1, USER: 2, MESSAGE: 3, PRIMARY_ENTRY_POINT: 4 });
    const ApplicationCommandInputType = Object.freeze({ BUILT_IN: 0, BUILT_IN_TEXT: 1, BUILT_IN_INTEGRATION: 2, BOT: 3, PLACEHOLDER: 4 });
    const ApplicationCommandOptionType = Object.freeze({
        SUB_COMMAND: 1, SUB_COMMAND_GROUP: 2, STRING: 3, INTEGER: 4, BOOLEAN: 5, USER: 6, CHANNEL: 7, ROLE: 8,
        MENTIONABLE: 9, NUMBER: 10, ATTACHMENT: 11,
    });
    const Opt = ApplicationCommandOptionType;

    const findOption = (args, name, fallbackValue) => args.find(arg => arg.name === name)?.value ?? fallbackValue;

    const prepareOption = opt => {
        opt.displayName ||= opt.name;
        opt.displayDescription ||= opt.description;
        opt.options?.forEach(option => {
            option.choices?.forEach(choice => choice.displayName ||= choice.name);
            prepareOption(option);
        });
        return opt;
    };

    const mentions = {
        [Opt.USER]: /^(?:<@!?(\d+)>|(\d+))$/,
        [Opt.CHANNEL]: /^(?:<#(\d+)>|(\d+))$/,
        [Opt.ROLE]: /^(?:<@&(\d+)>|(\d+))$/,
        [Opt.MENTIONABLE]: /^(?:<@[!&]?(\d+)>|(\d+))$/,
    };
    const booleans = { true: true, yes: true, on: true, 1: true, false: false, no: false, off: false, 0: false };
    const convertOption = (option, raw) => {
        if (option.choices?.length) {
            const choice = option.choices.find(({ name, label, displayName, value }) => String(value) === raw
                || [name, label, displayName].some(text => text?.toLowerCase() === raw.toLowerCase()));
            if (!choice) throw new Error(`${option.name} must be one of ${option.choices.map(({ name, label, value }) => name ?? label ?? value).join(", ")}`);
            return choice.value;
        }
        switch (option.type) {
            case Opt.INTEGER:
                if (!/^-?\d+$/.test(raw)) throw new Error(`${option.name} must be a whole number`);
                return Number(raw);
            case Opt.NUMBER:
                if (raw === "" || !Number.isFinite(Number(raw))) throw new Error(`${option.name} must be a number`);
                return Number(raw);
            case Opt.BOOLEAN:
                if (!Object.hasOwn(booleans, raw.toLowerCase())) throw new Error(`${option.name} must be true or false`);
                return booleans[raw.toLowerCase()];
            case Opt.USER:
            case Opt.CHANNEL:
            case Opt.ROLE:
            case Opt.MENTIONABLE: {
                const match = mentions[option.type].exec(raw);
                if (!match) throw new Error(`${option.name} must be a mention or an id`);
                return match[1] ?? match[2];
            }
            case Opt.ATTACHMENT:
                throw new Error(`${option.name} needs a file, which a typed command cannot carry`);
            default:
                return raw;
        }
    };

    const unquote = raw => /^"(?:[^"\\]|\\.)*"$/s.test(raw) ? raw.slice(1, -1).replace(/\\(.)/gs, "$1") : raw;

    // Tokens are words or "quoted text". `option:` names the value after it, and an unquoted string runs to the next name.
    // Other words fill required options first, and a string option with only optional ones after it takes the rest.
    const parseOptions = (options, text) => {
        const values = new Map();
        const positional = [];
        let open = null;
        for (const match of text.matchAll(/([\p{L}\p{N}_-]+):(?:"(?:[^"\\]|\\.)*"|\S*)|"(?:[^"\\]|\\.)*"|\S+/gsu)) {
            const end = match.index + match[0].length;
            const option = match[1] !== undefined && options.find(({ name }) => name === match[1].toLowerCase());
            const isText = option && option.type === Opt.STRING && !option.choices?.length;
            if (option) {
                const start = match.index + match[1].length + 1;
                values.set(option, unquote(text.slice(start, end)));
                open = start === end || isText && text[start] !== '"' ? { option, start, isText } : null;
            } else if (open) {
                values.set(open.option, unquote(text.slice(open.start, end).trimStart()));
                if (!open.isText) open = null;
            } else positional.push({ start: match.index, end, raw: unquote(match[0]) });
        }
        const unset = options.filter(option => !values.has(option)).sort((a, b) => Boolean(b.required) - Boolean(a.required));
        for (const [index, option] of unset.entries()) {
            if (!positional.length) break;
            const rest = option.type === Opt.STRING && !option.choices?.length && !unset.slice(index + 1).some(other => other.required);
            if (rest && positional.length > 1) {
                values.set(option, text.slice(positional[0].start, positional.at(-1).end));
                positional.length = 0;
            } else values.set(option, positional.shift().raw);
        }
        if (positional.length) throw new Error(`Unexpected ${positional[0].raw}`);
        const missing = options.find(option => option.required && !values.has(option));
        if (missing) throw new Error(`${missing.name} is required`);
        return options.filter(option => values.has(option)).map(option => ({
            type: option.type, name: option.name, value: convertOption(option, values.get(option)), focused: undefined, options: [],
        }));
    };

    const registeredCommands = new Map();

    const DraftType = Object.freeze({
        ChannelMessage: 0, ThreadSettings: 1, FirstThreadMessage: 2, ApplicationLauncherCommand: 3, Poll: 4, SlashCommand: 5,
        ForwardContextMessage: 6, InteractionModal: 7, ScheduledMessage: 8,
    });
    // Files picked for a command's ATTACHMENT options, by channel, under the option name as upstream's upload id.
    const commandUploads = new Map();
    const readUpload = (id, offset) => new Promise((resolve, reject) => {
        const request = host.requestId();
        requests.set(request, { resolve, reject, file: "upload" });
        host.readUpload(request, id, offset);
    });
    const imageTypes = { png: "image/png", jpg: "image/jpeg", jpeg: "image/jpeg", gif: "image/gif", webp: "image/webp", avif: "image/avif", bmp: "image/bmp" };
    const cloudUpload = (option, { id, filename, size }) => {
        const mimeType = imageTypes[filename.split(".").pop().toLowerCase()] ?? "application/octet-stream";
        const bytes = async () => {
            let out;
            for (let offset = 0; !out || offset < out.length;) {
                const { size, chunk } = await readUpload(id, offset);
                out ??= new Uint8Array(size);
                if (!chunk.length) return out.slice(0, offset);
                out.set(chunk.subarray(0, out.length - offset), offset);
                offset += chunk.length;
            }
            return out;
        };
        const file = Object.freeze({
            name: filename, size, type: mimeType, lastModified: Date.now(),
            bytes, arrayBuffer: async () => (await bytes()).buffer, text: async () => new (getCodecApis().TextDecoder)().decode(await bytes()),
        });
        return Object.freeze({ id: option, filename, size, mimeType, isImage: mimeType.startsWith("image/"), isVideo: false, item: Object.freeze({ file, platform: 1 }) });
    };
    const uploadsOf = (channelId, draftType) => draftType === DraftType.SlashCommand ? [...commandUploads.get(String(channelId))?.values() ?? []] : [];
    const uploads = Object.freeze({
        getUpload: (channelId, uploadId, draftType) => uploadsOf(channelId, draftType).find(upload => upload.id === uploadId),
        getUploads: uploadsOf,
        getFirstUpload: (channelId, draftType) => uploadsOf(channelId, draftType)[0] ?? null,
        getUploadCount: (channelId, draftType) => uploadsOf(channelId, draftType).length,
        clearAll: (channelId, draftType) => {
            if (draftType === DraftType.SlashCommand) commandUploads.delete(String(channelId));
        },
    });

    const commandFailed = (command, channelId, error) => {
        log.error(`/${command.name}:`, error);
        sendBotMessage(channelId, {
            content: `An Error occurred while executing command "${command.name}":\n\`\`\`\n${error instanceof Error ? error.message : String(error)}\n\`\`\``,
        });
    };

    const commandResult = (command, message, result) => {
        if (typeof result?.reply === "string") sendBotMessage(message.channelId, { content: result.reply });
        else if (typeof result?.content === "string" && result.content && command.inputType !== ApplicationCommandInputType.BUILT_IN) {
            request("POST")({
                url: `/channels/${encodeURIComponent(message.channelId)}/messages`,
                body: { content: result.content },
            }).catch(error => commandFailed(command, message.channelId, error));
        }
    };

    const runCommand = (command, message, text, native) => {
        // `usage` marks a command that reads its own text.
        if (typeof command.usage === "string") {
            return command.execute({
                channelId: message.channelId,
                content: message.content.trim(),
                rawArgs: text,
                args: text ? text.split(/\s+/) : [],
                message,
            });
        }
        const channel = stores.channel(message.channelId) ?? { id: message.channelId };
        const ctx = {
            channel,
            guild: channel.guild_id ? stores.guild(channel.guild_id) : undefined,
            messageReference: message.messageReference,
        };
        if (command.predicate && !command.predicate(ctx)) return { cancel: false };
        let target = command;
        let args;
        try {
            if (command.options?.[0]?.type === Opt.SUB_COMMAND) {
                const name = /^\S*/.exec(text)[0].toLowerCase();
                const sub = command.options.find(option => option.name === name);
                if (!sub) throw new Error(`Pick one of ${command.options.map(option => option.name).join(", ")}`);
                target = { ...command, ...sub, name: `${command.name} ${sub.name}`, rootCommand: command };
                text = text.slice(name.length).trimStart();
            }
            if (native?.some(({ upload }) => upload)) {
                commandUploads.set(message.channelId, new Map(native.filter(({ upload }) => upload).map(({ name, upload }) => [name, cloudUpload(name, upload)])));
            }
            args = native && target === command
                ? native.map(({ name, value }) => {
                    const option = command.options?.find(option => option.name === name) ?? { name, type: Opt.STRING };
                    const converted = option.choices?.length ? convertOption(option, String(value)) : value;
                    return { type: option.type, name, value: converted, focused: undefined, options: [] };
                })
                : parseOptions(target.options ?? [], text);
        } catch (error) {
            return { reply: `/${target.name}: ${error.message}` };
        }
        return target.execute(args, ctx);
    };

    const onCommandSend = message => {
        const match = /^\s*\/(\S+)(?:\s+([\s\S]*))?$/.exec(message?.content ?? "");
        const command = match && registeredCommands.get(match[1].toLowerCase());
        if (!command) return message;
        // Phoenix keeps the cancelled send as a failed message under its nonce.
        const cancel = () => {
            if (message.nonce) {
                try {
                    dispatchLocal("MESSAGE_DELETE", { id: message.nonce, channel_id: message.channelId });
                } catch { }
            }
            return false;
        };
        const native = JSON.parse(host.takeCommandArgs(message.content) ?? "null");
        const run = () => runCommand(command, message, (match[2] ?? "").trim(), native);
        if (command.inputType === ApplicationCommandInputType.BUILT_IN && !command.predicate) {
            setTimeout(async () => {
                try {
                    commandResult(command, message, await run());
                } catch (error) {
                    commandFailed(command, message.channelId, error);
                }
            }, 0);
            return cancel();
        }
        let result;
        try {
            result = run();
        } catch (error) {
            commandFailed(command, message.channelId, error);
            return cancel();
        }
        if (typeof result?.then === "function") {
            result.then(
                resolved => commandResult(command, message, resolved),
                error => commandFailed(command, message.channelId, error),
            );
            return cancel();
        }
        if (result?.cancel === false) return message;
        if (typeof result?.content === "string" && command.inputType !== ApplicationCommandInputType.BUILT_IN) {
            message.content = result.content;
            return message;
        }
        commandResult(command, message, result);
        return cancel();
    };

    const registerCommand = command => {
        if (typeof command?.name !== "string") throw new TypeError("command requires a name");
        const name = command.name.trim().replace(/^\/+/, "").toLowerCase();
        if (!/^[-_\p{L}\p{N}]{1,32}$/u.test(name)) throw new TypeError("a command name is 1 to 32 letters, digits, - or _");
        const subs = command.options?.[0]?.type === Opt.SUB_COMMAND;
        if (subs && !command.options.every(option => option.type === Opt.SUB_COMMAND)) {
            throw new TypeError("When specifying sub-command options, all options must be sub-commands.");
        }
        if (typeof command.execute !== "function" && !(subs && command.options.every(option => option.execute))) {
            throw new TypeError(`command ${name} needs an execute function`);
        }
        if (registeredCommands.has(name) || !host.registerCommand(name, JSON.stringify({ ...command, name }))) {
            throw new Error(`Command '${name}' already exists.`);
        }
        if (!registeredCommands.size) commandSends = listen("before")("equicord:send", onCommandSend);
        const registered = { ...command, name };
        registeredCommands.set(name, registered);
        return () => registeredCommands.get(name) === registered && unregisterCommand(name);
    };
    let commandSends = null;
    const unregisterCommand = name => {
        const key = String(name).toLowerCase();
        if (!registeredCommands.delete(key)) return false;
        host.unregisterCommand(key);
        if (!registeredCommands.size) commandSends();
        return true;
    };

    const commands = Object.freeze({
        register: registerCommand,
        unregister: unregisterCommand,
        list: () => JSON.parse(host.listCommands() || "[]"),
        sendBotMessage,
        findOption,
        generateId,
        prepareOption,
        ApplicationCommandType,
        ApplicationCommandInputType,
        ApplicationCommandOptionType,
        DraftType,
        uploads,
        OptionalMessageOption: Object.freeze({
            name: "message", displayName: "message", description: "Your message", displayDescription: "Your message", type: Opt.STRING, required: false,
        }),
        RequiredMessageOption: Object.freeze({
            name: "message", displayName: "message", description: "Your message", displayDescription: "Your message", type: Opt.STRING, required: true,
        }),
    });

    const outboundKey = opOrName => {
        if (opOrName === "*" || opOrName === undefined || opOrName === null) return "equicord:out:*";
        if (typeof opOrName === "number") return `equicord:out:${host.gatewayOpName(opOrName)}`;
        const str = String(opOrName).trim();
        if (str === "*") return "equicord:out:*";
        if (/^\d+$/.test(str)) return `equicord:out:${host.gatewayOpName(Number(str))}`;
        return `equicord:out:${str.toUpperCase()}`;
    };

    const surfaceProviders = new Map();
    const failedSurfaceProviders = new WeakSet();
    const refreshingSurfaces = new Set();
    const surfaceFrames = new Map();
    const surfaceElements = new Map();
    const surfaceTargets = new Map();
    const surfaceRecords = new WeakMap();
    const releaseSurfaceTarget = new FinalizationRegistry(id => {
        if (!surfaceTargets.get(id)?.deref()) surfaceTargets.delete(id);
    });
    const surfaceRefs = new Map();
    const surfaceEventCallbacks = new Map();
    const surfaceEventProperties = [
        "onMouseDownCapture", "onMouseOverCapture", "onMouseOutCapture", "onFocusCapture", "onBlurCapture", "onMouseMoveCapture",
        "onMouseEnterCapture", "onMouseLeaveCapture",
    ];

    const surfaceElement = (id, surface, bounds, nativeId, ancestors) => {
        const instance = { bounds, ancestors, value: null };
        instance.value = Object.freeze({
            id, surface, nativeId,
            contains(node) {
                return node === instance.value || surfaceRecords.get(node)?.ancestors.includes(id) === true;
            },
            getBoundingClientRect() {
                const [x, y, width, height] = instance.bounds;
                return Object.freeze({ x, y, width, height, top: y, left: x, right: x + width, bottom: y + height });
            },
        });
        surfaceRecords.set(instance.value, instance);
        return instance;
    };

    const eventSurfaceElement = ({ id, surface, bounds, nativeId }, ancestors) => {
        const mounted = surfaceElements.get(id);
        if (mounted) return mounted.value;
        const existing = surfaceTargets.get(id)?.deref();
        if (existing) {
            existing.bounds = bounds;
            existing.ancestors = ancestors;
            return existing.value;
        }
        const instance = surfaceElement(id, surface, bounds, nativeId, ancestors);
        surfaceTargets.set(id, new WeakRef(instance));
        releaseSurfaceTarget.register(instance, id);
        return instance.value;
    };

    const eventSurfacePath = (target, fallback) => {
        if (!target) return fallback ? [fallback] : [];
        if (!target.bounds) return [Object.freeze(target)];
        const path = [];
        const ancestors = [];
        for (const snapshot of [...(target.parents ?? [])].reverse().concat(target)) {
            path.push(eventSurfaceElement(snapshot, ancestors.slice()));
            ancestors.push(snapshot.id);
        }
        return path.reverse();
    };
    let nextSurfaceProvider = 0;
    let surfaceProvidersRunning = false;

    const syncSurfaceRef = entry => {
        for (const id of entry.elements) {
            if (!entry.active) return;
            if (!surfaceElements.has(id)) {
                entry.elements.delete(id);
                guard("surface ref", () => entry.callback(null));
            }
        }
        for (const [id, instance] of surfaceElements) {
            if (!entry.active) return;
            if (instance.value.surface === entry.surface && !entry.elements.has(id)) {
                entry.elements.add(id);
                guard("surface ref", () => entry.callback(instance.value));
            }
        }
    };

    const setSurfaceRef = (surface, id, callback) => {
        const old = surfaceRefs.get(id);
        if (old?.callback === callback) return;
        if (old) {
            surfaceRefs.delete(id);
            old.active = false;
            for (const _ of old.elements) guard("surface ref", () => old.callback(null));
        }
        if (callback) {
            const entry = { surface, callback, active: true, elements: new Set() };
            surfaceRefs.set(id, entry);
            syncSurfaceRef(entry);
        }
    };

    const refreshSurface = surface => {
        const providers = surfaceProviders.get(surface);
        if (!surfaceProvidersRunning || !providers || refreshingSurfaces.has(surface)) return;
        refreshingSurfaces.add(surface);
        try {
            for (const [provider, id] of providers) {
                try {
                    const provided = provider();
                    const props = Object.create(null);
                    for (const [key, value] of Object.entries(provided ?? {})) {
                        if (key.startsWith("data-") && typeof value === "string") props[key] = value;
                        if (key === "style" && value != null) {
                            if (typeof value !== "object" || Array.isArray(value)) {
                                throw new TypeError("expected CSS property names and values");
                            }
                            // A shorthand and its longhands follow the provider's declaration order.
                            props.style = Object.entries(value);
                        }
                    }
                    const ref = typeof provided?.ref === "function" ? provided.ref : undefined;
                    if (ref) props.observeRef = true;
                    const callbacks = Object.create(null);
                    let mask = 0;
                    for (const [index, property] of surfaceEventProperties.entries()) {
                        if (typeof provided?.[property] === "function") {
                            callbacks[property] = provided[property];
                            mask |= 1 << index;
                        }
                    }
                    if (mask) props.observeEvents = mask;
                    if (providers.get(provider) !== id) continue;
                    const error = host.publishSurfaceProps(surface, id, JSON.stringify(props));
                    if (error) throw new Error(error);
                    if (mask) surfaceEventCallbacks.set(id, callbacks);
                    else surfaceEventCallbacks.delete(id);
                    setSurfaceRef(surface, id, ref);
                } catch (error) {
                    if (providers.get(provider) === id) {
                        host.publishSurfaceProps(surface, id, "{}");
                        surfaceEventCallbacks.delete(id);
                        setSurfaceRef(surface, id, undefined);
                    }
                    if (!failedSurfaceProviders.has(provider)) {
                        failedSurfaceProviders.add(provider);
                        log.error(`Surface props provider failed for ${surface}`, error);
                    }
                }
            }
        } finally {
            refreshingSurfaces.delete(surface);
        }
    };

    const notifySurfaceClassesChanged = surface => {
        if (!surfaceProvidersRunning || refreshingSurfaces.has(surface)) return;
        refreshSurface(surface);
        host.requestSurfaceRefresh(surface);
    };

    const SurfaceClasses = Object.freeze({
        isAvailable: host.surfaceClassesAvailable,
        addSurfacePropsProvider(surface, provider) {
            if (!surfaceProvidersRunning) throw new Error("register surface providers while the plugin is running");
            if (typeof provider !== "function") throw new TypeError("expected a surface props provider");
            let providers = surfaceProviders.get(surface);
            let id = providers?.get(provider);
            if (id === undefined) {
                id = ++nextSurfaceProvider;
                const error = host.publishSurfaceProps(surface, id, "{}");
                if (error) throw new Error(error);
                if (!providers) surfaceProviders.set(surface, providers = new Map());
                providers.set(provider, id);
            }
            notifySurfaceClassesChanged(surface);
            return () => {
                if (providers.get(provider) !== id || surfaceProviders.get(surface) !== providers) return;
                providers.delete(provider);
                host.removeSurfaceProvider(surface, id);
                surfaceEventCallbacks.delete(id);
                setSurfaceRef(surface, id, undefined);
                if (!providers.size) surfaceProviders.delete(surface);
                notifySurfaceClassesChanged(surface);
            };
        },
        notifySurfaceClassesChanged,
        getSurfaceData: surface => Object.freeze(JSON.parse(host.surfaceData(surface))),
    });

    function messageEmojis(message) {
        const suppliedValid = Array.isArray(message.validNonShortcutEmojis) ? message.validNonShortcutEmojis : null;
        const suppliedInvalid = Array.isArray(message.invalidEmojis) ? message.invalidEmojis : null;
        if (suppliedValid && suppliedInvalid) return;
        const supplied = new Set([...(suppliedValid ?? []), ...(suppliedInvalid ?? [])].map(emoji => String(emoji.id)));
        const matches = [...String(message.content ?? "").matchAll(/\\[\s\S]|(`+)[\s\S]*?\1|<(a?):(\w+):(\d+)>/g)].filter(match => match[4]);
        const known = new Map();
        let resolved = false;
        if (matches.length) {
            const ids = new Set(matches.map(match => match[4]));
            const me = stores.me();
            const channel = stores.channel(message.channelId);
            const guilds = stores.guilds();
            const destination = guilds.find(guild => guild.id === channel?.guild_id);
            resolved = Boolean(me && channel && (!channel.guild_id || destination));
            const self = me && destination?.members?.find(member => (member.user?.id ?? member.user_id) === me.id);
            let external = true;
            if (self && destination.owner_id !== me.id && destination.roles?.some(role => role.id === destination.id)) {
                const roles = new Set(self.roles ?? []);
                const permissions = destination.roles.reduce((bits, role) =>
                    role.id === destination.id || roles.has(role.id) ? bits | BigInt(role.permissions ?? 0) : bits, 0n);
                if (!(permissions & 8n)) {
                    const source = [10, 11, 12].includes(channel.type) ? stores.channel(channel.parent_id) ?? channel : channel;
                    const overwrites = source.permission_overwrites ?? [];
                    const bit = 1n << 18n;
                    external = Boolean(permissions & bit);
                    for (const group of [
                        overwrites.filter(ow => ow.id === destination.id),
                        overwrites.filter(ow => roles.has(ow.id)),
                        overwrites.filter(ow => ow.id === me.id),
                    ]) {
                        if (group.some(ow => BigInt(ow.deny ?? 0) & bit)) external = false;
                        if (group.some(ow => BigInt(ow.allow ?? 0) & bit)) external = true;
                    }
                }
            }
            for (const guild of guilds) {
                for (const emoji of guild.emojis ?? []) {
                    if (!ids.has(emoji.id)) continue;
                    const member = me && guild.members?.find(member => (member.user?.id ?? member.user_id) === me.id);
                    const restricted = emoji.roles?.length && me && !emoji.roles.some(role => member?.roles?.includes(role));
                    const outside = channel && channel.guild_id !== guild.id;
                    const premium = !emoji.managed && me && !me.premium_type;
                    const unavailable = emoji.available === false || restricted || (outside && !external)
                        || (premium && (emoji.animated || outside));
                    known.set(emoji.id, { emoji: { ...emoji, guildId: guild.id }, unavailable });
                }
            }
        }
        const valid = [], invalid = [];
        for (const [, , animated, name, id] of matches) {
            if (supplied.has(id)) continue;
            const { emoji, unavailable } = known.get(id) ?? {};
            const rejected = suppliedValid || (!suppliedInvalid && (unavailable || (!emoji && resolved)));
            const list = rejected ? invalid : valid;
            list.push({ ...emoji, id, name: emoji?.name ?? name, originalName: name, animated: emoji?.animated ?? (animated === "a") });
        }
        Object.defineProperties(message, {
            validNonShortcutEmojis: { value: suppliedValid ?? valid, configurable: true },
            invalidEmojis: { value: suppliedInvalid ?? invalid, configurable: true },
        });
    }

    const equicord = Object.freeze({
        name: manifest.name,
        manifest: Object.freeze(manifest),
        OptionType,
        definePlugin,
        definePluginSettings,
        openSettingsTab: () => host.settingsTab("open"),
        refreshSettingsTab: () => host.settingsTab("refresh"),
        iconNames: () => host.iconNames(),
        Settings,
        PlainSettings,
        SettingsStore,
        migratePluginSettings,
        migrateSettingFromStorage,
        migratePluginSetting,
        migratePluginToSettings,
        migrateSettingToPlugin,
        migrateSettingsFromPlugin,
        migrateOldSettingToNewPlugin,
        settingsSync,
        PluginManager,
        log,
        storage,
        tweaks: Object.freeze({
            set(name, value = true) {
                if (typeof value !== "boolean") throw new TypeError("expected a boolean");
                const res = JSON.parse(host.tweakOp("set", JSON.stringify({ name: String(name), value })));
                return Boolean(res.ok);
            },
            unset(name) {
                host.tweakOp("unset", JSON.stringify({ name: String(name) }));
            },
        }),
        SurfaceClasses,
        stores,
        commands,
        gateway: Object.freeze({
            before: listen("before"),
            on: listen("after"),
            beforeSend: (opOrName, handler) => listen("before")(outboundKey(opOrName), frame => {
                const res = handler(frame.d, frame);
                if (res === false) return false;
                if (res !== undefined) {
                    return { ...frame, d: res };
                }
                return frame;
            }),
            onSend: (opOrName, handler) => listen("after")(outboundKey(opOrName), frame => {
                handler(frame.d, frame);
            }),
            send(op, d = null) {
                const res = JSON.parse(host.sendGateway(Number(op) | 0, JSON.stringify(d === undefined ? null : d)));
                if (res.error !== undefined) throw new Error(res.error);
            },
            dispatch: dispatchLocal,
        }),
        RestAPI: Object.freeze({
            get: request("GET"), post: request("POST"), put: request("PUT"), patch: request("PATCH"), del: request("DELETE"),
            onBeforeRequest: handler => listen("before")("equicord:rest-before", req => {
                const res = handler(req);
                if (res === false || res?.cancel) return false;
                return req;
            }),
        }),
        native: Object.freeze(native),
        composer: Object.freeze({
            getDraft: channelId => native.getDraft?.(String(channelId)) ?? "",
            getDrafts: () => native.getDrafts?.() ?? [],
            insertText: text => native.insertText?.(String(text)),
            setDraft: text => native.setDraft?.(String(text)),
        }),
        messages: Object.freeze({
            onBeforeSend: handler => listen("before")("equicord:send", message => {
                const { channelId, content } = message;
                messageEmojis(message);
                const stickerIds = message.stickerIds ?? [];
                const uploads = message.uploads ?? message.attachments ?? [];
                const options = { channelId, content, command: null, location: "chat_input", uploads, stickerIds, stickers: stickerIds, messageReference: message.messageReference };
                const props = { content, uploads, channel: stores.channel(channelId) ?? { id: channelId }, hasStickers: stickerIds.length > 0 };
                const result = handler(channelId, message, options, props);
                return result instanceof Promise ? result.then(res => res?.cancel ? false : message) : result?.cancel ? false : message;
            }),
            onBeforeEdit: handler => listen("before")("equicord:edit", message => {
                messageEmojis(message);
                const result = handler(message.channelId, message.messageId, message);
                return result instanceof Promise ? result.then(res => res?.cancel ? false : message) : result?.cancel ? false : message;
            }),
            onClick: handler => listen("before")("equicord:message-click", payload => {
                const { channelId, messageId, event } = payload;
                const message = { id: messageId, channel_id: channelId, ...stores.message(channelId, messageId) };
                handler(message, stores.channel(channelId) ?? { id: channelId }, {
                    ...event,
                    target: { messageId, channelId },
                    get defaultPrevented() { return Boolean(payload.flags & 1); },
                    preventDefault() { payload.flags |= 1; },
                    stopPropagation() { payload.flags |= 2; },
                });
                return payload;
            }),
            sendBotMessage,
            updateMessage(channelId, messageId, patch = {}) {
                return Boolean(host.updateMessage(String(channelId), String(messageId), JSON.stringify(patch ?? {})));
            },
        }),
        users: Object.freeze({
            get(id) {
                const user = host.getUser(String(id));
                return user ? JSON.parse(user) : undefined;
            },
        }),
        images: Object.freeze({
            decode: bytes => imageJob("decode", [bytes]),
            async text(width, text, { font = "sans-serif", size = 16, padding = 0, color = 0x000000ff, background = 0 } = {}) {
                if (typeof text !== "string" || text.length > 2048) throw new RangeError("Invalid image text.");
                return (await imageJob("text", [{ text, font, size, padding, color, background }], width))[0];
            },
            async canvas(width, height, layers = []) {
                return (await imageJob("canvas", layers, width, height))[0];
            },
            encodePng: image => imageJob("png", [image]),
            encodeGif: frames => imageJob("gif", frames, frames[0]?.width, frames[0]?.height),
        }),
        files: Object.freeze({
            pickJson() {
                return new Promise((resolve, reject) => {
                    const id = host.requestId();
                    requests.set(id, { resolve, reject, file: "pick" });
                    host.pickFile(id);
                });
            },
            pickFiles({ accept = "", multiple = false } = {}) {
                return new Promise((resolve, reject) => {
                    const id = host.requestId();
                    requests.set(id, { resolve, reject, file: "pickFiles" });
                    host.pickFiles(id, String(accept), Boolean(multiple));
                });
            },
            saveJson(defaultName, content) {
                return new Promise((resolve, reject) => {
                    const id = host.requestId();
                    requests.set(id, { resolve, reject, file: "save" });
                    host.saveFile(id, String(defaultName), String(content));
                });
            },
            saveBytes(defaultName, bytes) {
                return new Promise((resolve, reject) => {
                    const id = host.requestId();
                    requests.set(id, { resolve, reject, file: "save" });
                    host.saveBytes(id, String(defaultName), bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes));
                });
            },
            zipSync(files, { level = 6 } = {}) {
                const entries = Object.entries(files);
                return host.zip(entries.map(([name]) => name), entries.map(([, bytes]) => bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes)), Number(level));
            },
        }),
        dataStore: (() => {
            // IndexedDB keeps these, JSON does not.
            const pack = function (key, value) {
                const raw = this[key];
                if (raw instanceof Map) return { "equicord:Map": [...raw] };
                if (raw instanceof Set) return { "equicord:Set": [...raw] };
                if (raw instanceof Date) return { "equicord:Date": raw.getTime() };
                if (raw instanceof RegExp) return { "equicord:RegExp": [raw.source, raw.flags] };
                if (raw === undefined) return { "equicord:undefined": true };
                if (typeof raw === "bigint") return { "equicord:BigInt": String(raw) };
                if (typeof raw === "number" && (!Number.isFinite(raw) || Object.is(raw, -0))) {
                    return { "equicord:Number": Object.is(raw, -0) ? "-0" : String(raw) };
                }
                if (raw instanceof ArrayBuffer || ArrayBuffer.isView(raw)) {
                    const bytes = ArrayBuffer.isView(raw)
                        ? new Uint8Array(raw.buffer, raw.byteOffset, raw.byteLength)
                        : new Uint8Array(raw);
                    return { "equicord:Binary": [Object.prototype.toString.call(raw).slice(8, -1), Array.from(bytes)] };
                }
                return value;
            };
            // A reviver that returns undefined deletes the property, so the parent puts it back.
            const missing = Symbol();
            const unpack = (_, value) => {
                if (value === null || typeof value !== "object") return value;
                for (const key in value) if (value[key] === missing) value[key] = undefined;
                if (value["equicord:undefined"] === true) return missing;
                if (Array.isArray(value["equicord:Map"])) return new Map(value["equicord:Map"]);
                if (Array.isArray(value["equicord:Set"])) return new Set(value["equicord:Set"]);
                if (typeof value["equicord:Date"] === "number") return new Date(value["equicord:Date"]);
                if (Array.isArray(value["equicord:RegExp"])) return new RegExp(...value["equicord:RegExp"]);
                if (typeof value["equicord:BigInt"] === "string") return BigInt(value["equicord:BigInt"]);
                if (typeof value["equicord:Number"] === "string") return Number(value["equicord:Number"]);
                if (Array.isArray(value["equicord:Binary"])) {
                    const [type, bytes] = value["equicord:Binary"];
                    const { buffer } = Uint8Array.from(bytes);
                    return type === "ArrayBuffer" ? buffer : new globalThis[type](buffer);
                }
                return value;
            };
            const callStore = (storeName, op, payload) => {
                const res = JSON.parse(host.dataStoreOp(storeName, op, JSON.stringify(payload ?? {}, pack)), unpack);
                if (res.error !== undefined) throw new Error(res.error);
                return res.value;
            };
            const read = (storeName, key) => {
                const res = callStore(storeName, "get", { key: storeKey(key) });
                return res.found ? res.value : undefined;
            };
            const storeKey = key => {
                if (typeof key === "string") return key;
                if (typeof key !== "number" && !(key instanceof Date) && !Array.isArray(key)) {
                    throw new TypeError("a DataStore key is a string, number, Date or array");
                }
                return `\u0001${JSON.stringify(key, pack)}`;
            };
            const keyOf = stored => stored.startsWith("\u0001") ? JSON.parse(stored.slice(1), unpack) : stored;
            // IndexedDB's key order: numbers, dates, strings, arrays.
            const rank = key => typeof key === "number" ? 0 : key instanceof Date ? 1 : typeof key === "string" ? 2 : 3;
            const compare = (a, b) => {
                if (rank(a) !== rank(b)) return rank(a) - rank(b);
                if (!Array.isArray(a)) return a < b ? -1 : a > b ? 1 : 0;
                for (let i = 0; i < Math.min(a.length, b.length); i++) {
                    const order = compare(a[i], b[i]);
                    if (order) return order;
                }
                return a.length - b.length;
            };
            const sorted = storeName => callStore(storeName, "entries", {})
                .map(([key, value]) => [keyOf(key), value])
                .sort(([a], [b]) => compare(a, b));
            const makeApi = (storeName = null) => Object.freeze({
                async get(key) {
                    return read(storeName, key);
                },
                async set(key, value) {
                    callStore(storeName, "set", { key: storeKey(key), value });
                },
                async getMany(keys) {
                    return Array.from(keys, key => read(storeName, key));
                },
                async setMany(entries) {
                    callStore(storeName, "setMany", {
                        entries: Array.from(entries, ([k, v]) => [storeKey(k), v]),
                    });
                },
                async update(key, updater) {
                    let next = updater(read(storeName, key));
                    // Awaiting a plain value would let another update read the old one.
                    if (typeof next?.then === "function") next = await next;
                    callStore(storeName, "set", { key: storeKey(key), value: next });
                },
                async del(key) {
                    callStore(storeName, "del", { key: storeKey(key) });
                },
                async delMany(keys) {
                    callStore(storeName, "delMany", { keys: Array.from(keys, storeKey) });
                },
                async clear() {
                    callStore(storeName, "clear", {});
                },
                async keys() {
                    return callStore(storeName, "keys", {}).map(keyOf).sort(compare);
                },
                async values() {
                    return sorted(storeName).map(([, value]) => value);
                },
                async entries() {
                    return sorted(storeName);
                },
            });
            // Like Equicord, every method also takes a store as one extra last argument.
            const withStore = api => Object.fromEntries(Object.entries(api).map(([name, method]) => [
                name,
                (...args) => ((args.length > method.length && args.pop()) || api)[name](...args),
            ]));
            return Object.freeze({
                ...withStore(makeApi(null)),
                createStore(dbName, storeName) {
                    return makeApi(`${String(dbName)}__${String(storeName)}`);
                },
            });
        })(),
        notifications: Object.freeze({
            show(data) {
                const payload = typeof data === "string"
                    ? { title: "Kittycord", body: data }
                    : {
                        title: String(data?.title ?? ""),
                        body: String(data?.body ?? ""),
                        icon: data?.icon ? String(data.icon) : undefined,
                        image: data?.image ? String(data.image) : undefined,
                        color: data?.color ? String(data.color) : undefined,
                        noPersist: Boolean(data?.noPersist),
                        permanent: Boolean(data?.permanent),
                        dismissOnClick: data?.dismissOnClick !== false,
                        toast: data?.toast || undefined,
                    };
                const id = JSON.parse(host.notificationOp("show", JSON.stringify(payload)));
                const { onClick, onClose } = typeof data === "string" ? {} : (data ?? {});
                if (id === null || (typeof onClick !== "function" && typeof onClose !== "function")) return;
                if (!notificationsListening) {
                    notificationsListening = true;
                    listen("after")("equicord:notification-click", event => {
                        const click = notificationCallbacks.get(event?.id)?.onClick;
                        if (click) guard("notification", () => click());
                    });
                    listen("after")("equicord:notification-close", event => {
                        const close = notificationCallbacks.get(event?.id)?.onClose;
                        notificationCallbacks.delete(event?.id);
                        if (close) guard("notification", () => close());
                    });
                }
                notificationCallbacks.set(id, { onClick, onClose });
                if (notificationCallbacks.size > 64) notificationCallbacks.delete(notificationCallbacks.keys().next().value);
            },
            openLog() {
                host.notificationOp("openLog", "{}");
            },
            getLog() {
                return JSON.parse(host.notificationOp("log", "{}"));
            },
            delete(id) {
                return Boolean(JSON.parse(host.notificationOp("delete", JSON.stringify({ id: String(id) }))));
            },
            clear() {
                host.notificationOp("clear", "{}");
            },
        }),
        badges: Object.freeze({
            BadgePosition: Object.freeze({ START: 0, END: 1 }),
            BadgeRarity: Object.freeze({ COMMON: 1, RARE: 2, EPIC: 3, MYTHIC: 5 }),
            addProfileBadge,
            removeProfileBadge,
            get(userId, guildId = "") {
                return JSON.parse(host.badgeOp("get", JSON.stringify({ userId: String(userId), guildId: String(guildId) })));
            },
            list() {
                return JSON.parse(host.badgeOp("list", "{}"));
            },
        }),
        memberListDecorators: Object.freeze({
            addMemberListDecorator,
            removeMemberListDecorator,
            refresh(userId) {
                host.memberDecoratorOp("refresh", JSON.stringify({ userId }));
            },
        }),
        ui: (() => {
            const enrichClick = payload => {
                if (!payload || typeof payload !== "object") return payload;
                const ev = { ...payload };
                if (ev.channelId && !ev.guildId) {
                    const ch = stores.channel(ev.channelId);
                    if (ch && ch.guild_id) ev.guildId = ch.guild_id;
                }
                if (ev.channelId && ev.messageId && (!ev.userId || !ev.attachmentId)) {
                    const msg = stores.message(ev.channelId, ev.messageId);
                    if (!ev.userId && msg?.author?.id) ev.userId = msg.author.id;
                    if (!ev.attachmentId && msg?.attachments?.length === 1 &&
                        ["image-context", "attachment-context", "attachment-link-context"].includes(ev.navId ?? ev.target)) {
                        ev.attachmentId = msg.attachments[0].id;
                    }
                }
                return ev;
            };
            const menuItems = items => {
                const list = typeof items === "function" ? guard("ui-menu", items) : items;
                return Array.isArray(list) ? list.filter(item => item && item.id != null) : [];
            };
            const sendMenu = (slot, target, id, items) => {
                const menu = menuItems(items).map(item => ({
                    id: String(item.id),
                    label: String(item.label ?? item.id),
                    ...(typeof item.checked === "boolean" ? { checked: item.checked } : {}),
                    ...(item.disabled ? { disabled: true } : {}),
                    ...(item.dontCloseOnAction ? { dontCloseOnAction: true } : {}),
                }));
                return Boolean(JSON.parse(host.extensionOp("update", JSON.stringify({
                    slot,
                    target,
                    id,
                    patch: { menu: menu.length ? menu : null },
                }))).ok);
            };
            const clickMenu = payload => {
                if (!payload || payload.owner !== manifest.name) return;
                const target = String(payload.target ?? "");
                const items = buttonMenus.get(`${payload.slot}\0${target}\0${payload.id}`);
                if (!items) return;
                const item = menuItems(items).find(item => String(item.id) === payload.item);
                if (typeof item?.action === "function") guard(`ui-menu:${payload.slot}:${payload.id}`, () => item.action(enrichClick(payload)));
                if (payload.open && typeof items === "function") sendMenu(payload.slot, target, payload.id, items);
            };
            const clearExtensionHandler = key => {
                const unsubscribe = extensionHandlers.get(key);
                if (!unsubscribe) return;
                unsubscribe();
                extensionHandlers.delete(key);
            };
            const makeSlot = slot => Object.freeze({
                add(id, meta = {}, target = "") {
                    const itemId = String(id);
                    const tgt = String(target ?? "");
                    const key = `${slot}\0${tgt}\0${itemId}`;
                    if (typeof meta?.onAuxClick === "function") meta = { ...meta, auxClick: true };
                    if (typeof meta?.onMouseDown === "function") meta = { ...meta, mouseDown: true };
                    if (typeof meta?.onMouseEnter === "function" || typeof meta?.onMouseLeave === "function") meta = { ...meta, hover: true };
                    const res = JSON.parse(host.extensionOp("register", JSON.stringify({
                        slot,
                        target: tgt,
                        id: itemId,
                        meta: typeof meta?.onContextMenu === "function" ? { ...meta, contextMenu: true } : meta ?? {},
                    })));
                    if (res.error !== undefined) throw new Error(res.error);
                    clearExtensionHandler(key);
                    const unsubs = [];
                    if (typeof meta?.onClick === "function") {
                        const handler = meta.onClick;
                        unsubs.push(listen("after")("equicord:extension-click", payload => {
                            if (!payload) return;
                            if (payload.slot !== slot || payload.owner !== manifest.name || payload.id !== itemId) return;
                            const eventTarget = payload.target || payload.messageId || payload.userId || payload.channelId || payload.guildId;
                            if (tgt && eventTarget && String(eventTarget) !== String(tgt)) return;
                            guard(`ui:${slot}:${itemId}`, () => handler(enrichClick(payload)));
                        }));
                    }
                    if (typeof meta?.onContextMenu === "function") {
                        const handler = meta.onContextMenu;
                        unsubs.push(listen("after")("equicord:extension-context", payload => {
                            if (!payload) return;
                            if (payload.slot !== slot || payload.owner !== manifest.name || payload.id !== itemId) return;
                            const eventTarget = payload.target || payload.messageId || payload.userId || payload.channelId || payload.guildId;
                            if (tgt && eventTarget && String(eventTarget) !== String(tgt)) return;
                            guard(`ui-ctx:${slot}:${itemId}`, () => handler(enrichClick(payload)));
                        }));
                    }
                    for (const [event, handler] of [
                        ["equicord:extension-mousedown", meta?.onMouseDown],
                        ["equicord:extension-mouseenter", meta?.onMouseEnter],
                        ["equicord:extension-mouseleave", meta?.onMouseLeave],
                    ]) {
                        if (typeof handler !== "function") continue;
                        unsubs.push(listen("after")(event, payload => {
                            if (!payload) return;
                            if (payload.slot !== slot || payload.owner !== manifest.name || payload.id !== itemId) return;
                            guard(`ui-mouse:${slot}:${itemId}`, () => handler(enrichClick(payload)));
                        }));
                    }
                    if (typeof meta?.onAuxClick === "function") {
                        const handler = meta.onAuxClick;
                        unsubs.push(listen("after")("equicord:extension-aux", payload => {
                            if (!payload) return;
                            if (payload.slot !== slot || payload.owner !== manifest.name || payload.id !== itemId) return;
                            const eventTarget = payload.target || payload.messageId || payload.userId || payload.channelId || payload.guildId;
                            if (tgt && eventTarget && String(eventTarget) !== String(tgt)) return;
                            guard(`ui-aux:${slot}:${itemId}`, () => handler(enrichClick(payload)));
                        }));
                    }
                    if (typeof meta?.onAction === "function") {
                        const handler = meta.onAction;
                        unsubs.push(listen("after")("equicord:extension-action", payload => {
                            if (!payload) return;
                            if (payload.slot !== slot || payload.owner !== manifest.name || payload.id !== itemId) return;
                            const eventTarget = payload.target || payload.messageId || payload.userId || payload.channelId || payload.guildId;
                            if (tgt && eventTarget && String(eventTarget) !== String(tgt)) return;
                            guard(`ui-act:${slot}:${itemId}`, () => handler(enrichClick(payload)));
                        }));
                    }
                    if (unsubs.length > 0) {
                        extensionHandlers.set(key, () => {
                            for (const fn of unsubs) fn();
                        });
                    }
                    return () => {
                        clearExtensionHandler(key);
                        host.extensionOp("unregister", JSON.stringify({ slot, target: tgt, id: itemId }));
                    };
                },
                update(id, patch = {}, target = "") {
                    const itemId = String(id);
                    const tgt = String(target ?? "");
                    const res = JSON.parse(host.extensionOp("update", JSON.stringify({
                        slot,
                        target: tgt,
                        id: itemId,
                        patch: patch ?? {},
                    })));
                    return Boolean(res.ok);
                },
                remove(id, target = "") {
                    const itemId = String(id);
                    const tgt = String(target ?? "");
                    const key = `${slot}\0${tgt}\0${itemId}`;
                    clearExtensionHandler(key);
                    const res = JSON.parse(host.extensionOp("unregister", JSON.stringify({
                        slot,
                        target: tgt,
                        id: itemId,
                    })));
                    return Boolean(res.ok);
                },
                list(target = "") {
                    return JSON.parse(host.extensionOp("list", JSON.stringify({ slot, target: String(target ?? "") })));
                },
                openMenu(id, items, target = "") {
                    const itemId = String(id);
                    const tgt = String(target ?? "");
                    buttonMenus.set(`${slot}\0${tgt}\0${itemId}`, items);
                    if (!menusListening) {
                        menusListening = true;
                        listen("after")("equicord:extension-menu", clickMenu);
                    }
                    return sendMenu(slot, tgt, itemId, items);
                },
            });
            const accessorySlot = makeSlot("message_accessory");
            function toUiNode(value, inline = false) {
                if (Array.isArray(value)) {
                    const children = value.map(child => toUiNode(child, inline)).filter(Boolean);
                    if (!children.length) return null;
                    return inline
                        ? { type: "row", gap: 4, align: "center", children }
                        : { type: "stack", children };
                }
                if (typeof value === "string" || typeof value === "number") {
                    return { type: "text", text: String(value) };
                }
                return typeof value?.type === "string" ? value : null;
            }
            function renderAccessories({ channelId, messageId, request, factories, renderedContent }) {
                let props;
                for (const [owner, id] of factories) {
                    if (owner !== manifest.name) continue;
                    const render = accessoryFactories.get(id);
                    if (!render) continue;
                    props ??= {
                        channelId,
                        messageId,
                        message: {
                            id: messageId, channel_id: channelId, content: renderedContent,
                            ...stores.message(channelId, messageId),
                        },
                        channel: stores.channel(channelId),
                    };
                    const send = (value, pending = false) => {
                        const serialized = guard(`messageAccessory:${id}`, () => JSON.stringify(toUiNode(value)));
                        host.extensionOp("messageAccessoryResult", JSON.stringify({
                            channelId, messageId, request, id, pending,
                            node: serialized ? JSON.parse(serialized) : null,
                        }));
                    };
                    let loading;
                    const result = guard(`renderMessageAccessory:${id}`, () => render(props, node => { loading = node; }));
                    if (result instanceof Promise) {
                        send(loading, true);
                        result.then(value => send(value), () => send(null));
                    } else {
                        send(result);
                    }
                }
            }
            function forgetAccessoryFactory(id) {
                if (!accessoryFactories.delete(id)) return;
                clearExtensionHandler(`message_accessory\0\0${id}`);
                if (!accessoryFactories.size) {
                    stopRenderingAccessories?.();
                    stopRenderingAccessories = undefined;
                }
            }
            function retireAccessoryFactory({ owner, id }) {
                if (owner !== manifest.name || !accessoryFactories.has(id)) return;
                // A later registration may already have reclaimed the identifier.
                const stillOwned = accessorySlot.list().some(entry =>
                    entry.owner === owner && entry.id === id && !entry.target && entry.meta?.messageAccessoryFactory);
                if (!stillOwned) forgetAccessoryFactory(id);
            }
            const messageAccessories = Object.freeze({
                ...accessorySlot,
                addMessageAccessory(id, render, position, onAction) {
                    if (typeof render !== "function") throw new TypeError("expected a message accessory renderer");
                    const key = String(id);
                    const splicePosition = Number.isNaN(position) || position === -Infinity ? 0 : position;
                    accessorySlot.add(key, { messageAccessoryFactory: true, position: splicePosition, onAction });
                    accessoryFactories.set(key, render);
                    if (!stopRenderingAccessories) {
                        const stopRender = listen("after")("equicord:render-message-accessories", renderAccessories);
                        const stopRetired = listen("after")("equicord:message-accessory-retired", retireAccessoryFactory);
                        stopRenderingAccessories = () => {
                            stopRender();
                            stopRetired();
                        };
                    }
                },
                removeMessageAccessory(id) {
                    const key = String(id);
                    host.extensionOp("removeMessageAccessory", JSON.stringify({ id: key }));
                    forgetAccessoryFactory(key);
                },
            });
            const decorationSlot = makeSlot("message_decoration");
            function renderDecorations({ channelId, messageId, request, factories, compact }) {
                let props;
                for (const [owner, id] of factories) {
                    if (owner !== manifest.name) continue;
                    const render = decorationFactories.get(id);
                    if (!render) continue;
                    if (!props) {
                        const message = { id: messageId, channel_id: channelId, ...stores.message(channelId, messageId) };
                        const channel = stores.channel(channelId);
                        const memberRoles = message.member?.roles ?? [];
                        const roles = (stores.guild(channel?.guild_id ?? message.guild_id ?? "")?.roles ?? [])
                            .filter(role => memberRoles.includes(role.id))
                            .sort((a, b) => b.position - a.position);
                        const colorRole = roles.find(role => role.color);
                        props = {
                            author: {
                                nick: message.member?.nick ?? message.author?.global_name ?? message.author?.username ?? "",
                                iconRoleId: roles.find(role => role.icon || role.unicode_emoji)?.id ?? "",
                                guildMemberAvatar: message.member?.avatar ?? "",
                                colorRoleName: colorRole?.name ?? "",
                                colorString: colorRole ? `#${colorRole.color.toString(16).padStart(6, "0")}` : "",
                            },
                            channel,
                            compact: compact === true,
                            decorations: [null, []],
                            message,
                        };
                    }
                    const serialized = guard(`messageDecoration:${id}`, () => JSON.stringify(toUiNode(render(props), true)));
                    host.extensionOp("messageDecorationResult", JSON.stringify({
                        channelId, messageId, request, id,
                        node: serialized ? JSON.parse(serialized) : null,
                    }));
                }
            }
            const messageDecorations = Object.freeze({
                ...decorationSlot,
                addMessageDecoration(id, render) {
                    if (typeof render !== "function") throw new TypeError("expected a message decoration renderer");
                    const key = String(id);
                    decorationSlot.add(key, { messageDecorationFactory: true });
                    decorationFactories.set(key, render);
                    stopRenderingDecorations ??= listen("after")("equicord:render-message-decorations", renderDecorations);
                },
                removeMessageDecoration(id) {
                    const key = String(id);
                    if (decorationFactories.delete(key) && !decorationFactories.size) {
                        stopRenderingDecorations?.();
                        stopRenderingDecorations = undefined;
                    }
                    return decorationSlot.remove(key);
                },
                refresh(userId) {
                    host.extensionOp("refreshMessageDecorations", JSON.stringify({ userId }));
                },
            });
            const popoverSlot = makeSlot("message_popover");
            function renderPopover({ channelId, messageId, request, factories }) {
                let message;
                for (const [owner, id] of factories) {
                    if (owner !== manifest.name) continue;
                    const render = popoverFactories.get(id);
                    if (!render) continue;
                    message ??= { id: messageId, channel_id: channelId, ...stores.message(channelId, messageId) };
                    const item = guard(`messagePopoverButton:${id}`, () => render(message));
                    const key = `${id}\0${messageId}`;
                    popoverItems.delete(key);
                    const shown = item !== null && typeof item === "object";
                    if (shown) {
                        popoverItems.set(key, item);
                        if (popoverItems.size > 64) popoverItems.delete(popoverItems.keys().next().value);
                    }
                    host.extensionOp("messagePopoverResult", JSON.stringify({
                        channelId, messageId, request, id,
                        node: shown ? {
                            label: String(item.label ?? id),
                            ...(typeof item.icon === "string" ? { icon: item.icon } : {}),
                            ...(item.dangerous ? { color: "danger", dangerous: true } : item.disabled ? { color: "muted" } : {}),
                            ...(item.disabled ? { disabled: true } : {}),
                            ...(item.separator ? { separator: true } : {}),
                            ...(item.ariaLabel ? { ariaLabel: String(item.ariaLabel) } : {}),
                            ...(typeof item.tooltipText === "string" ? { tooltipText: item.tooltipText } : {}),
                            ...(typeof item.onTooltipShow === "function" || typeof item.onTooltipHide === "function"
                                ? { tooltipEvents: true } : {}),
                        } : null,
                    }));
                }
            }
            const clickPopoverButton = field => payload => {
                if (payload?.slot !== "message_popover" || payload.owner !== manifest.name || !popoverFactories.has(payload.id)) return;
                const item = popoverItems.get(`${payload.id}\0${payload.messageId}`);
                if (!item || item.disabled || typeof item[field] !== "function") return;
                guard(`messagePopoverButton:${payload.id}`, () => item[field](enrichClick(payload)));
            };
            const messagePopover = Object.freeze({
                ...popoverSlot,
                addMessagePopoverButton(id, render, icon) {
                    if (typeof render !== "function") throw new TypeError("expected a message popover button renderer");
                    const key = String(id);
                    popoverSlot.add(key, { messagePopoverFactory: true, ...(typeof icon === "string" ? { icon } : {}) });
                    popoverFactories.set(key, render);
                    if (!stopRenderingPopover) {
                        const stops = [
                            listen("after")("equicord:render-message-popover", renderPopover),
                            listen("after")("equicord:extension-click", clickPopoverButton("onClick")),
                            listen("after")("equicord:extension-context", clickPopoverButton("onContextMenu")),
                            listen("after")("equicord:extension-tooltip", payload =>
                                clickPopoverButton(payload?.shown ? "onTooltipShow" : "onTooltipHide")(payload)),
                        ];
                        stopRenderingPopover = () => {
                            for (const stop of stops) stop();
                        };
                    }
                },
                removeMessagePopoverButton(id) {
                    const key = String(id);
                    for (const itemKey of popoverItems.keys()) {
                        if (itemKey.startsWith(`${key}\0`)) popoverItems.delete(itemKey);
                    }
                    if (popoverFactories.delete(key) && !popoverFactories.size) {
                        stopRenderingPopover?.();
                        stopRenderingPopover = undefined;
                    }
                    return popoverSlot.remove(key);
                },
            });
            const nicknameFactories = new Map();
            let stopRenderingNicknameIcons;
            function answerNicknameIcons({ userId, request, factories }) {
                for (const [owner, id] of factories) {
                    if (owner !== manifest.name) continue;
                    const render = nicknameFactories.get(id);
                    if (!render) continue;
                    void (async () => {
                        let node = null;
                        try {
                            node = JSON.stringify(toUiNode(await render({ userId }), true));
                        } catch (error) {
                            log.error(`renderNicknameIcon:${id}:`, error);
                        }
                        host.extensionOp("nicknameIconResult", JSON.stringify({ userId, request, id, node: node ? JSON.parse(node) : null }));
                    })();
                }
            }
            const nicknameIcons = Object.freeze({
                ...makeSlot("nickname_icon"),
                addNicknameIcon(id, render, priority = 0) {
                    if (typeof render !== "function") throw new TypeError("expected a nickname icon renderer");
                    id = String(id);
                    nicknameFactories.set(id, render);
                    stopRenderingNicknameIcons ??= listen("after")("equicord:render-nickname-icons", answerNicknameIcons);
                    const encodedPriority = Math.abs(priority) === Infinity ? String(priority) : priority;
                    host.extensionOp("addNicknameIcon", JSON.stringify({ id, priority: encodedPriority }));
                },
                removeNicknameIcon(id) {
                    id = String(id);
                    nicknameFactories.delete(id);
                    if (!nicknameFactories.size) {
                        stopRenderingNicknameIcons?.();
                        stopRenderingNicknameIcons = undefined;
                    }
                    return Boolean(JSON.parse(host.extensionOp("removeNicknameIcon", JSON.stringify({ id }))).ok);
                },
            });
            const profileSectionFactories = new Map();
            const profileCollectionFactories = new Map();
            let stopRenderingProfileSections;
            function answerProfileSections({ userId, isSideBar, request, factories }) {
                for (const [owner, id, isCollection] of factories) {
                    if (owner !== manifest.name) continue;
                    const render = (isCollection ? profileCollectionFactories : profileSectionFactories).get(id);
                    if (!render) continue;
                    void (async () => {
                        let node = null;
                        try {
                            const props = isCollection ? { user: stores.user(userId) ?? { id: userId }, isSideBar } : { userId, isSideBar };
                            node = JSON.stringify(toUiNode(await render(props)));
                        } catch (error) {
                            log.error(`Failed to render profile ${isCollection ? "collection" : "section"}: ${id}`, error);
                        }
                        host.extensionOp("profileSectionResult", JSON.stringify({ userId, isSideBar, isCollection, request, id, node: node ? JSON.parse(node) : null }));
                    })();
                }
            }
            function stopProfileRenderingWhenEmpty() {
                if (profileSectionFactories.size || profileCollectionFactories.size) return;
                stopRenderingProfileSections?.();
                stopRenderingProfileSections = undefined;
            }
            const profileSectionSlot = makeSlot("profile_section");
            const profileSections = Object.freeze({
                ...profileSectionSlot,
                addProfileSection(id, render, priority = 0) {
                    if (typeof render !== "function") return profileSectionSlot.add(...arguments);
                    id = String(id);
                    profileSectionFactories.set(id, render);
                    stopRenderingProfileSections ??= listen("after")("equicord:render-profile-sections", answerProfileSections);
                    const encodedPriority = Math.abs(priority) === Infinity ? String(priority) : priority;
                    host.extensionOp("addProfileSection", JSON.stringify({ id, priority: encodedPriority }));
                },
                removeProfileSection(id, target) {
                    id = String(id);
                    if (!profileSectionFactories.delete(id)) return profileSectionSlot.remove(id, target);
                    stopProfileRenderingWhenEmpty();
                    return Boolean(JSON.parse(host.extensionOp("removeProfileSection", JSON.stringify({ id }))).ok);
                },
            });
            const profileCollections = Object.freeze({
                addProfileCollection(id, render, priority = 0) {
                    id = String(id);
                    profileCollectionFactories.set(id, render);
                    stopRenderingProfileSections ??= listen("after")("equicord:render-profile-sections", answerProfileSections);
                    const encodedPriority = Math.abs(priority) === Infinity ? String(priority) : priority;
                    host.extensionOp("addProfileSection", JSON.stringify({ id, priority: encodedPriority, isCollection: true }));
                },
                removeProfileCollection(id) {
                    id = String(id);
                    if (!profileCollectionFactories.delete(id)) return false;
                    stopProfileRenderingWhenEmpty();
                    return Boolean(JSON.parse(host.extensionOp("removeProfileSection", JSON.stringify({ id, isCollection: true }))).ok);
                },
            });
            const bindContextMenu = (key, target, itemId, parentHandler, childHandlers) => {
                const prev = contextMenuHandlers.get(key);
                if (prev?.unsub) prev.unsub();
                let unsub = null;
                if (parentHandler || childHandlers.size > 0) {
                    unsub = listen("after")("equicord:context-menu-click", payload => {
                        if (!payload || payload.owner !== manifest.name) return;
                        if (target && payload.target && payload.target !== target) return;
                        if (payload.id === itemId && parentHandler) {
                            guard(`contextMenu:${itemId}`, () => parentHandler(enrichClick(payload)));
                            return;
                        }
                        const childFn = childHandlers.get(payload.id);
                        if (childFn) {
                            guard(`contextMenu:${payload.id}`, () => childFn(enrichClick(payload)));
                        }
                    });
                }
                if (unsub || parentHandler || childHandlers.size > 0) {
                    contextMenuHandlers.set(key, { parentHandler, childHandlers, unsub });
                } else {
                    contextMenuHandlers.delete(key);
                }
            };
            const menuChildren = (children, handlers) => children.map(ch => {
                if (!ch || typeof ch !== "object") return ch;
                const copy = { ...ch };
                if (typeof ch.onClick === "function") {
                    const cid = String(ch.id ?? ch.label ?? "");
                    if (cid) handlers.set(cid, ch.onClick);
                }
                delete copy.onClick;
                if (Array.isArray(ch.children)) copy.children = menuChildren(ch.children, handlers);
                return copy;
            });
            const answerContextMenu = data => {
                const answers = data.answers[manifest.name] = {};
                const context = enrichClick({
                    navId: data.navId,
                    selectedText: data.selectedText,
                    activityId: data.activityId,
                    applicationId: data.applicationId,
                    roleId: data.roleId,
                    emojiId: data.emojiId,
                    stickerId: data.stickerId,
                    attachmentId: data.attachmentId,
                    channelId: data.channelId,
                    guildId: data.guildId,
                    userId: data.userId,
                    messageId: data.messageId,
                });
                for (const row of data.rows) {
                    const key = `${row.target}\0${row.id}`;
                    const entry = row.owner === manifest.name && contextMenuRenders.get(key);
                    if (!entry) continue;
                    const patch = guard(`contextMenu:${row.id}`, () => entry.render(context));
                    if (!patch || typeof patch !== "object" || patch instanceof Promise) {
                        answers[row.id] = null;
                        continue;
                    }
                    const childHandlers = Array.isArray(patch.children) ? new Map() : entry.childHandlers;
                    const answer = { ...patch };
                    delete answer.onClick;
                    if (Array.isArray(patch.children)) answer.children = menuChildren(patch.children, childHandlers);
                    answers[row.id] = answer;
                    const parentHandler = typeof patch.onClick === "function" ? patch.onClick : entry.parentHandler;
                    bindContextMenu(key, row.target, row.id, parentHandler, childHandlers);
                }
                return data;
            };
            const patchContextMenu = data => {
                const patches = new Set(data.navIds.flatMap(navId => [...navPatches.get(navId) ?? []]));
                if (!patches.size && !globalPatches.size) return;
                const context = enrichClick({
                    navId: data.navId,
                    selectedText: data.selectedText,
                    activityId: data.activityId,
                    applicationId: data.applicationId,
                    roleId: data.roleId,
                    emojiId: data.emojiId,
                    stickerId: data.stickerId,
                    attachmentId: data.attachmentId,
                    channelId: data.channelId,
                    guildId: data.guildId,
                    userId: data.userId,
                    messageId: data.messageId,
                });
                const children = data.children;
                for (const patch of patches) guard(`contextMenu:${data.navId}`, () => patch(children, context));
                for (const patch of globalPatches) guard(`contextMenu:${data.navId}`, () => patch(data.navId, children, context));
                const rowHandlers = new Map();
                data.children = children.filter(Boolean).map(group => [group].flat().filter(child => child && typeof child === "object").map(child => {
                    if (child.native !== undefined || child.owner !== undefined) return child;
                    const row = { ...child, owner: manifest.name, id: String(child.id ?? child.label ?? "") };
                    if (typeof child.onClick === "function") rowHandlers.set(row.id, child.onClick);
                    delete row.onClick;
                    if (Array.isArray(child.children)) row.children = menuChildren(child.children, rowHandlers);
                    return row;
                }));
                patchRowHandlers.set(data.navId, rowHandlers);
                return data;
            };
            const listenForPatches = () => {
                if (contextMenuPatching) return;
                contextMenuPatching = true;
                listen("before")("equicord:context-menu-patch", patchContextMenu);
                listen("after")("equicord:context-menu-click", payload => {
                    if (payload?.owner !== manifest.name) return;
                    const run = patchRowHandlers.get(payload.target)?.get(payload.id);
                    if (run) guard(`contextMenu:${payload.id}`, () => run(enrichClick(payload)));
                });
            };
            const findGroupChildrenByChildId = (id, children, matchSubstring = false) => {
                const ids = [id].flat();
                for (const child of children) {
                    if (child == null) continue;
                    if (Array.isArray(child)) {
                        const found = findGroupChildrenByChildId(id, child, matchSubstring);
                        if (found !== null) return found;
                        continue;
                    }
                    if (ids.some(want => matchSubstring ? child.id?.includes(want) : child.id === want)) return children;
                    if (Array.isArray(child.children)) {
                        const found = findGroupChildrenByChildId(id, child.children, matchSubstring);
                        if (found !== null) return found;
                    }
                }
                return null;
            };
            return Object.freeze({
                contextMenus: Object.freeze({
                    addPatch(navId, patch) {
                        for (const id of [navId].flat().map(String)) {
                            if (!navPatches.has(id)) navPatches.set(id, new Set());
                            navPatches.get(id).add(patch);
                        }
                        listenForPatches();
                    },
                    removePatch(navId, patch) {
                        const results = [navId].flat().map(id => navPatches.get(String(id))?.delete(patch) ?? false);
                        return Array.isArray(navId) ? results : results[0];
                    },
                    addGlobalPatch(patch) {
                        globalPatches.add(patch);
                        listenForPatches();
                    },
                    removeGlobalPatch(patch) {
                        return globalPatches.delete(patch);
                    },
                    findGroupChildrenByChildId,
                    add(navId, item) {
                        const target = String(navId);
                        const id = String(item?.id ?? `${target}-${Math.random().toString(36).slice(2, 8)}`);
                        const key = `${target}\0${id}`;
                        const childHandlers = new Map();
                        const sanitizeItem = raw => {
                            if (!raw || typeof raw !== "object") return {};
                            const out = { ...raw };
                            delete out.onClick;
                            if (typeof raw.render === "function") out.render = true;
                            if (Array.isArray(raw.children)) out.children = menuChildren(raw.children, childHandlers);
                            return out;
                        };
                        const res = JSON.parse(host.extensionOp("register", JSON.stringify({
                            slot: "context_menu",
                            target,
                            id,
                            meta: sanitizeItem(item),
                        })));
                        if (res.error !== undefined) throw new Error(res.error);
                        const parentHandler = typeof item?.onClick === "function" ? item.onClick : null;
                        bindContextMenu(key, target, id, parentHandler, childHandlers);
                        if (typeof item?.render === "function") {
                            contextMenuRenders.set(key, { render: item.render, parentHandler, childHandlers });
                            contextMenuOpens ??= listen("before")("equicord:context-menu-open", answerContextMenu);
                        }
                        return () => {
                            const entry = contextMenuHandlers.get(key);
                            if (entry) {
                                entry.unsub?.();
                                contextMenuHandlers.delete(key);
                            }
                            contextMenuRenders.delete(key);
                            host.extensionOp("unregister", JSON.stringify({ slot: "context_menu", target, id }));
                        };
                    },
                    update(navId, id, patch = {}) {
                        const target = String(navId);
                        const itemId = String(id);
                        const key = `${target}\0${itemId}`;
                        const clean = patch && typeof patch === "object" ? { ...patch } : {};
                        const prev = contextMenuHandlers.get(key);
                        let parentHandler = prev?.parentHandler ?? null;
                        let childHandlers = prev?.childHandlers ?? new Map();
                        let rebind = false;
                        if (patch && typeof patch === "object" && Object.hasOwn(patch, "onClick")) {
                            parentHandler = typeof patch.onClick === "function" ? patch.onClick : null;
                            rebind = true;
                        }
                        delete clean.onClick;
                        if (Array.isArray(clean.children)) {
                            childHandlers = new Map();
                            clean.children = menuChildren(clean.children, childHandlers);
                            rebind = true;
                        }
                        const res = JSON.parse(host.extensionOp("update", JSON.stringify({
                            slot: "context_menu",
                            target,
                            id: itemId,
                            patch: clean,
                        })));
                        if (res.ok && rebind) {
                            bindContextMenu(key, target, itemId, parentHandler, childHandlers);
                            const rendered = contextMenuRenders.get(key);
                            if (rendered) Object.assign(rendered, { parentHandler, childHandlers });
                        }
                        return Boolean(res.ok);
                    },
                    remove(navId, id) {
                        const target = String(navId);
                        const itemId = String(id);
                        const key = `${target}\0${itemId}`;
                        const entry = contextMenuHandlers.get(key);
                        if (entry) {
                            entry.unsub?.();
                            contextMenuHandlers.delete(key);
                        }
                        contextMenuRenders.delete(key);
                        const res = JSON.parse(host.extensionOp("unregister", JSON.stringify({
                            slot: "context_menu",
                            target,
                            id: itemId,
                        })));
                        return Boolean(res.ok);
                    },
                    list(navId = "") {
                        return JSON.parse(host.extensionOp("list", JSON.stringify({
                            slot: "context_menu",
                            target: String(navId ?? ""),
                        })));
                    },
                }),
                messageDecorations,
                messageAccessories,
                messagePopover,
                chatBox: makeSlot("chat_button"),
                expressionPicker: makeSlot("expression_picker"),
                gifPicker: makeSlot("gif_picker"),
                chatButtons: makeSlot("chat_button"),
                userArea: makeSlot("user_area"),
                overlay: {
                    viewport: () => JSON.parse(host.overlay("")),
                    draw: items => host.overlay(JSON.stringify(items)) === "true",
                },
                headerBar: (() => {
                    const slot = makeSlot("header_bar");
                    const renderButtons = () => {
                        for (const [id, factory] of headerBarFactories) {
                            const result = guard(`headerBar:${id}`, factory.render);
                            factory.latest = result && typeof result === "object" ? result : null;
                            const meta = { ...factory.latest ?? { visible: false }, priority: factory.priority, location: factory.location, render: true };
                            const json = JSON.stringify(meta, (_, value) => typeof value === "function" || value);
                            if (json === factory.json) continue;
                            factory.json = json;
                            for (const key of ["onClick", "onContextMenu"]) {
                                if (typeof meta[key] === "function") meta[key] = event => factory.latest?.[key]?.(event);
                            }
                            guard(`headerBar:${id}`, () => slot.add(id, meta));
                        }
                    };
                    const addButton = location => (id, render, priority) => {
                        if (typeof render !== "function") return slot.add(id, { location, ...render, ...priority === undefined ? {} : { priority } });
                        id = String(id);
                        headerBarFactories.set(id, { render, priority: priority ?? 0, location });
                        if (!headerBarRendering) {
                            headerBarRendering = true;
                            listen("after")("equicord:render-header-bar", renderButtons);
                        }
                        renderButtons();
                        return () => headerBarFactories.get(id)?.render === render && remove(id);
                    };
                    const remove = (id, target) => {
                        headerBarFactories.delete(String(id));
                        return slot.remove(id, target);
                    };
                    return Object.freeze({
                        ...slot,
                        remove,
                        addHeaderBarButton: addButton("headerbar"),
                        addChannelToolbarButton: addButton("channeltoolbar"),
                    });
                })(),
                memberList: makeSlot("member_list"),
                serverList: makeSlot("server_list"),
                nicknameIcons,
                profileSections,
                profileCollections,
                modals: Object.freeze({
                    alert(title, body = "") {
                        const opts = typeof title === "object" && title !== null ? title : { title: String(title ?? ""), body: String(body ?? "") };
                        const res = JSON.parse(host.modalOp("alert", JSON.stringify({
                            title: String(opts.title ?? "Kittycord"),
                            body: String(opts.body ?? opts.message ?? ""),
                        })));
                        return Boolean(res.ok);
                    },
                    confirm(opts) {
                        const o = typeof opts === "string" ? { title: manifest.name, body: opts } : (opts ?? {});
                        const id = nextModalId++;
                        let cleanup = null;
                        if (typeof o.onConfirm === "function") {
                            const handler = o.onConfirm;
                            let unsubConfirm = null;
                            let unsubClose = null;
                            cleanup = () => {
                                unsubConfirm?.();
                                unsubClose?.();
                                unsubConfirm = null;
                                unsubClose = null;
                                modalConfirmHandlers.delete(id);
                            };
                            unsubConfirm = listen("after")("equicord:modal-confirm", payload => {
                                if (!payload || payload.owner !== manifest.name || payload.id !== id) return;
                                cleanup();
                                guard(`modal:${id}`, () => handler(payload));
                            });
                            unsubClose = listen("after")("equicord:modal-close", payload => {
                                if (!payload || payload.owner !== manifest.name || payload.id !== id) return;
                                cleanup();
                            });
                            modalConfirmHandlers.set(id, cleanup);
                        }
                        const res = JSON.parse(host.modalOp("confirm", JSON.stringify({
                            id,
                            title: String(o.title ?? manifest.name),
                            body: String(o.body ?? o.message ?? ""),
                            confirmText: o.confirmText ? String(o.confirmText) : "Confirm",
                        })));
                        if (!res?.native) cleanup?.();
                        return { id, native: Boolean(res?.native) };
                    },
                    open(opts) {
                        const o = typeof opts === "string" ? { title: manifest.name, body: opts } : (opts ?? {});
                        if (o.body && typeof o.body === "object") {
                            const id = nextModalId++;
                            let unsubAction = null;
                            let unsubClose = null;
                            const cleanup = () => {
                                unsubAction?.();
                                unsubClose?.();
                                unsubAction = null;
                                unsubClose = null;
                                modalConfirmHandlers.delete(id);
                            };
                            if (typeof o.onAction === "function") {
                                const handler = o.onAction;
                                unsubAction = listen("after")("equicord:modal-action", payload => {
                                    if (!payload || payload.owner !== manifest.name || payload.id !== id) return;
                                    guard(`modal:${id}:action`, () => handler(String(payload.action ?? ""), payload.value));
                                });
                            }
                            unsubClose = listen("after")("equicord:modal-close", payload => {
                                if (!payload || payload.owner !== manifest.name || payload.id !== id) return;
                                cleanup();
                                if (typeof o.onClose === "function") {
                                    guard(`modal:${id}:close`, () => o.onClose());
                                }
                            });
                            modalConfirmHandlers.set(id, cleanup);
                            const res = JSON.parse(host.modalOp("openCustom", JSON.stringify({
                                id,
                                title: o.title !== undefined ? String(o.title) : "",
                                size: o.size ? String(o.size) : "lg",
                                body: o.body,
                                footer: Array.isArray(o.footer) ? o.footer : [],
                            })));
                            if (!res?.native) cleanup();
                            return Object.freeze({
                                id,
                                native: Boolean(res?.native),
                                update(next = {}) {
                                    const upd = JSON.parse(host.modalOp("updateCustom", JSON.stringify({
                                        id,
                                        ...(next.title !== undefined ? { title: String(next.title) } : {}),
                                        ...(next.size !== undefined ? { size: String(next.size) } : {}),
                                        ...(next.body !== undefined ? { body: next.body } : {}),
                                        ...(Array.isArray(next.footer) ? { footer: next.footer } : {}),
                                    })));
                                    return Boolean(upd.ok);
                                },
                                close() {
                                    cleanup();
                                    const cl = JSON.parse(host.modalOp("closeCustom", JSON.stringify({ id })));
                                    return Boolean(cl.ok);
                                },
                            });
                        }
                        if (typeof o.onConfirm === "function" || o.confirmText) {
                            return this.confirm(o);
                        }
                        return this.alert(o);
                    },
                }),
                redraw() {
                    host.redraw();
                },
                list(slot = "", target = "") {
                    return JSON.parse(host.extensionOp("list", JSON.stringify({ slot: String(slot), target: String(target) })));
                },
                counts() {
                    return JSON.parse(host.extensionOp("counts", "{}"));
                },
                setHidden(slot, id, hidden, owner = "") {
                    const res = JSON.parse(host.extensionOp("setHidden", JSON.stringify({
                        slot: String(slot),
                        id: String(id),
                        hidden: Boolean(hidden),
                        owner: owner ? String(owner) : undefined,
                    })));
                    return Boolean(res.ok);
                },
            });
        })(),
        notices: (() => {
            const NoticeColors = Object.freeze(Object.fromEntries(["DEFAULT", "NEUTRAL", "BRAND", "WARNING", "DANGER", "INFO", "STREAMER_MODE", "CUSTOM", "SPOTIFY", "PREMIUM_TIER_0", "PREMIUM_TIER_1", "PREMIUM_TIER_2"].map(key => [key, key])));
            return Object.freeze({
                NoticeColors,
                show(def, buttonText, onOkClick) {
                    const { callback, ...payload } = typeof def === "string" ? { message: def, buttonText, callback: onOkClick } : (def ?? {});
                    const res = JSON.parse(host.noticeOp("show", JSON.stringify(payload)));
                    if (res.error !== undefined) throw new Error(res.error);
                    if (res.id) {
                        const id = String(res.id);
                        let unsubAction = null;
                        let unsubDismiss = null;
                        const cleanup = () => {
                            unsubAction?.();
                            unsubDismiss?.();
                            unsubAction = null;
                            unsubDismiss = null;
                            noticeCallbacks.delete(id);
                        };
                        const dismiss = () => {
                            host.noticeOp("dismiss", JSON.stringify({ id }));
                        };
                        unsubAction = listen("after")("equicord:notice-action", event => {
                            if (!event || String(event.id) !== id) return;
                            if (typeof callback !== "function") return dismiss();
                            guard(`notice:${id}`, () => callback({ event, dismiss }));
                        });
                        unsubDismiss = listen("after")("equicord:notice-dismiss", event => {
                            if (!event || String(event.id) !== id) return;
                            cleanup();
                        });
                        noticeCallbacks.set(id, cleanup);
                    }
                    return res.id;
                },
                pop() {
                    const popped = JSON.parse(host.noticeOp("pop", "{}")) ?? undefined;
                    if (popped?.id) {
                        const id = String(popped.id);
                        const unsub = noticeCallbacks.get(id);
                        if (unsub) {
                            unsub();
                            noticeCallbacks.delete(id);
                        }
                    }
                    return popped;
                },
                dismiss(id) {
                    const key = String(id?.id ?? id ?? JSON.parse(host.noticeOp("current", "{}"))?.id);
                    const unsub = noticeCallbacks.get(key);
                    if (unsub) {
                        unsub();
                        noticeCallbacks.delete(key);
                    }
                    const res = JSON.parse(host.noticeOp("dismiss", JSON.stringify({ id: key })));
                    return Boolean(res.ok);
                },
                current() {
                    return JSON.parse(host.noticeOp("current", "{}")) ?? undefined;
                },
                list() {
                    return JSON.parse(host.noticeOp("list", "{}"));
                },
            });
        })(),
        styles: Object.freeze({
            getQuickCss() {
                return JSON.parse(host.styleOp("getQuickCss", "{}")).value ?? "";
            },
            setQuickCss(css) {
                const res = JSON.parse(host.styleOp("setQuickCss", JSON.stringify({ css: String(css ?? "") })));
                if (res.error !== undefined) throw new Error(res.error);
            },
            listThemes() {
                return JSON.parse(host.styleOp("listThemes", "{}")).value ?? [];
            },
            readTheme(name) {
                const res = JSON.parse(host.styleOp("readTheme", JSON.stringify({ name: String(name) })));
                if (res.error !== undefined) throw new Error(res.error);
                return res.value;
            },
            writeTheme(name, css) {
                const res = JSON.parse(host.styleOp("writeTheme", JSON.stringify({ name: String(name), css: String(css ?? "") })));
                if (res.error !== undefined) throw new Error(res.error);
            },
            deleteTheme(name) {
                const res = JSON.parse(host.styleOp("deleteTheme", JSON.stringify({ name: String(name) })));
                if (res.error !== undefined) throw new Error(res.error);
            },
            register(id, css) {
                const res = JSON.parse(host.styleOp("register", JSON.stringify({ id: String(id), css: String(css ?? "") })));
                if (res.error !== undefined) throw new Error(res.error);
                return () => {
                    host.styleOp("unregister", JSON.stringify({ id: String(id) }));
                };
            },
            setEnabled(id, enabled) {
                const res = JSON.parse(host.styleOp("setEnabled", JSON.stringify({ id: String(id), enabled: Boolean(enabled) })));
                return Boolean(res.ok);
            },
            unregister(id) {
                const res = JSON.parse(host.styleOp("unregister", JSON.stringify({ id: String(id) })));
                return Boolean(res.ok);
            },
            list() {
                return JSON.parse(host.styleOp("list", "{}")).value ?? [];
            },
            onThemeChange(handler) {
                return listen("after")("equicord:themes-change", () => handler());
            },
        }),
        userSettings: Object.freeze({
            get(key, fallback) {
                const res = JSON.parse(host.userSettingsOp("get", JSON.stringify({ key: String(key) })));
                return res.value === null || res.value === undefined ? fallback : res.value;
            },
            getAll() {
                return JSON.parse(host.userSettingsOp("getAll", "{}")).value ?? {};
            },
            getProto() {
                return JSON.parse(host.userSettingsOp("getProto", "{}")).value ?? null;
            },
            update(patch) {
                const body = patch && typeof patch === "object" ? patch : {};
                host.userSettingsOp("applyPatch", JSON.stringify({ patch: body }));
                return equicord.RestAPI.patch({ url: "/users/@me/settings", body });
            },
            definitions() {
                return JSON.parse(host.userSettingsOp("definitions", "{}")).value ?? [];
            },
            getSetting(group, name) {
                return JSON.parse(host.userSettingsOp("getSetting", JSON.stringify({ group: String(group), name: String(name) }))).value ?? undefined;
            },
            async updateSetting(group, name, value) {
                const op = next => JSON.parse(host.userSettingsOp("updateSetting", JSON.stringify({ group: String(group), name: String(name), value: next ?? null })));
                const old = equicord.userSettings.getSetting(group, name);
                const res = op(typeof value === "function" ? value(old) : value);
                if (res.error !== undefined) throw new Error(res.error);
                try {
                    await equicord.RestAPI.patch({ url: "/users/@me/settings-proto/1", body: { settings: res.settings } });
                } catch (e) {
                    op(old);
                    throw e;
                }
            },
            onChange(handler) {
                const off1 = listen("after")("USER_SETTINGS_UPDATE", data => handler(data, "USER_SETTINGS_UPDATE"));
                const off2 = listen("after")("USER_SETTINGS_PROTO_UPDATE", data => handler(data, "USER_SETTINGS_PROTO_UPDATE"));
                return () => { off1(); off2(); };
            },
        }),
        audio: (() => {
            const AudioType = Object.freeze({ URL: "url", DATA: "data-uri", BLOB: "blob", PATH: "file-path", DISCORD: "discord", OTHER: "other" });
            const number = (value, fallback, min, max) => Number.isFinite(Number(value ?? fallback)) ? Math.max(min, Math.min(max, Number(value ?? fallback))) : fallback;
            const send = (op, id, value) => host.audioOp(op, id, JSON.stringify(value ?? null));
            let nextId = 1;
            let nextRequest = 1;
            let processing = null;
            const createAudioPlayer = (audio, options = {}) => {
                const original = { audio: String(audio), volume: number(options?.volume, 100, 0, 100), speed: number(options?.speed, 1, 0.0625, 16) };
                const p = {
                    id: 0,
                    original,
                    current: { ...original, type: host.audioType(original.audio) },
                    ready: false,
                    waiting: [],
                    preload: Boolean(options?.preload),
                    persistent: Boolean(options?.persistent),
                    onEnded: options?.onEnded,
                    onError: options?.onError,
                };
                const forget = error => {
                    audioPlayers.delete(p.id);
                    p.id = 0;
                    p.ready = false;
                    for (const { reject } of p.waiting.splice(0)) reject(error);
                };
                const ensure = () => {
                    if (p.id) return;
                    p.id = nextId++;
                    audioPlayers.set(p.id, {
                        processed: data => { p.current = data; },
                        loaded: () => {
                            p.ready = true;
                            for (const { ask } of p.waiting.splice(0)) ask();
                        },
                        ended: () => {
                            if (p.persistent) send("stop", p.id);
                            else destroy();
                            if (typeof p.onEnded === "function") guard("onEnded", () => p.onEnded());
                        },
                        error: message => {
                            const error = new Error(message);
                            forget(error);
                            if (typeof p.onError === "function") guard("onError", () => p.onError(error));
                            else log.warn(`could not play ${original.audio.slice(0, 100)}: ${message}`);
                        },
                    });
                    send("load", p.id, original);
                };
                const destroy = () => {
                    if (!p.id) return;
                    send("delete", p.id);
                    forget(new Error("the audio was deleted"));
                };
                const read = key => {
                    if (!p.id) return null;
                    return new Promise((resolve, reject) => {
                        const ask = () => {
                            const request = nextRequest++;
                            audioRequests.set(request, state => resolve(state[key]));
                            send("state", p.id, request);
                        };
                        if (p.ready) ask();
                        else p.waiting.push({ ask, reject });
                    });
                };
                const changed = () => {
                    p.current = { ...p.current, volume: original.volume, speed: original.speed };
                    if (p.id) send("set", p.id, original);
                };
                const stop = restart => {
                    if (restart) {
                        ensure();
                        send("restart", p.id);
                    } else if (!p.persistent) {
                        destroy();
                    } else if (p.id) {
                        send("stop", p.id);
                    }
                };
                const player = Object.freeze({
                    get audio() { return p.current.audio; },
                    set audio(value) {
                        if (String(value) === original.audio) return;
                        original.audio = String(value);
                        p.current = { ...original, type: host.audioType(original.audio) };
                        destroy();
                        if (p.persistent) ensure();
                    },
                    get type() { return p.current.type; },
                    get duration() { return read("duration"); },
                    get time() { return read("time"); },
                    set time(value) { player.seek(value); },
                    get paused() { return read("paused"); },
                    set paused(value) { value ? player.pause() : player.play(); },
                    get muted() { return read("muted"); },
                    set muted(value) { value ? player.mute() : player.unmute(); },
                    get volume() { return p.current.volume; },
                    set volume(value) { original.volume = number(value, 100, 0, 100); changed(); },
                    get speed() { return p.current.speed; },
                    set speed(value) { original.speed = number(value, 1, 0.0625, 16); changed(); },
                    get preload() { return p.preload; },
                    set preload(value) { p.preload = Boolean(value); if (p.preload) ensure(); },
                    get persistent() { return p.persistent; },
                    set persistent(value) { p.persistent = Boolean(value); },
                    load() { ensure(); },
                    loop() { ensure(); send("loop", p.id); },
                    play() { ensure(); send("play", p.id); },
                    pause() { if (p.id) send("pause", p.id); },
                    stop,
                    restart() { stop(true); },
                    seek(time) { ensure(); send("seek", p.id, number(time, 0, 0, Infinity)); },
                    mute() { ensure(); send("mute", p.id, true); },
                    unmute() { ensure(); send("mute", p.id, false); },
                    delete() { destroy(); },
                });
                if (p.preload || p.persistent) ensure();
                return player;
            };
            return Object.freeze({
                AudioType,
                createAudioPlayer,
                playAudio(audio, options = {}) {
                    const player = createAudioPlayer(audio, options);
                    player.play();
                    return player;
                },
                identifyAudioType: audio => host.audioType(String(audio)),
                audioProcessorFunctions,
                defaultAudioNames: () => host.audioNames(),
                soundpacks: () => host.soundpacks(),
                getSoundpackMap: pack => host.soundpackMap(String(pack)),
                addAudioProcessor(key, processor) {
                    if (typeof processor !== "function") throw new TypeError("expected a function");
                    audioProcessorFunctions[String(key)] = processor;
                    processing ??= listen("before")("equicord:audio", data => {
                        for (const [name, fn] of Object.entries(audioProcessorFunctions)) guard(`audio processor ${name}`, () => fn(data));
                        return data;
                    });
                },
                removeAudioProcessor(key) {
                    delete audioProcessorFunctions[String(key)];
                    if (Object.keys(audioProcessorFunctions).length || !processing) return;
                    processing();
                    processing = null;
                },
            });
        })(),
        localSocket: Object.freeze({
            sendUdp(port, payload) {
                const data = typeof payload === "string" ? payload : JSON.stringify(payload);
                const res = JSON.parse(host.localSocketOp("sendUdp", JSON.stringify({ port: Number(port) | 0, data })));
                if (res.error !== undefined) throw new Error(res.error);
                return Number(res.bytes ?? 0);
            },
            connectWs(url, callbacks = {}) {
                const res = JSON.parse(host.localSocketOp("connectWs", JSON.stringify({ url: String(url) })));
                if (res.error !== undefined) throw new Error(res.error);
                const id = res.id;
                localWsCallbacks.set(id, callbacks ?? {});
                return Object.freeze({
                    id,
                    send(payload) {
                        const data = typeof payload === "string" ? payload : JSON.stringify(payload);
                        const out = JSON.parse(host.localSocketOp("sendWs", JSON.stringify({ id, data })));
                        if (out.error !== undefined) throw new Error(out.error);
                    },
                    close() {
                        localWsCallbacks.delete(id);
                        return Boolean(JSON.parse(host.localSocketOp("closeWs", JSON.stringify({ id }))).ok);
                    },
                });
            },
        }),
    });

    const define = (name, value) => Object.defineProperty(globalThis, name, { value, enumerable: false });
    const defineLazy = (name, getter) => Object.defineProperty(globalThis, name, {
        configurable: true,
        enumerable: false,
        get() {
            const value = getter();
            Object.defineProperty(globalThis, name, { value, enumerable: false });
            return value;
        },
    });
    define("equicord", equicord);
    define("console", Object.freeze({ ...log, log: log.info, debug: log.info }));
    define("setTimeout", schedule(false));
    define("setInterval", schedule(true));
    define("clearTimeout", cancel);
    define("clearInterval", cancel);
    define("fetch", fetch);
    defineLazy("URL", () => getUrlApis().URL);
    defineLazy("URLSearchParams", () => getUrlApis().URLSearchParams);
    defineLazy("TextEncoder", () => getCodecApis().TextEncoder);
    defineLazy("TextDecoder", () => getCodecApis().TextDecoder);
    defineLazy("atob", () => getCodecApis().atob);
    defineLazy("btoa", () => getCodecApis().btoa);

    // Native-backed Intl.DateTimeFormat polyfill (QuickJS lacks ICU/IANA timezones).
    const WEEKDAYS_LONG = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];
    const WEEKDAYS_SHORT = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    const MONTHS_LONG = [
        "January", "February", "March", "April", "May", "June",
        "July", "August", "September", "October", "November", "December",
    ];
    const MONTHS_SHORT = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    const resolveTz = (zone, ms) => {
        if (typeof native.resolveTimeZone === "function") {
            const info = native.resolveTimeZone(zone ?? "", ms);
            if (info && info.valid) return info;
            if (zone) throw new RangeError(`Invalid time zone specified: ${zone}`);
        }
        const z = (zone ?? "").trim();
        if (!z || z.toUpperCase() === "UTC" || z.toUpperCase() === "GMT") {
            return { valid: true, timeZone: "UTC", offsetSeconds: 0, abbreviation: "UTC" };
        }
        throw new RangeError(`Invalid time zone specified: ${z}`);
    };
    const buildIntl = () => {
        function DateTimeFormat(locales, options) {
            if (!(this instanceof DateTimeFormat)) return new DateTimeFormat(locales, options);
            const opts = options && typeof options === "object" ? { ...options } : {};
            const requestedZone = opts.timeZone != null ? String(opts.timeZone).trim() : "";
            const probe = resolveTz(requestedZone || null, Date.now());
            this._locale = Array.isArray(locales) ? (locales[0] || "en-US") : (locales || "en-US");
            this._zone = requestedZone || probe.timeZone || "UTC";
            this._resolvedZone = probe.timeZone || this._zone;
            this._opts = opts;
        }
        DateTimeFormat.prototype.resolvedOptions = function () {
            return {
                locale: this._locale,
                calendar: "gregory",
                numberingSystem: "latn",
                timeZone: this._resolvedZone,
                hour12: this._opts.hour12,
            };
        };
        DateTimeFormat.prototype.formatToParts = function (input) {
            const ms = input instanceof Date ? input.getTime() : (input === undefined ? Date.now() : Number(input));
            if (!Number.isFinite(ms)) throw new RangeError("Invalid time value");
            const tz = resolveTz(this._zone, ms);
            const shifted = new Date(ms + (tz.offsetSeconds || 0) * 1000);
            const year = shifted.getUTCFullYear();
            const month = shifted.getUTCMonth();
            const day = shifted.getUTCDate();
            const dow = shifted.getUTCDay();
            const hour24 = shifted.getUTCHours();
            const minute = shifted.getUTCMinutes();
            const second = shifted.getUTCSeconds();
            const opts = this._opts;
            const hasDate = Boolean(opts.weekday || opts.year || opts.month || opts.day || opts.dateStyle);
            const hasTime = Boolean(opts.hour || opts.minute || opts.second || opts.timeStyle);
            const wantDate = hasDate || (!hasTime && !opts.timeZoneName);
            const wantTime = hasTime;
            const parts = [];
            const pad2 = n => (n < 10 ? "0" + n : String(n));
            if (wantDate) {
                if (opts.weekday) {
                    const wd = opts.weekday === "short" ? WEEKDAYS_SHORT[dow] : opts.weekday === "narrow" ? WEEKDAYS_SHORT[dow][0] : WEEKDAYS_LONG[dow];
                    parts.push({ type: "weekday", value: wd });
                    if (opts.month || opts.day || opts.year) parts.push({ type: "literal", value: ", " });
                }
                if (opts.month === "long" || opts.month === "short") {
                    parts.push({ type: "month", value: opts.month === "short" ? MONTHS_SHORT[month] : MONTHS_LONG[month] });
                    if (opts.day) {
                        parts.push({ type: "literal", value: " " });
                        parts.push({ type: "day", value: opts.day === "2-digit" ? pad2(day) : String(day) });
                    }
                    if (opts.year) {
                        parts.push({ type: "literal", value: ", " });
                        parts.push({ type: "year", value: opts.year === "2-digit" ? pad2(year % 100) : String(year) });
                    }
                } else if (opts.year || opts.month || opts.day || !hasTime) {
                    parts.push({ type: "month", value: opts.month === "2-digit" ? pad2(month + 1) : String(month + 1) });
                    parts.push({ type: "literal", value: "/" });
                    parts.push({ type: "day", value: opts.day === "2-digit" ? pad2(day) : String(day) });
                    parts.push({ type: "literal", value: "/" });
                    parts.push({ type: "year", value: opts.year === "2-digit" ? pad2(year % 100) : String(year) });
                }
            }
            if (wantTime) {
                if (parts.length) parts.push({ type: "literal", value: opts.weekday ? " at " : ", " });
                const hour12 = opts.hour12 !== undefined ? Boolean(opts.hour12) : opts.hourCycle !== "h23" && opts.hourCycle !== "h24";
                const h = hour12 ? (hour24 % 12 || 12) : hour24;
                if (opts.hour || opts.timeStyle) {
                    parts.push({ type: "hour", value: opts.hour === "2-digit" ? pad2(h) : String(h) });
                }
                if (opts.minute || opts.timeStyle) {
                    if (opts.hour || opts.timeStyle) parts.push({ type: "literal", value: ":" });
                    parts.push({ type: "minute", value: pad2(minute) });
                }
                if (opts.second) {
                    parts.push({ type: "literal", value: ":" });
                    parts.push({ type: "second", value: pad2(second) });
                }
                if (hour12 && (opts.hour || opts.timeStyle)) {
                    parts.push({ type: "literal", value: " " });
                    parts.push({ type: "dayPeriod", value: hour24 >= 12 ? "PM" : "AM" });
                }
            }
            if (opts.timeZoneName) {
                if (parts.length) parts.push({ type: "literal", value: " " });
                let tzValue = tz.abbreviation || this._resolvedZone;
                if (opts.timeZoneName === "longOffset" || opts.timeZoneName === "shortOffset") {
                    const offsetSec = Number(tz.offsetSeconds) || 0;
                    const sign = offsetSec < 0 ? "-" : "+";
                    const absMin = Math.round(Math.abs(offsetSec) / 60);
                    const oh = Math.floor(absMin / 60);
                    const om = absMin % 60;
                    if (opts.timeZoneName === "longOffset") {
                        tzValue = `GMT${sign}${pad2(oh)}:${pad2(om)}`;
                    } else {
                        tzValue = absMin === 0 ? "GMT" : (om === 0 ? `GMT${sign}${oh}` : `GMT${sign}${oh}:${pad2(om)}`);
                    }
                }
                parts.push({ type: "timeZoneName", value: tzValue });
            }
            return parts;
        };
        DateTimeFormat.prototype.format = function (input) {
            return this.formatToParts(input).map(p => p.value).join("");
        };
        return Object.freeze({ DateTimeFormat });
    };
    defineLazy("Intl", buildIntl);

    return {
        toolboxLabels() {
            const { toolboxActions: source } = plugin ?? {};
            toolboxActions.clear();
            for (const [label, run] of Object.entries((typeof source === "function" ? source() : source) ?? {})) {
                if (label.trim() && typeof run === "function") toolboxActions.set(label, run);
            }
            return [...toolboxActions.keys()];
        },
        toolboxClick: (label) => toolboxActions.get(label)?.(),
        ready: () => plugin !== null,
        refreshSurface,
        surfaceFrame(window, elements) {
            const next = new Set();
            for (const { id, surface, bounds, nativeId, ancestors = [] } of JSON.parse(elements)) {
                next.add(id);
                const existing = surfaceElements.get(id);
                if (existing) {
                    existing.bounds = bounds;
                    existing.ancestors = ancestors;
                    continue;
                }
                surfaceElements.set(id, surfaceElement(id, surface, bounds, nativeId, ancestors));
            }
            for (const id of surfaceFrames.get(window) ?? []) {
                if (!next.has(id)) surfaceElements.delete(id);
            }
            if (next.size) surfaceFrames.set(window, next);
            else surfaceFrames.delete(window);
            for (const entry of surfaceRefs.values()) syncSurfaceRef(entry);
        },
        surfaceEvent(provider, property, type, id, data, flags, cancelable) {
            const callback = surfaceEventCallbacks.get(provider)?.[property];
            const currentTarget = surfaceElements.get(id)?.value;
            if (callback && currentTarget) {
                const { target, relatedTarget, ...input } = JSON.parse(data);
                const path = eventSurfacePath(target, currentTarget);
                const relatedPath = eventSurfacePath(relatedTarget, null);
                const nativeEvent = Object.freeze({
                    ...input, type, target: path[0], relatedTarget: relatedPath[0] ?? null, cancelable,
                    composedPath: () => path.slice(),
                    get defaultPrevented() { return Boolean(flags & 1); },
                    preventDefault() { if (cancelable) flags |= 1; },
                    stopPropagation() { flags |= 2; },
                });
                const event = Object.freeze({
                    ...nativeEvent, nativeEvent, currentTarget,
                    get defaultPrevented() { return nativeEvent.defaultPrevented; },
                    isDefaultPrevented() { return nativeEvent.defaultPrevented; },
                    isPropagationStopped() { return Boolean(flags & 2); },
                });
                guard("surface event", () => callback(event));
            }
            return flags;
        },
        start() {
            surfaceProviders.clear();
            surfaceProvidersRunning = true;
            for (const kind of ["before", "after"]) {
                const listed = (kind === "before" ? plugin.gatewayBefore : plugin.gateway) ?? {};
                for (const [event, handler] of Object.entries(listed)) listen(kind)(event, handler.bind(plugin));
            }
            if (plugin.onBeforeMessageSend) equicord.messages.onBeforeSend(plugin.onBeforeMessageSend.bind(plugin));
            if (plugin.onBeforeMessageEdit) equicord.messages.onBeforeEdit(plugin.onBeforeMessageEdit.bind(plugin));
            if (plugin.onMessageClick) equicord.messages.onClick(plugin.onMessageClick.bind(plugin));
            if (plugin.renderMessageAccessory) {
                equicord.ui.messageAccessories.addMessageAccessory(manifest.name, plugin.renderMessageAccessory.bind(plugin));
            }
            if (plugin.renderMessageDecoration) {
                equicord.ui.messageDecorations.addMessageDecoration(manifest.name, plugin.renderMessageDecoration.bind(plugin));
            }
            if (plugin.messagePopoverButton) {
                const { render, icon } = plugin.messagePopoverButton;
                equicord.ui.messagePopover.addMessagePopoverButton(manifest.name, render.bind(plugin), icon);
            }
            if (plugin.renderNicknameIcon) {
                equicord.ui.nicknameIcons.addNicknameIcon(manifest.name, plugin.renderNicknameIcon.bind(plugin));
            }
            if (plugin.renderProfileSection) {
                const { render, priority } = plugin.renderProfileSection;
                equicord.ui.profileSections.addProfileSection(manifest.name, render.bind(plugin), priority);
            }
            if (plugin.renderProfileCollection) {
                const { render, priority } = plugin.renderProfileCollection;
                equicord.ui.profileCollections.addProfileCollection(manifest.name, render.bind(plugin), priority);
            }
            if (plugin.onBeforeRestRequest) equicord.RestAPI.onBeforeRequest(plugin.onBeforeRestRequest.bind(plugin));
            if (plugin.gatewaySendBefore) {
                for (const [op, handler] of Object.entries(plugin.gatewaySendBefore)) {
                    equicord.gateway.beforeSend(op, handler.bind(plugin));
                }
            }
            if (plugin.gatewaySend) {
                for (const [op, handler] of Object.entries(plugin.gatewaySend)) {
                    equicord.gateway.onSend(op, handler.bind(plugin));
                }
            }
            if (Array.isArray(plugin.commands)) {
                for (const cmd of plugin.commands) guard(`command ${cmd?.name}`, () => registerCommand(cmd));
            }
            for (const [navId, patch] of Object.entries(plugin.contextMenus ?? {})) equicord.ui.contextMenus.addPatch(navId, patch);
            if (plugin.headerBarButton) {
                const { render, priority, location } = plugin.headerBarButton;
                const add = location === "channeltoolbar" ? "addChannelToolbarButton" : "addHeaderBarButton";
                guard("headerBarButton", () => equicord.ui.headerBar[add](manifest.name, render, priority));
            }
            if (typeof plugin.audioProcessor === "function") equicord.audio.addAudioProcessor(manifest.name, plugin.audioProcessor.bind(plugin));
            for (const badge of plugin.userProfileBadges ?? []) guard("userProfileBadges", () => addProfileBadge(badge));
            if (plugin.renderMemberListDecorator) addMemberListDecorator(manifest.name, plugin.renderMemberListDecorator.bind(plugin));
            const result = plugin.start?.();
            if (result instanceof Promise) result.catch(error => log.error("start:", error));
            return !!plugin.settingsTab;
        },
        stop() {
            guard("stop", () => plugin.stop?.());
            surfaceProvidersRunning = false;
            surfaceProviders.clear();
            for (const id of surfaceRefs.keys()) setSurfaceRef("", id, undefined);
            surfaceFrames.clear();
            surfaceElements.clear();
            surfaceTargets.clear();
            surfaceEventCallbacks.clear();
            for (const kind of ["before", "after"]) {
                for (const event of handlers[kind].keys()) host.unsubscribe(kind, event);
                handlers[kind].clear();
            }
            for (const id of timers.keys()) host.clearTimer(id);
            timers.clear();
            registeredCommands.clear();
            localWsCallbacks.clear();
            contextMenuHandlers.clear();
            contextMenuRenders.clear();
            contextMenuOpens = null;
            navPatches.clear();
            globalPatches.clear();
            patchRowHandlers.clear();
            contextMenuPatching = false;
            headerBarFactories.clear();
            headerBarRendering = false;
            extensionHandlers.clear();
            accessoryFactories.clear();
            stopRenderingAccessories = undefined;
            decorationFactories.clear();
            stopRenderingDecorations = undefined;
            popoverFactories.clear();
            popoverItems.clear();
            stopRenderingPopover = undefined;
            buttonMenus.clear();
            menusListening = false;
            modalConfirmHandlers.clear();
            noticeCallbacks.clear();
            notificationCallbacks.clear();
            notificationsListening = false;
            settingWatchers.clear();
            liveSettings.clear();
            settingSeen.clear();
            settingsListening = false;
            for (const key of Object.keys(audioProcessorFunctions)) equicord.audio.removeAudioProcessor(key);
            audioPlayers.clear();
            audioRequests.clear();
            profileBadges.clear();
            badgeAnswers.clear();
            badgesListening = false;
            memberDecorators.clear();
            decorationAnswers.clear();
            decoratorsListening = false;
        },
        async before(event, json) {
            let value = JSON.parse(json);
            let changed = false;
            const wildcard = event.startsWith("equicord:out:")
                ? (event === "equicord:out:*" ? [] : handlers.before.get("equicord:out:*") ?? [])
                : (event.startsWith("equicord:") ? [] : handlers.before.get("*") ?? []);
            for (const entry of [...handlers.before.get(event) ?? [], ...wildcard]) {
                let result = guard(event, () => entry.handler(value, event));
                if (result instanceof Promise && (event === "equicord:send" || event === "equicord:edit")) {
                    result = await result.catch(error => log.error(event, error));
                }
                if (result === false) return false;
                if (result instanceof Promise) {
                    if (!entry.warned) log.warn(`${event}: a before handler returned a promise, its answer is ignored`);
                    entry.warned = true;
                } else if (result !== undefined) {
                    value = result;
                    changed = true;
                }
            }
            return changed ? JSON.stringify(value) : undefined;
        },
        after(event, json) {
            const wildcard = event.startsWith("equicord:out:")
                ? (event === "equicord:out:*" ? [] : handlers.after.get("equicord:out:*") ?? [])
                : (event.startsWith("equicord:") ? [] : handlers.after.get("*") ?? []);
            const listed = [...handlers.after.get(event) ?? [], ...wildcard];
            for (const { handler } of listed) guard(event, () => handler(JSON.parse(json), event));
        },
        timer(id) {
            const timer = timers.get(id);
            if (!timer) return;
            if (timer.repeat < 0) timers.delete(id);
            else host.restartTimer(id, timer.repeat);
            guard("timer", () => timer.fn(...timer.args));
        },
        imageDone(id, error, result) {
            const request = requests.get(id);
            requests.delete(id);
            if (error) request?.reject(new Error(error));
            else request?.resolve(result);
        },
        settled(id, json) {
            const { resolve, reject, url, file, cloud, sql } = requests.get(id) ?? {};
            requests.delete(id);
            if (!resolve) return;
            const parsed = JSON.parse(json);
            const { error, status, headers, text } = parsed;
            if (cloud) return error === undefined ? resolve(parsed.value ?? undefined) : reject(new Error(error));
            if (sql) return error === undefined ? resolve(parsed.value ?? undefined) : reject(new Error(error));
            if (file) {
                if (error !== undefined) return reject(new Error(error));
                if (file === "pick") return resolve(parsed.cancelled ? null : (text ?? null));
                if (file === "pickFiles") {
                    return resolve(parsed.cancelled ? null : parsed.files.map(({ name, bytesBase64 }) => ({ name, bytes: base64ToBytes(bytesBase64) })));
                }
                if (file === "upload") return resolve({ size: parsed.size, chunk: host.takeUploadChunk(id) });
                return resolve(Boolean(parsed.saved));
            }
            if (error !== undefined) return reject(new Error(error));
            if (url !== undefined) {
                const named = new Map(Object.entries(headers).map(([name, value]) => [name.toLowerCase(), value]));
                const finalUrl = typeof parsed.url === "string" && parsed.url.length > 0 ? parsed.url : url;
                const b64 = typeof parsed.bytesBase64 === "string" ? parsed.bytesBase64 : null;
                const toBytes = () => {
                    if (b64 !== null) return base64ToBytes(b64);
                    const enc = [];
                    for (let i = 0; i < text.length; i++) enc.push(text.charCodeAt(i) & 0xff);
                    return new Uint8Array(enc);
                };
                return resolve(Object.freeze({
                    url: finalUrl,
                    redirected: finalUrl !== url,
                    status,
                    ok: status >= 200 && status < 300,
                    headers: Object.freeze({ get: name => named.get(String(name).toLowerCase()) ?? null, has: name => named.has(String(name).toLowerCase()) }),
                    text: async () => text,
                    json: async () => JSON.parse(text),
                    bytes: async () => toBytes(),
                    arrayBuffer: async () => toBytes().buffer,
                }));
            }
            let body;
            try {
                body = JSON.parse(text);
            } catch { }
            const response = { status, ok: status >= 200 && status < 300, headers, body, text };
            if (response.ok) resolve(response);
            else reject(Object.assign(new Error(`request failed with status ${status}`), response));
        },
        settingChanged(key) {
            const def = plugin?.settings?.def[key];
            if (def?.onChange) guard(`onChange ${key}`, () => def.onChange(plugin.settings.store[key]));
        },
        settingStates() {
            const states = {};
            for (const [key, def] of Object.entries(plugin?.settings?.def ?? {})) {
                const [hidden, disabled] = [def.hidden, def.disabled].map(flag => typeof flag === "function"
                    ? !!guard(`hidden or disabled ${key}`, () => flag.call(plugin.settings))
                    : !!flag);
                states[key] = { hidden, disabled, placeholder: def.placeholder, multiline: def.multiline, password: def.componentProps?.type === "password" || undefined };
            }
            return JSON.stringify(states);
        },
        // null takes the value, "" refuses it without a word, other text is the error to show.
        checkSetting(key, json) {
            const def = plugin?.settings?.def[key];
            if (!def) return null;
            const answer = guard(`isValid ${key}`, () => {
                const { disabled, min, max } = def;
                if (typeof disabled === "function" ? disabled.call(plugin.settings) : disabled) return "";
                const value = def.type === OptionType.BIGINT ? BigInt(JSON.parse(json)) : JSON.parse(json);
                if (min !== undefined && value < min || max !== undefined && value > max) {
                    if (min !== undefined && max !== undefined) return `Value must be between ${min} and ${max}`;
                    return min !== undefined ? `Value must be at least ${min}` : `Value must be at most ${max}`;
                }
                return def.isValid?.call(plugin.settings, value) ?? true;
            });
            if (answer === true) return null;
            return typeof answer === "string" ? answer : "Invalid input provided";
        },
        renderUi(key) {
            const def = key === "$tab" ? plugin?.settingsTab : key ? plugin?.settings?.def[key] : plugin;
            const render = key ? def?.render : def?.settingsAboutComponent;
            if (typeof render !== "function") return null;
            const tree = guard(`render ${key || "about"}`, () => render.call(def));
            return tree ? JSON.stringify(tree) : null;
        },
        uiAction(key, action, value) {
            const def = key === "$tab" ? plugin?.settingsTab : key ? plugin?.settings?.def[key] : plugin;
            const onAction = key ? def?.onAction : def?.onAboutAction;
            if (typeof onAction === "function") {
                guard(`uiAction ${key}:${action}`, () => onAction.call(def, action, value));
            }
        },
        tabInfo() {
            const tab = plugin?.settingsTab;
            if (!tab || typeof tab.render !== "function" || typeof tab.id !== "string") return null;
            return JSON.stringify({
                id: typeof tab.id === "string" ? tab.id : "",
                label: typeof tab.label === "string" ? tab.label : "",
                icon: typeof tab.icon === "string" ? tab.icon : "",
            });
        },
        renderTab() {
            const tab = plugin?.settingsTab;
            if (typeof tab?.render !== "function") return null;
            const tree = guard("render tab", () => tab.render.call(plugin));
            return tree ? JSON.stringify(tree) : null;
        },
        tabAction(action, value) {
            const tab = plugin?.settingsTab;
            if (typeof tab?.onAction === "function") {
                guard(`tab action ${action}`, () => tab.onAction.call(plugin, action, value));
            }
        },
        audioEvent(id, kind, json) {
            const data = JSON.parse(json);
            if (kind !== "state") return audioPlayers.get(id)?.[kind]?.(data);
            const answer = audioRequests.get(id);
            audioRequests.delete(id);
            answer?.(data);
        },
        localWsEvent(id, kind, json) {
            const cb = localWsCallbacks.get(id);
            if (!cb) return;
            const parsed = JSON.parse(json);
            if (kind === "open") guard("localWs.open", () => cb.onOpen?.());
            else if (kind === "message") guard("localWs.message", () => cb.onMessage?.(parsed.data));
            else if (kind === "error") guard("localWs.error", () => cb.onError?.(parsed.message));
            else if (kind === "close") {
                localWsCallbacks.delete(id);
                guard("localWs.close", () => cb.onClose?.(parsed.code));
            }
        },
    };
})
