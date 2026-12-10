# Native themes

`catalog.json` contains the original light and dark style tokens from the nine user-selected
tweakcn pages. Source links are stored beside each theme. The names are Komando's own and
describe each theme's colors (Graphite, Sage, Walnut, Dusk, Berry, Brass, Jade, Lagoon and
Cobalt). Theme IDs keep the original names, so saved choices stay valid; the default,
Graphite, is `komando-default`.

A theme is only its colors. The exports also list fonts, corner radii, shadows and spacing;
those are ignored, so every theme uses the platform's interface font (see
`src/theme/ui_font.rs`), Cascadia Mono for monospace text, an 8px base radius and no shadows.
The native adapter converts hex and OKLCH colors once and preserves separate semantic
foreground/background pairs.
Foregrounds below 4.5:1 contrast are minimally adjusted for native labels and controls;
the original tokens are unchanged. Terminal colors are chosen separately (see
`src/theme/terminal_colors.rs`); with **Match theme**, the terminal derives its foreground,
background, cursor and selection from the same variant, retaining semantic ANSI colors and
the standard xterm 256-color cube. Selection text uses its own readable foreground.

Inter and other families are bundled under `assets/fonts/themes` from [Google Fonts](https://github.com/google/fonts/tree/main/ofl) with the upstream SIL Open
Font License and stay available as terminal fonts. The interface's monospace text and the
terminal use bundled Cascadia Mono, the terminal unless a font is set in Settings.

Lagoon's source supplies a light-colored background in both variants; its dark variant
is replaced by a true dark palette in `refinements.json`. Terminal highlight contrast
follows the actual background brightness.

Surfaces are solid by default. Optional Mica remains a separate appearance setting.

The dropdown swatches show the refined background, sidebar, primary and accent colors,
in that order. Selecting a theme persists it separately for
light and dark mode; removed or unknown IDs resolve to Graphite.
