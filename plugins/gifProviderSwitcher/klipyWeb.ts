interface KlipyPageMedia {
    url: string;
    width: number;
    height: number;
}

type FlightValue<T> = T | string;
type KlipyPageFiles = Record<string, FlightValue<Record<string, FlightValue<KlipyPageMedia>>>>;

interface KlipyPageItem {
    type: string;
    slug: string;
    title: string;
    url: string;
    file?: FlightValue<KlipyPageFiles>;
}

export interface PublicKlipyGif {
    slug: string;
    title: string;
    url: string;
    preview: KlipyPageMedia;
}

// The public pages render their initial results as JSON embedded in React Flight.
// Read only that data. Never execute the page's scripts.
function parseValue<T>(text: string, start: number): T | undefined {
    let depth = 0;
    let quoted = false;
    for (let i = start; i < text.length; i++) {
        const ch = text[i];
        if (quoted) {
            if (ch === "\\") i++;
            else if (ch === '"') quoted = false;
        } else if (ch === '"') {
            quoted = true;
        } else if (ch === "{" || ch === "[") {
            depth++;
        } else if (ch === "}" || ch === "]") {
            if (--depth === 0) return JSON.parse(text.slice(start, i + 1)) as T;
        }
    }
}

export function readPublicKlipyGifs(html: string, limit: number): PublicKlipyGif[] {
    const chunks = [];
    for (const [, payload] of html.matchAll(/<script[^>]*>self\.__next_f\.push\((\[.*?\])\)<\/script>/gs)) {
        const [kind, chunk] = JSON.parse(payload);
        if (kind === 1 && typeof chunk === "string") chunks.push(chunk);
    }
    const flight = chunks.join("");
    const records = new Map(Array.from(flight.matchAll(/^([0-9a-f]+):(?=[{\[])/gm), row =>
        [row[1], row.index + row[0].length]));
    const resolve = <T>(value: FlightValue<T> | undefined): T | undefined => {
        if (typeof value !== "string") return value;
        const start = records.get(value.slice(1));
        return start === undefined ? undefined : parseValue<T>(flight, start);
    };

    const gifs = new Map<string, PublicKlipyGif>();
    for (const match of flight.matchAll(/"initialItems":(?=\[)/g)) {
        const items = parseValue<FlightValue<KlipyPageItem>[]>(flight, match.index + match[0].length) ?? [];
        for (const value of items) {
            const item = resolve(value);
            if (item?.type !== "gif" || !item.slug || !/^https:\/\/klipy\.com\/gifs\/[^/?#\s<>]+$/.test(item.url)) continue;
            const files = resolve(item.file);
            const small = resolve(files?.sm);
            const medium = resolve(files?.md);
            const preview = resolve(small?.webp) ?? resolve(medium?.webp) ?? resolve(small?.gif);
            if (!preview || !/^https:\/\/static2?\.klipy\.com\/[^\s<>]+$/.test(preview.url)) continue;
            if (gifs.has(item.slug)) continue;
            gifs.set(item.slug, { slug: item.slug, title: item.title, url: item.url, preview });
            if (gifs.size >= limit) return [...gifs.values()];
        }
    }
    return [...gifs.values()];
}
