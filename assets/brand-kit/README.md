# AF-MultiTenancy — Tenant Gateway (Concept 10)

Brand kit for Laravel Rust. The original gateway brackets, three tenant servers and horizontal composition are retained. The original blue accents are replaced with a warm Rust-inspired orange; the Laravel accent uses #FF2D20.

## Palette

| Role | Hex |
|---|---|
| Laravel red | `#FF2D20` |
| Rust-inspired burnt orange | `#D65A23` |
| Light-theme server charcoal | `#29313B` |
| Dark-theme server silver | `#D7DCE2` |
| Light background | `#FFFFFF` |
| Dark background | `#171B22` |

The orange is a custom Rust-inspired accent, not an assertion of an official Rust brand color. Text is outlined in production SVGs (no fonts required); editable alternatives use Inter with system font fallbacks. No font files are included. LED dots are transparent cutouts.

## Choose the right asset

- `svg/logos/`: full horizontal banner with light/dark panels or transparent backgrounds. Use matching theme for transparent versions.
- `svg/icons/`: square icon, 96 × 96 viewBox; transparent or rounded app tile.
- `svg/monochrome/`: black and white single-color logos and icons.
- `svg/editable/`: live-text variants for modifications.
- `png/logos/`: 560, 1120 and 2240 px widths; PNG icon sizes 16–1024 px in `png/icons/`.
- `favicon/`: adaptive SVG, ICO, Apple and Android icons, example manifest.
- `preview.html`: local browser gallery with download links.

## GitHub README

Copy the required SVGs into your repository (for example `assets/brand/`), then use:

```html
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/brand/logo-dark-transparent.svg">
  <source media="(prefers-color-scheme: light)" srcset="assets/brand/logo-light-transparent.svg">
  <img alt="AF-MultiTenancy — for Laravel Rust" src="assets/brand/logo-light-transparent.svg" width="560">
</picture>
```

## Website favicon

Copy `favicon/` into your public directory, then add:

```html
<link rel="icon" type="image/svg+xml" href="/favicon/favicon.svg">
<link rel="alternate icon" href="/favicon/favicon.ico">
<link rel="apple-touch-icon" href="/favicon/apple-touch-icon.png">
```

All SVG graphics are self-contained and use no external assets. The mark is custom package artwork, not an official Laravel or Rust logo.
