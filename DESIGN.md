# Design

## App

The window follows the original Never Sleep for Mac. Its colors, sizes and layout are in `src/ui.rs`, and its texts in `src/text.rs`.

## Website

One static page, `docs/index.html`, published with GitHub Pages. It has no framework, build step, tracking, or outside requests.

- **Purpose:** show what the app does and lead to the download, the only primary action.
- **Signature:** the page is on the same power supply as the app. Pulling the plug on the screenshot dims the amber glow behind it. That glow has no other use.
- **Images:** real screenshots of the app, never redrawn ones.
- **Color:** neutral surfaces and one amber accent, with separate light and dark tokens that follow the system.
- **Type:** Segoe UI Variable, with system fallbacks. Weights 400 and 600. Sizes and spacing are tokens at the top of the file.
- **Layout:** left-aligned columns separated by space and thin lines, without cards.
- **Words:** plain and honest. What has not been tested is said where it matters.
