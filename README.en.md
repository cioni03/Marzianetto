<p align="center">
  <img src="packaging/assets/marzianetto_3.gif" alt="marzianetto" width="180">
</p>

# marzianetto

Compress, resize and convert images with a lightweight desktop app for macOS, Windows and Linux.

## Features

- Add images or folders with drag and drop or the file picker, with parallel decoding and thumbnail generation. Choose whether folder import includes subfolders.
- Fetch and select images directly from web pages or entire websites (`+ Da web`), with independent filters for minimum file size (KiB) and/or minimum resolution (width and/or height in pixels).
- Filter the list by name or format, sort by column (name, format, original size, output size, savings), and select specific rows to process only those or remove them.
- Process batches in parallel across CPU cores with live progress and estimated time remaining (ETA).
- Preview images and compare original and compressed file sizes.
- Keep each image's original format or optionally export as JPEG/JPG, PNG, WebP, AVIF, BMP, TIFF or GIF using **Converti formato**.
- Toggle **Comprimi** and **Converti formato** independently to compress only, convert only, or do both. Controls for inactive operations are hidden; resizing is independent too.
- **Comprimi** never makes a file larger when the format does not change. Enable **Mantieni l'originale se più grande** to skip saving files that would not get smaller, also when converting; if the original contains metadata to remove, a cleaned version of it is still saved.
- Preserve transparency automatically in formats that support it, otherwise composite on white without asking. PNG and TIFF also preserve 16-bit alpha.
- Adjust image quality and resize by the long or short edge while keeping the aspect ratio.
- Save copies beside the originals, in a separate folder, or replace the originals after confirmation.
- Remove image metadata, including EXIF/GPS. This privacy option is enabled by default. Colors are converted to sRGB before their profile is removed.
- Import HEIC photos on macOS. HEIC is read-only: photos are saved as JPEG unless another format is chosen.
- Review progress, per-file results and total space saved, and use keyboard shortcuts (`⌘/Ctrl+A`, `⌘/Ctrl+Enter`, `Delete`/`Backspace`, `Esc`).
- Switch UI language (**English**, **Italiano**, **Español**, **Deutsch**, **Français**, **Português**, **Русский**, **中文**, managed via JSON files in `locales/`, English fallback), configure startup update checks, and add/remove the system context menu from the **Preferences** popup.

Settings are saved automatically. Image processing runs locally on your computer.

## Run from source

Install stable Rust, then run:

```sh
cargo run --release
```

For platform-specific builds (`.dmg`, Windows `.exe`/ZIP and Linux AppImage), see [BUILDING.md](BUILDING.md).

## Notes

- Animated GIFs and multi-page TIFFs are converted from their first frame/page. Replacing those originals is disabled.
- With **Comprimi** off, the saved quality slider is ignored: PNG is uncompressed, WebP is lossless, and JPEG/AVIF use quality 100. The target format's encoding limits still apply: JPEG/AVIF are not guaranteed lossless and GIF uses a limited palette. With compression, conversion and resizing all off, the run button is hidden.
- JPEG/JPG automatically composites transparency on white. GIF retains fully transparent pixels and composites unsupported partial transparency on white. Conversion is never blocked because of transparency, and no confirmation is needed.
- Transparent AVIF output automatically uses quality 100, since the encoder shares its color and alpha quality setting.
- Existing saved preferences retain their selected conversion format; new installations keep the original format unless conversion is enabled.
- PNG is lossless at quality 100. Below that, colors are reduced to a palette of up to 256 only when the difference is minimal.
- WebP is limited to 16383 pixels per side.
- Files kept without re-encoding may retain their color profile. Metadata cannot be removed from TIFF files that are only copied: a warning is shown. Unsupported metadata may not be preserved when metadata removal is turned off.
- Replacing originals cannot be undone. Keep backups of important images.
- The macOS package is not notarized, and Windows/Linux release builds should be verified on their target systems.
