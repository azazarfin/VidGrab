# VidGrab Desktop Design System (Operate Mode)

## Aesthetic Direction & Mode
- **Mode:** Operate — precision, scannability, calm density, and earned familiarity for a daily-driver desktop utility.
- **Visual World:** Layered cool-graphite studio shell (`#0b0e14` rail, `#10141e` workspace canvas, `#161b28` primary panels, `#1d2434` interactive controls) paired with crisp luminous slate ink (`#eef1f8`, muted `#9aa5be`) and restrained cobalt-indigo accent (`#7c86ff`) used strictly for primary actions, active navigation, progress bars, and focus rings.
- **Semantic Palette:**
  - Success / Connected / Verified: `#34d399` (tinted surface `rgba(52, 211, 153, 0.12)`)
  - Warning / Auth Required / Paused: `#fbbf24` (tinted surface `rgba(251, 191, 36, 0.12)`)
  - Error / Critical / Failed: `#f87171` (tinted surface `rgba(248, 113, 113, 0.12)`)
  - Info / Downloading: `#7c86ff` (tinted surface `rgba(124, 134, 255, 0.14)`)

## Typography & Data Clarity
- **Body & UI Controls:** `Source Sans 3` (self-hosted Fontsource WOFF2, zero external requests), 14px base, 1.45 line-height.
- **Section Headings & Brand:** `Space Grotesk` 600 (self-hosted Fontsource WOFF2), fixed rem scale (`1.125rem` / `1.0rem`), tight tracking (`-0.02em`). Never used on buttons, data, or form labels.
- **Tabular Numerals:** `font-variant-numeric: tabular-nums` on every download speed, file size, ETA, progress percentage, badge count, and revision number so live numbers never jitter horizontally.
- **Monospace:** Reserved strictly for URLs, file paths, extension IDs, and `about:config` preferences.

## Structural & Craft Rules
- **Two-pane Desktop Shell:** Fixed `220px` left navigation rail on desktop (collapsing cleanly into a top horizontal bar below `780px`), full-height scrollable workspace with `max-width: 1040px` measure.
- **No Nested Cards / No Eyebrows / No Heavy Left Borders:** Flat hairline `1px solid var(--border)` panels separated by clean whitespace (`16px–20px` rhythm); horizontal row dividers inside lists rather than stacked boxes-inside-boxes.
- **Authored SVG Iconography:** Unified `1.75px` stroke `16px`/`18px` SVG icon set in `src/components/Icons.tsx`; never emoji or Unicode glyph substitutes.
- **Accessible Controls & Browser Surfaces:** Custom themed scrollbars, `::selection` highlight, visible `2px` focus rings (`:focus-visible`), `>= 4.5:1` text contrast, native `<dialog>` modals for destructive confirmations, and `150ms–200ms` state transitions respecting `prefers-reduced-motion`.
