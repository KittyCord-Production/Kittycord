import { UserStore } from "@api/Stores";
import { registerStyle } from "@api/Styles";
import { Devs } from "@utils/constants";
import definePlugin from "@utils/types";

const STYLE_ID = "theme-attributes";
const AVATAR_SIZES = [128, 256, 512, 1024, 2048, 4096] as const;

let disposeStyle: (() => void) | null = null;

function buildAvatarUrl(user: Record<string, any> | undefined, size: number): string | null {
    if (!user?.id) return null;
    if (typeof user.avatar === "string" && user.avatar.length > 0) {
        const ext = user.avatar.startsWith("a_") ? "gif" : "png";
        return `https://cdn.discordapp.com/avatars/${user.id}/${user.avatar}.${ext}?size=${size}`;
    }
    const discrim = Number(user.discriminator ?? 0);
    const index = Number.isFinite(discrim) && discrim > 0
        ? discrim % 5
        : Number((BigInt(String(user.id)) >> 22n) % 6n);
    return `https://cdn.discordapp.com/embed/avatars/${index}.png?size=${size}`;
}

function escapeCssString(value: string): string {
    return value.replace(/\\/g, "\\\\").replace(/"/g, '\\"');
}

function syncThemeAttributes(userOverride?: Record<string, any>): void {
    const me = userOverride ?? UserStore.getCurrentUser();
    const lines: string[] = [];
    if (me?.id) {
        lines.push(`    --self-user-id: "${escapeCssString(String(me.id))}";`);
        if (typeof me.username === "string") {
            lines.push(`    --self-username: "${escapeCssString(me.username)}";`);
        }
        for (const size of AVATAR_SIZES) {
            const url = buildAvatarUrl(me, size);
            if (url) lines.push(`    --avatar-url-${size}: url("${url}");`);
        }
    }
    disposeStyle?.();
    disposeStyle = null;
    if (lines.length > 0) {
        disposeStyle = registerStyle(STYLE_ID, `:root {\n${lines.join("\n")}\n}`);
    }
}

definePlugin({
    name: "ThemeAttributes",
    description: "Adds data attributes to various elements for theming purposes",
    tags: ["Appearance", "Customisation"],
    authors: [Devs.Ven, Devs.Board],
    isVencord: true,

    start() {
        syncThemeAttributes();
    },

    stop() {
        disposeStyle?.();
        disposeStyle = null;
    },

    gateway: {
        READY(data: any) {
            if (data?.user) syncThemeAttributes(data.user);
        },
        USER_UPDATE(data: any) {
            const me = UserStore.getCurrentUser();
            if (data?.id && (!me?.id || data.id === me.id)) {
                syncThemeAttributes(data);
            }
        },
    },
});
