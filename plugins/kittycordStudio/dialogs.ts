import { openModal } from "@utils/modal";
import { showToast } from "@utils/native";

import { defaultFor, hex, isDefaultColors, type Base, type GalleryEntry } from "./palette";
import { applyTheme, loadGallery, saved } from "./store";

const FIELDS = [
    ["bg", "Background"],
    ["accent", "Accent"],
    ["text", "Text"],
    ["muted", "Muted text"],
] as const;

type Field = typeof FIELDS[number][0];

const DEFAULT_HINT = "Colors are hex codes like #1e1e2e.";

let editorModal: Equicord.CustomModalHandle | null = null;
let galleryModal: Equicord.CustomModalHandle | null = null;

function isField(action: string): action is Field {
    return FIELDS.some(([field]) => field === action);
}

export function openEditor() {
    if (editorModal) return;
    const draft: Base = { ...saved() };
    let hint = DEFAULT_HINT;
    let modal: Equicord.CustomModalHandle | null = null;
    const buildBody = (): Equicord.UiNode => {
        const children: Equicord.UiNode[] = [
            { type: "text", text: "Pick a few colors and Discord follows.", size: 13, color: "muted" },
        ];
        for (const [field, title] of FIELDS) {
            children.push({ type: "text", text: title, size: 13, weight: 600 });
            children.push({
                type: "input",
                id: `kittycord-studio-${field}`,
                value: draft[field],
                placeholder: "#rrggbb",
                action: field,
            });
        }
        children.push({
            type: "checkbox",
            label: "Light mode",
            value: draft.light,
            action: "light",
        });
        children.push({ type: "text", text: hint, size: 12, color: "muted" });
        return { type: "stack", gap: 8, children };
    };
    const redraw = () => modal?.update({ body: buildBody() });
    modal = openModal({
        title: "Kittycord Studio",
        size: "md",
        body: buildBody(),
        footer: [
            { id: "kittycord-studio-reset", label: "Reset to default", variant: "secondary", action: "reset" },
            { id: "kittycord-studio-apply", label: "Apply", variant: "primary", action: "apply" },
        ],
        onAction(action, value) {
            if (action === "reset") {
                Object.assign(draft, defaultFor(draft.light));
                hint = "Back to the defaults. Apply to use them.";
                redraw();
                return;
            }
            if (action === "light") {
                const light = !draft.light;
                if (isDefaultColors(draft)) Object.assign(draft, defaultFor(light));
                else draft.light = light;
                redraw();
                return;
            }
            if (action === "apply") {
                for (const [field, title] of FIELDS) {
                    if (hex(draft[field]) === null) {
                        hint = `${title} needs a hex code like #1e1e2e.`;
                        redraw();
                        return;
                    }
                }
                for (const [field] of FIELDS) {
                    const normalized = hex(draft[field]);
                    if (normalized !== null) draft[field] = normalized;
                }
                if (applyTheme(draft)) {
                    hint = "Applied.";
                    redraw();
                }
                return;
            }
            if (isField(action)) {
                draft[action] = value ?? "";
            }
        },
        onClose() {
            if (editorModal === modal) editorModal = null;
        },
    });
    editorModal = modal;
}

function buildGalleryBody(entries: GalleryEntry[] | "loading" | null): Equicord.UiNode {
    const rows: Equicord.UiNode[] = [];
    if (entries === "loading") {
        rows.push({ type: "text", text: "Loading themes.", color: "muted" });
    } else if (entries === null) {
        rows.push({ type: "text", text: "Could not load themes.", color: "muted" });
    } else if (entries.length === 0) {
        rows.push({ type: "text", text: "No themes yet.", color: "muted" });
    } else {
        entries.forEach((entry, index) => {
            const details: Equicord.UiNode[] = [{ type: "text", text: entry.name, size: 14, weight: 700 }];
            if (entry.author) details.push({ type: "text", text: `By ${entry.author}`, size: 13, color: "muted" });
            rows.push({
                type: "row",
                gap: 8,
                align: "center",
                children: [
                    { type: "stack", gap: 2, flexGrow: 1, children: details },
                    {
                        type: "button",
                        id: `kittycord-studio-apply-${index}`,
                        label: "Apply",
                        variant: "secondary",
                        action: `apply:${index}`,
                    },
                ],
            });
        });
    }
    return {
        type: "stack",
        gap: 8,
        children: [
            { type: "text", text: "Themes other people made, most liked first.", size: 13, color: "muted" },
            { type: "scroll", maxHeight: 480, gap: 8, paddingY: 4, children: rows },
        ],
    };
}

export async function openGallery() {
    if (galleryModal) return;
    let entries: GalleryEntry[] = [];
    let modal: Equicord.CustomModalHandle | null = null;
    modal = openModal({
        title: "Community Themes",
        size: "lg",
        body: buildGalleryBody("loading"),
        onAction(action) {
            if (!action.startsWith("apply:")) return;
            const index = Number(action.slice(6));
            const entry = Number.isInteger(index) ? entries[index] : undefined;
            if (!entry) return;
            if (applyTheme(entry.base)) showToast?.(`Applied ${entry.name}.`, "success");
        },
        onClose() {
            if (galleryModal === modal) galleryModal = null;
        },
    });
    galleryModal = modal;
    const loaded = await loadGallery();
    if (galleryModal !== modal) return;
    if (loaded === null) {
        modal.update({ body: buildGalleryBody(null) });
        return;
    }
    entries = loaded;
    modal.update({ body: buildGalleryBody(entries) });
}

export function closeDialogs() {
    const editor = editorModal;
    editorModal = null;
    editor?.close();
    const gallery = galleryModal;
    galleryModal = null;
    gallery?.close();
}
