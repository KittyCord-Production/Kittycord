import { build } from "esbuild";
import { copyFile, mkdir } from "node:fs/promises";
import { join } from "node:path";

export async function bundleQuickCss(root: string) {
    const out = join(root, "../dist/quick-css");
    await mkdir(out, { recursive: true });
    await build({
        absWorkingDir: root,
        entryPoints: {
            "editor": "quick-css/editor.js",
            "editor-worker": "node_modules/monaco-editor/esm/vs/editor/editor.worker.js",
            "css-worker": "node_modules/monaco-editor/esm/vs/language/css/css.worker.js",
        },
        outdir: out,
        bundle: true,
        format: "esm",
        minify: true,
        legalComments: "inline",
        charset: "utf8",
        loader: { ".ttf": "dataurl" },
        target: ["chrome109", "firefox115", "safari17"],
    });
    await copyFile(join(root, "quick-css/index.html"), join(out, "index.html"));
    for (const name of ["LICENSE", "ThirdPartyNotices.txt"]) {
        await copyFile(join(root, "node_modules/monaco-editor", name), join(out, name));
    }
}
