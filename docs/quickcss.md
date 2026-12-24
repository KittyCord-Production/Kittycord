# QuickCSS element ids

Phoenix has no DOM or web class names. QuickCSS and themes use the ids Phoenix gives its elements.

```css
:root {
    --background-primary: #1e1e2e;
    --background-secondary: #181825;
    --background-tertiary: #11111b;
    --background-floating: #313244;
    --border-subtle: #45475a;

    --brand-500: #cba6f7;
    --header-primary: #ffffff;
    --text-normal: #cdd6f4;
    --text-muted: #a6adc8;

    --font-primary: "Poppins";
    --font-code: "JetBrains Mono";

    --background-image: url("https://i.imgur.com/haXMPNr.png");
}
```

Ids combine with `>`, descendant selectors, `:hover`, `:focus-within`, `:is`, `:not` and `:where`. An id that repeats, like `#guild` or `#dm-item`, matches every one of them.

`div` matches any GPUI container. Use `div[id]` for containers with a QuickCSS id and `div:not([id])` for the rest. A `*` in an id matches any number of characters, as in `#chat-row-*`.

`#dm-list > div:nth-child(odd)` selects containers in odd positions. Positions start at 1 and count all direct children, including text and icons. Use `:first-child`, `:last-child`, `:nth-child(2)` or `:nth-last-child(2)`. Both nth selectors accept a positive integer, `odd` or `even`.

`::before` and `::after` add children when `content` is a quoted string of up to 200 bytes. Use `content: ""` for a box without text. Added children do not count toward child positions. Their text accepts `font-family`, `font-size`, `font-weight` and `line-height` in pixels.

```css
#dm-list::before {
    content: "Messages";
    font-weight: 600;
    padding-inline: 8px;
}

.theme-dark {
    #dm-item:hover { background-tint: #ffffff80; }
}

@media (prefers-color-scheme: light) {
    #dm-item { border: 1dpx solid #ddd; }
}
```

Use `svg` for native icons. On Windows x64, `Avatar > div` matches a container rendered directly by an Avatar component. A full name such as `mana_gpui::components::avatar::Avatar` works too.

`#dm-item > node` can set lengths, `position: relative`, `position: absolute` and `display: none` on non-container layout requests. Only fields traced through the native layout conversion are available.

Paint rules are available on supported Windows x64, Linux x64 and macOS arm64 builds. Builds with an unrecognized native paint layout skip these rules. `#dm-item::text` and `#dm-item::icon` take `color`, `::image` takes corner radii, and `::box` takes a background, border color, widths and radii. These rules change the drawing without moving surrounding elements. `background-tint` multiplies the original solid fill's alpha by the tint's alpha.

Use `@font-face { font-family: "gg sans"; src: url("fonts/Example.ttf"); }` to replace the main family, or `src: local("Example")` for an installed family. Font files must be inside the themes folder and at most 64 MiB. Supported extensions are `.ttf`, `.otf` and `.ttc`. Use the file's family name or map a single-family file to `gg sans`, `gg sans mono` or an ABC Ginto family. FontLoader settings take precedence.

Other properties include `opacity`, `color`, `background`, `background-color`, `border` (solid), `border-color`, `border-width`, `border-radius`, `box-shadow` (px lengths), `margin`, `padding`, `gap`, sizes, `inset`, `position`, `display`, `flex`, `flex-direction`, `flex-wrap`, `align-items`, `align-self`, `justify-content`, `overflow`, `transform`, `transition`, `pointer-events`, `z-index`, `grid-template-rows` and `grid-template-columns`.

Margins, padding, insets and border widths accept logical sides such as `margin-block` and `border-inline-end-width`. Inline start is left. For element lengths, `px` follows the host zoom and `dpx` stays fixed.

Pictures need an `https://` URL and work on Windows only for now:

- `background-image: url(...)`, or `background` with a `url(...)` in it, draws behind the element.
- `content: url(...)` replaces what the element shows.
- `background-size` or `object-fit` takes `cover` or `contain`.
- A `linear-gradient` with one colour all the way through tints the picture.

Ids come from Phoenix and can change with a Phoenix update.

[quickcss-keys.md](quickcss-keys.md) lists the ids seen on screen, grouped by where they are, and every id-like string in the binary.

The QuickCSS editor marks rejected rules and declarations with line numbers when opening or saving. Valid rules still apply. Both color schemes are checked.

Colors accept named CSS colors, `oklch()`, `color-mix(in hsl, red, blue)` and `color-mix(in srgb, black 30%, white)`. Alignment supports `baseline` and `stretch` for items and `space-around` for justification.

## Theme settings

Open **Themes > Customize themes and icons**. The editor stores each theme's choices separately. Put up to 16 parameters in the first comment of a local or linked stylesheet.

```css
/**
 * @param fade number 0.8 0..1 Opacity
 * @param accent color #ff7a3c Accent
 * @param rounded switch on Rounded
 * @param direction select row|column Direction
 */
#dm-item {
    opacity: var(--param-fade);
    color: var(--param-accent);
    flex-direction: var(--param-direction);
}
```

A switch gives `1` or `0`. The first select option is the default.

## Icon packs

Put a pack in `themes/icons/<pack>/`. For example, save this as `manifest.json` beside `settings.svg` and `chat.svg`.

```json
{
    "name": "Outline",
    "icons": {
        "Settings": "settings.svg",
        "ic_mana_chat": "chat.svg"
    }
}
```

Use local SVG files up to 128 KiB each. The loader reads up to 2,048 entries and 16 MiB per pack. Choose the pack under **Customize themes and icons**. Restart Phoenix if cached icons still show the previous artwork.

## Example: Midnight

A port of the floating panels from [Midnight](https://github.com/refact0r/midnight-discord) by refact0r (MIT). `gap` does nothing between the panels, so the outer element's padding makes the space and the element inside it carries the outline.

```css
:root {
    --background-primary: hsl(220, 15%, 10%);
    --background-secondary: hsl(220, 15%, 10%);
    --background-tertiary: hsl(220, 15%, 10%);
    --background-floating: hsl(220, 15%, 13%);
    --border-subtle: hsl(220, 15%, 16%);

    --brand-500: #46aec5;
    --header-primary: hsl(220, 45%, 95%);
    --text-normal: hsl(220, 20%, 60%);
    --text-muted: hsl(220, 15%, 40%);

    --font-primary: "Figtree";

    --gap: 12px;
    --radius: 12px;
    --border: hsl(220, 15%, 20%);
    --border-hover: hsl(220, 15%, 30%);
}

#workspace { padding: 0 var(--gap) var(--gap); }
#rail-nav { padding-right: 1px; padding-bottom: 42px;}
#sidebar-nav { padding-right: var(--gap); padding-bottom: 76px; }
#rail { padding-top: 8px; }

#rail, #channels, #user-panels-host, #friends-main, #chat-pane {
    border-width: 1px;
    border-color: var(--border);
    border-radius: var(--radius);
    transition: border-color .2s ease;
}

#rail:hover, #channels:hover, #user-panels-host:hover, #friends-main:hover, #chat-pane:hover {
    border-color: var(--border-hover);
}

```
