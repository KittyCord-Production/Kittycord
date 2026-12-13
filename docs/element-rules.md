# Element rules

A `.theme.css` can style Discord's elements as well as set its color tokens. Rules whose selectors name elements sit in the same file as the `:root` tokens:

```css
:root { --background-base-low: #16181d; --panel: #16181d; --line: #53607933; }

#sidebar-nav, #user-panels { background: var(--panel); border: 1px solid var(--line); border-radius: 16px; }
#sidebar-nav:hover { border-color: #46aec5; }
#user-panels > div:nth-child(1) { display: none; }
```

The token reader takes `:root`, `.theme-dark`, `.theme-light` and `@media (prefers-color-scheme)` as before; everything else is an element rule. Element rules inside those blocks apply in their mode as the tokens do (`.theme-light { #sidebar-nav { background: #f2f3f5; } }`), and `var()` reads that mode's variables, with CSS's fallback. Quick CSS is read after the theme as if it were the theme's last lines: its variables reach the theme's rules, the theme's reach its own, and its rules come last. `@shader background` is left to shader-background. A variable whose name is no Mana token (`--panel`) is the theme's own; a palette alias such as `--bg-4` expands into tokens, so a theme keeps its own names apart from those.

Phoenix has no DOM. While Discord lays out an element, its window holds the stack of element IDs from the root down to it; that stack, with a level for each container without an ID, is the element's path, and selectors match it as CSS matches a DOM path. IDs (`#dm-list`) are strings Discord's engineers wrote and work like classes; component type names (`Avatar`) work like tag names. A rule is written into the element's style each frame, before Discord lays it out. Rules apply in file order and a later one wins; there is no specificity.

Property and at-rule names are read in any case, IDs, type names and font families as written. A theme has up to 4096 rules in each mode, one for each selector and one more for each `color` a container or `svg` rule passes to its text or icons, their blocks up to 65536 properties together, and a selector up to 1024 bytes; it reports its first 100 problems in each mode.

A mistake costs what it costs in CSS: the declaration, rule or at-rule is left out and the rest loads. What is over a limit is left out the same way. Each is logged as `element rules: <file>: line <n>: <why>`. A test in `crates/themes/src/elements/mod.rs` holds the tables below to the reader.

## Finding IDs

The debug shell records the IDs of the containers Discord lays out, and DevTools' Elements tab shows them as a tree. `POST /themes/elements` with `{"record": true}` starts a recording and `{"record": false}` stops it, keeping what it saw; `"reset": true` forgets that. `GET /themes/elements` lists each ID path seen (`path`, the IDs from the window's root down, the container's own last as `id`) with how many times it was laid out, most often first, up to 4096 of them. `POST /themes/elements/light` with `{"path": [...]}` paints every container laid out at that path red until `{"path": null}`. Both put in the container layout hook element rules use, on the platforms they run on, and only while they last; `supported` is `false` where that hook is not there. IDs are Discord's and can change with an update.

## Selectors

| Selector | Read | |
|---|---|---|
| `#dm-list #dm` | yes | an ID anywhere under another |
| `#app-body > #sidebar-nav` | yes | directly under: a container or component between them is a level |
| `#a, #b` | yes | |
| `#chat-row-*`, `#list > * > #row` | yes | `*` in a name is any run of characters, and alone any name; `div` is any container |
| `Avatar > div`, `mana_gpui::components::avatar::Avatar > div` | yes | a type name by its last part or whole, never the last part |
| `div`, `div[id]`, `div:not([id])` | yes | any container, one with an ID, one without |
| `#x:nth-child(2)`, `#x:first-child`, `#x:nth-last-child(2)`, `#x:nth-child(odd)` | yes | every child counts but an added `::before` or `::after`; each row of a scrolling list is a first child; only a container that is itself one of the children has a place, not an `svg`, a `node` or a container a component renders |
| `#x:not(:first-child)` | yes | one part inside |
| `#x:hover` | yes | at the very end, on a container with an ID |
| `#x svg`, `#x > node` | yes | an icon, a layout box that is no container |
| `#x::text`, `#x::icon`, `#x::image`, `#x::box`, `#x::after`, `#x::before` | yes | what `#x` paints, and elements added first and last among its children |
| `*`, `body`, `#app-mount` | no | the token reader's, like `:root`: they hold variables and rules, and a property in them does nothing |
| `Avatar` | no | a type name is never what a rule styles |
| `dm-list` | no | an ID is written `#dm-list` |
| `.dm` | no | there are no classes |
| `div#x` | no | an ID stands alone |
| `#a + #b`, `#a ~ #b` | no | a path holds ancestors, not siblings |
| `#a img` | no | the images an element paints are `#a::image` |
| `#a:focus`, `#a:active` | no | `:hover` is the one state |
| `#x > div:hover`, `#x svg:hover` | no | `:hover` goes on a container with an ID |
| `#a:nth-child(2n+1)` | no | a position is a number, `odd` or `even` |
| `#a:not(#b, #c)` | no | `:not(#b):not(#c)` |
| `div:nth-child(2)::text` | no | what is painted is found by names alone |

## Properties

| Declaration | Read | |
|---|---|---|
| `background: #16181d`, `background: rgb(22 24 29 / 50%)` | yes | any color the token reader reads |
| `background-tint: #ffffff20` | yes | the color of a solid background Discord set itself, its alpha times the tint's, whatever rules set before: the hover and selection fills Discord's components draw keep their states and fades. On a container or `::box` |
| `color: #fff` | yes | on a container, also the text painted inside it, unless its `:hover` sets a color; on `svg`, the icon |
| `border: 2px solid #333`, `border: 1px solid rgb(83, 96, 121)` | yes | solid only |
| `border-color: #333`, `border-top-width: 0`, `border-width: 1px 0` | yes | |
| `border-radius: 16px`, `border-top-left-radius: 0` | yes | |
| `padding: 4px 8px`, `margin-right: 12px`, `inset: 0`, `top: 100%` | yes | one to four values; a percentage is of the parent |
| `padding-inline: 4px 8px`, `margin-block: 2px`, `inset-inline: 0`, `border-block-width: 1px` | yes | two opposite sides, start then end |
| `padding-inline-start: 4px`, `inset-block-end: 0`, `border-inline-end-width: 1px` | yes | one side, as for left-to-right text |
| `width: 49px`, `height: 50%`, `min-width: 0`, `max-height: 10px`, `gap: 12px` | yes | |
| `position: absolute` | yes | `absolute` or `relative` |
| `display: none` | yes | |
| `display: flex` | no | an element is flex or block as Discord made it |
| `flex-direction: column`, `align-items: center`, `align-self: flex-end`, `justify-content: space-between` | yes | on a container, with CSS's keywords |
| `align-items: middle` | no | |
| `flex-wrap: wrap` | yes | on a container: `nowrap`, `wrap` or `wrap-reverse` |
| `flex-grow: 1`, `flex-shrink: 0` | yes | on a container, a number from 0 to 1000; `flex-grow` on a build whose style has it |
| `row-gap: 4px`, `column-gap: 8px`, `gap: 4px 8px` | yes | `gap`'s two values are the row gap, then the column gap |
| `opacity: 0.5` | yes | |
| `opacity: 50%` | no | a number from 0 to 1 |
| `overflow: visible` | yes | `visible`, `clip` or `hidden` |
| `overflow-x: hidden`, `overflow-y: clip`, `overflow: hidden visible` | yes | `overflow`'s two values are x, then y |
| `overflow: scroll` | no | |
| `content: "chat"`, `content: ""` | yes | on `::before` and `::after`, which are added only with one: up to 200 bytes, in `#x`'s font and color unless they set their own |
| `font-family: "DM Mono"`, `font-size: 16px`, `font-weight: 500`, `line-height: 16px` | yes | on `::before` and `::after`, their text; on a container they reach none of Discord's text, which brings its own font, so change a family everywhere with `@font-face` |
| `line-height: 1.5` | no | write px |
| `color: #fff !important` | no | a later rule wins |
| `width: calc(100%)` | no | |
| `width: 12` | no | a length has a unit; `0` alone does not need one |
| `border-width: 1dpx` | yes | a pixel at any zoom, for hairlines |
| `colour: #fff` | no | unknown property |

Lengths are pixels at 100% zoom: `px` are written as rems, a 16th of one, which Discord's zoom scales as it scales its own sizes; `dpx` are not.

## At-rules

| CSS | Read | |
|---|---|---|
| `@font-face { font-family: "Figtree"; src: url("fonts/Figtree.ttf"); }` | yes | a font file in the themes folder, for Discord's process only, on every platform, Windows too; the name is a family the file holds, or the face is left out with a warning naming what it holds; a file over 64 MiB is left out too |
| `@font-face { font-family: "gg sans"; src: url("fonts/Figtree.ttf"); }` | yes | one of Discord's families named for a file of one family stands for it |
| `@font-face { font-family: "X"; src: local("Y"); font-weight: 700; }` | no | that descriptor is left out and the face kept: the font's own weights and styles are used |
| `@font-face { font-family: "gg sans"; src: local("Figtree"); }` | yes | Discord's main or code family (`gg sans`, `ABC Ginto…`, `gg sans mono`) stands for another; a plugin's fonts win; left out when the family is one the theme brings in files, none read, and is not installed |
| `@import "palette.css";` | no | a theme is one file: `@import` is not read |
| `.theme-light { #x { gap: 4px; } }`, `@media (prefers-color-scheme: dark) { #x { gap: 4px; } }` | yes | in that mode only |
| `@media (min-width: 800px) { #x { gap: 4px; } }`, `@media (prefers-color-scheme: dark) and (min-width: 800px) { }` | no | `@media` is read for `prefers-color-scheme` only |
| `@layer base { }` | no | |

## Where rules are applied

| Rule ends in | Applied | Hook |
|---|---|---|
| a container (`#id`, `div`) | as the container is laid out, into its style or its hover style; `background-tint` only where Discord set a solid background | `Div`'s layout |
| `svg` | as an `Svg` is laid out, into its style; with no position in the selector, also its color as any icon is painted | `Svg`'s layout |
| `node` | into the style the box hands the layout engine | the layout request, which also reads the rem size painted `px` lengths follow |
| `::text`, `::icon`, `::image`, `::box` | as GPUI paints it, on a copy of the color, corners or quad; so `::text` takes a color, not a font | `Window::paint_glyph`, `paint_svg`, `paint_image`, `paint_quad` |
| `::before`, `::after` | as the container is laid out: a container of their own put first and last among its children and styled as containers are, which GPUI lays out, paints and drops with it; `position: absolute` places one against the container, and `#x::text` and `#x::box` reach what it paints as they reach `#x`'s own | `Div`'s layout |
| `@font-face` | its file is read when the theme is applied and handed to GPUI's text system on Discord's UI thread; Discord's family is mapped as fonts are looked up | `TextSystem::add_fonts`, the font lookup |

What the hooks need is located as Discord starts, but a hook goes in only while a rule in effect needs it, put in and taken out as the theme is applied, on Discord's UI thread: a theme without element rules hooks nothing, and one with only `::text` rules hooks only `paint_glyph`. If a locator misses, a hook does not go in or one panics, element rules are off for the rest of the run: every hook comes out, the log and a banner say why, and the theme's tokens apply as before. Element rules run on macOS on Apple silicon, Linux on x86-64 and Windows on x86-64 only. macOS on Intel is not supported: there, as anywhere else, they stay off with a warning, and `@font-face`, which needs none of their hooks, still applies. An `svg` rule with a position in its selector reaches only GPUI's `Svg`, not Mana's own icon element or a Lottie icon.
