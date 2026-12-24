globalThis.fetch = async function (input, init = {}) {
    if (typeof host === "undefined" || !host.fetch) throw "fetch is not granted";
    const url = String(input);
    const method = String(init.method ?? "GET").toUpperCase();
    const headers = {};
    for (const key of Object.keys(init.headers ?? {})) headers[key.toLowerCase()] = String(init.headers[key]);
    let body = null;
    if (init.body != null) {
        const value = init.body;
        if (typeof value === "string") {
            body = new TextEncoder().encode(value).toBase64();
            if (!headers["content-type"]) headers["content-type"] = "text/plain;charset=UTF-8";
        } else if (typeof value.byteLength === "number") {
            const bytes = value.buffer ? new Uint8Array(value.buffer, value.byteOffset, value.byteLength) : new Uint8Array(value);
            body = bytes.toBase64();
        } else if (typeof value.append === "function" && typeof value.toString === "function") {
            body = new TextEncoder().encode(value.toString()).toBase64();
            if (!headers["content-type"]) headers["content-type"] = "application/x-www-form-urlencoded;charset=UTF-8";
        } else throw "unsupported request body";
    }
    const reply = host.fetch({ path: url, method, headers, body });
    if (reply.error) throw reply.error;
    let used = false;
    function consume() {
        if (used) throw "response body already read";
        used = true;
        response.bodyUsed = true;
        return Uint8Array.fromBase64(reply.body);
    }
    const response = {
        ok: reply.status >= 200 && reply.status < 300,
        status: reply.status, url, bodyUsed: false,
        headers: {
            get(key) { return reply.headers[String(key).toLowerCase()] ?? null; },
            has(key) { return this.get(key) !== null; },
            entries() { return Object.entries(reply.headers); }
        },
        async text() { return new TextDecoder().decode(consume()); },
        async json() { return JSON.parse(new TextDecoder().decode(consume())); },
        async arrayBuffer() { return consume().buffer; },
        async bytes() { return consume(); }
    };
    return response;
};
