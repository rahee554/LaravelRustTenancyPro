# TenancyPro brand kit

**What the mark means:** the gear is the one Rust application, the separate disks inside it are the tenants' databases, and the orange disk is the tenant the current request belongs to.

## Colours

| Role | On light | On dark |
|---|---|---|
| Accent (gear and active disk) | `#C2410C` | `#F97342` |
| Ink (other disks and wordmark) | `#2B1A14` | `#F5EDE8` |
| Second line of text | `#6B5248` | `#C9B6AB` |
| Background | `#FFFFFF` | `#1A100C` |

There is one accent, burnt orange, in a lighter step for dark backgrounds. It has a contrast of 5.2:1 on white and 6.7:1 on `#1A100C`; ink is above 16:1 on both.

## Rules

- **Clear space:** keep at least the width of two gear teeth free on every side of the mark or logo.
- **Smallest size:** mark 16 px, logo with the "for Laravel Rust" line 200 px wide.
- **One colour:** use `svg/monochrome/`. All disks are then the same colour and the gaps carry the shape, so never fill the gaps.
- Do not rotate or stretch the mark, colour another disk, put a letter in the gear, or add gradients or shadows.
- It is a generic gear. Do not make it look like the Rust project's own logo.

## Which file

- `svg/logos/`, `png/logos/` (560, 1120 and 2240 px wide): mark and wordmark, transparent or on a card. "light" and "dark" name the background the file is made for.
- `svg/icons/`, `png/icons/` (16 to 1024 px): the mark alone, transparent or on a tile. The PNG files from 16 to 64 px are redrawn on the pixel grid, with fewer teeth from 48 px down and one disk less at 32 and 16 px, so use them instead of scaling a larger one down. At 16 px the "background" version fills only the inside of the gear, because a tile would swallow the teeth.
- `svg/monochrome/`: black and white.
- `svg/editable/`: the logo with live text, for changes. It needs Instrument Sans installed to look right.
- `favicon/`: SVG that follows light and dark mode, ICO, PNG, Apple and Android icons and a manifest.
- `preview.html`: all of it on one page.
- `build/`: the script that draws every SVG, PNG and ICO file. How to run it is at the top of `build/build.py`.

In the folder above: `banner.svg` (1200 x 400), `logo.svg` and `logo-light.svg` (cards, 480 x 120), `mark.svg` (tile), and `brand/`, the copies used by the README and the docs site.

## Type

The wordmark is Instrument Sans SemiBold, converted to outlines, so no font is needed. Copyright 2022 The Instrument Sans Project Authors, SIL Open Font License 1.1 (<https://github.com/Instrument/instrument-sans>). No font file is included.

## README

```html
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/brand/logo-dark-transparent.svg">
  <source media="(prefers-color-scheme: light)" srcset="assets/brand/logo-light-transparent.svg">
  <img alt="TenancyPro for Laravel Rust" src="assets/brand/logo-light-transparent.svg" width="560">
</picture>
```

## Favicon

Copy `favicon/` into the public directory, then add:

```html
<link rel="icon" type="image/svg+xml" href="/favicon/favicon.svg">
<link rel="alternate icon" href="/favicon/favicon.ico" sizes="48x48">
<link rel="apple-touch-icon" href="/favicon/apple-touch-icon.png">
<link rel="manifest" href="/favicon/site.webmanifest">
```

The SVG files load nothing from outside. The mark is custom package artwork, not an official Laravel or Rust logo.
