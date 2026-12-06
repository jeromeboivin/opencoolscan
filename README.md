# OpenCoolScan

An open-source replacement for **Nikon Scan** on Linux, written in Rust, for the
**Nikon Coolscan IV ED (LS-40)** film scanner.

![OpenCoolScan scan window with a strip of black & white pictures from a Coolscan IV, a seagull stealing a fry at Fisherman's Wharf, San Francisco](docs/screenshot.png)

* Pure-Rust USB driver ([nusb](https://crates.io/crates/nusb)): no libusb, no SANE, no Windows VM.
* A graphical app (`opencoolscan`) and a command-line tool (`ocs`).
* Colour negatives, slides and B&W film, with IR dust removal, scratch removal, frame detection
  and batch scanning of a whole strip.

The scanner protocol is based on the SANE `coolscan2`/`coolscan3` backends and on observation of
the scanner's USB traffic. It is documented in [docs/PROTOCOL.md](docs/PROTOCOL.md).

> **Status: first version.** It has been tested on one real LS-40 (firmware 1.20) with the
> SA-21 strip holder and B&W negatives. Colour film and the IR dust removal have been tested
> only against the built-in simulator. The LS-50 and LS-5000 use the same protocol and may work,
> but they are untested. Reports are welcome.

## Features

| Nikon Scan feature | OpenCoolScan |
|---|---|
| Scanning at 8/12 bits and 90–2900 dpi, with frame selection | ✅ tested on a real LS-40 |
| Batch scanning of frames from the strip holder (SA-21), thumbnails | ✅ thumbnail drawer, Ctrl/Shift selection |
| Detecting the pictures actually on the strip, frame position adjustment | ✅ `ocs detect`, `--auto-frames`, `--offset-mm`, GUI "Detect frames" |
| Pictures straddling two holder slots | ✅ scanned one slot at a time and stitched (the SA-21 cannot move the film past the end of a slot) |
| Cropping | manual: drag on the preview, or `--area`. Detected frames are scanned across the whole film width with 1.5 mm of film around the picture, so nothing is lost before editing |
| Autofocus, manual focus, auto-exposure, analog gain | ✅ (auto-exposure is metered inside the picture, so dense B&W negatives are not underexposed) |
| Colour negative, slide, B&W | ✅ negative inversion based on film density, with orange-mask removal |
| Digital ICE (IR dust removal) | ✅ own algorithm, independent of ICE: IR crosstalk correction, then inpainting |
| — (not in Nikon Scan) | ✅ **scratch and spot removal without IR**, which also works on silver B&W film (Digital ICE does not) |
| Digital ROC / GEM | ✅ equivalents: colour restoration, grain reduction |
| Digital DEE | replaced by **Shadows/Highlights**, in the manner of Photoshop's tool: Amount, Tone and Radius for each end, Color and Midtone contrast; edge-aware, so no halo around a dark subject against the sky; the Amounts first bring back what the rendering clips to white or crushes to black, when the raw scan holds it |
| Multi-sample scanning | ✅ hardware multi-sampling (LS-50/5000), or several passes registered and averaged (LS-40) |
| — (not in Nikon Scan) | ✅ **HDR scanning**: three exposures (−x, metered, +x EV), aligned, merged and fused so both the shadows and the highlights keep their detail; the three raw exposures are kept |
| — (not in Nikon Scan) | ✅ **dodge & burn** with a brush on the scanned image, like a raw developer's adjustment brush; on an HDR scan, burning a highlight uses the darker exposure and dodging a shadow the brighter one |
| Curves (levels + per-channel), Color Balance, LCH Editor, unsharp mask, rotate/flip, Analog Gain | ✅ |
| Remembered settings | ✅ GUI: `~/.config/opencoolscan/settings.json` |
| Output: TIFF 8/16-bit (optionally RGB + IR), PNG, JPEG | ✅ |

## Building

You need a recent stable Rust toolchain ([rustup](https://rustup.rs)). The GUI uses egui, so it
also needs the usual X11/Wayland development libraries.

```bash
git clone https://github.com/jeromeboivin/opencoolscan
cd opencoolscan
make
```

This builds the release binaries `target/release/opencoolscan` (the GUI) and
`target/release/ocs` (the command line).

### Installing

```bash
make install
```

As a normal user this installs into `~/.local` (binaries in `~/.local/bin`); with
`sudo make install`, into `/usr/local`. Either way OpenCoolScan gets a desktop entry and
its icon (all the standard sizes), so it appears in the application menu of GNOME, KDE and
other freedesktop desktops. `PREFIX=…` and `DESTDIR=…` work as usual, and
`make uninstall` (with the same `PREFIX`) removes it.

### USB access without root

```bash
target/release/ocs udev | sudo tee /etc/udev/rules.d/60-opencoolscan.rules
sudo udevadm control --reload && sudo udevadm trigger
```

Then unplug and replug the scanner, and check that it is found:

```bash
target/release/ocs info
```

## Using the GUI

```bash
target/release/opencoolscan
```

The interface follows **Nikon Scan 4**: a scan window with its control area, a tool palette
(Layout Tools, Information, Crop, Curves, Color Balance, Unsharp Mask, LCH Editor,
Digital ICE4 Advanced, Analog Gain, Scanner Extras, plus OpenCoolScan's own HDR / Dodge &
Burn), the Preferences dialog and image
windows, in a modern dark or light theme (View → Dark Theme).

1. Insert the film holder. The scan window opens with the scanner's name in its title bar.
2. Choose the film type (Positive, Neg (Color), Neg (Mono)) and the colour model.
3. With the strip holder, open the thumbnail drawer (the tab at the left of the preview) to
   pick frames; Ctrl+click or Shift+click selects several for a batch preview or scan.
   Each previewed frame keeps its own settings (palette, exposure, analog gain, Crop
   palette values): clicking its vignette brings them back into the palette. With several
   frames selected, a change in the palette goes to all of them, that control only (auto
   sync); **Edit → Copy Settings to Selected Frames** gives them all the settings of the
   frame shown. The crop marquee and HDR (step and fusion strength) stay each frame's
   own, but a new crop ratio reshapes the marquees of the selected frames around their
   centres. Settings loaded, imported or reset from the **Settings** menu go to the frame
   shown only. A previewed frame is scanned with the exposure and focus measured at its
   preview of the whole frame (a zoomed preview keeps them), so the scan matches it;
   frames never previewed are metered and focused when scanned. Changing the film type,
   auto exposure, exposure or analog gain of previewed frames (or moving them) previews
   them again in the background, the frame shown first, while you keep editing; Scan
   pressed meanwhile waits for these previews. **Scanner →
   Detect Frames on Strip** (or Scanner Extras) finds the pictures actually on the strip,
   even when they straddle holder slots.
4. **Preview**. Drag on the preview to crop; the zoom button previews the crop at a higher
   resolution. Set the output size and resolution in the Crop palette, and adjust Curves,
   Color Balance, LCH, Unsharp Mask, Digital ICE (dust), ROC/GEM/DEE and Analog Gain.
5. **Scan**. The image opens in its own window and is saved at once, named by **File →
   File Saving Options** (see *Raw scans and non-destructive edits* below).

### Raw scans and non-destructive edits

OpenCoolScan works like Lightroom: every scan is kept as a **raw scan** that is never
modified, and every edit is stored as settings re-applied live on top of it.

```
Roll12/scan007.tif              export (written at scan time, then by File → Export)
Roll12/raw/scan007.dng          the raw scan (HDR: also scan007_ev-1.5.dng, scan007_ev+1.5.dng)
Roll12/raw/scan007.xmp          the edits, saved automatically
```

* The raw scans are DNG files (linear 16-bit RGB, lossless JPEG XL, with the infrared
  channel), the edits an XMP sidecar: open formats, described in
  [docs/RAW_FORMAT.md](docs/RAW_FORMAT.md). The raw folder's name is set in Preferences.
* **File → Open** a DNG (any exposure of a bracket) or its `.xmp` to edit the scan again
  with all its settings; opening an export offers to open its raw scan.
* Edits are written to the sidecar a second after each change. **File → Export** (Ctrl+E)
  writes the export again; the window title says when it is out of date. **Export As…**
  writes another file or format.
* **Crop** in the image window's zoom bar crops and straightens the picture (the raw scan
  stays whole).
* **Edit → New Virtual Copy…** makes another version of the same raw scan (exported as
  `scan007-BW.tif` for a copy named "BW"); **New Snapshot…** remembers the settings, and
  **Restore Snapshot** brings them back. **File → File Info…** holds the title, caption,
  keywords, film stock, roll and frame number.
* When the files of a new scan already exist, OpenCoolScan asks once, before scanning:
  *Replace* (the old files go to the Trash) or *Keep Both* (next free names). **File →
  Rename Scan…** renames a scan's raw files, edits and exports together (don't rename
  them by hand); **File → Delete Scan…** moves them to the Trash.

### HDR scanning and dodge & burn

![HDR scan of a Ferris wheel, San Francisco: the split view compares the single exposure (left) with the three-exposure HDR fusion (right)](docs/screenshot-hdr.png)

* **Scanner Extras → HDR Scanning** (±1, ±1.5, ±2 or ±3 EV), a choice for the frame
  shown only (for the under- or overexposed ones): frames start without it, it never goes
  to other frames, an **HDR** badge marks the vignettes of the frames that have it, and one
  batch scan mixes HDR and single-exposure frames. The frame is scanned three
  times: the metered exposure (with autofocus and auto exposure), then darker and brighter
  with the focus and the exposure locked. The exposures are aligned (the scanner may land a
  pixel off), their real ratios are measured from the data, and they are merged into one
  low-noise, unclipped scan. It is rendered with exposure fusion: the metered rendering is
  kept wherever it is fine, and only where it clips or blocks up do the other exposures take
  over, blended in a Laplacian pyramid so that no seam shows. Previews and scans take three
  times as long. **Compare HDR off / on**, next to Processed / Natural, splits the preview:
  drag the divider to see the picture without HDR on the left and with it on the right.
* The three raw exposures are always kept (`…dng`, `…_ev-2.0.dng`, `…_ev+2.0.dng`).
  **File → Open** on any of them reopens the whole bracket with its edits.
* Click a scanned image window to edit it, then open the **HDR / Dodge & Burn** palette:
  *Fusion* sets how strongly shadows and highlights are recovered; **Paint** turns the
  image window into a canvas: left drag paints (Dodge lightens, Burn darkens, by the
  chosen number of stops, with the chosen size and feather), middle or right drag pans,
  `[` and `]` change the size, Ctrl+Z undoes a stroke, *Show painted areas* overlays the
  strokes. Strokes are kept with the image's settings and applied at full resolution when
  saving. Dodge & burn also works on single-exposure scans, without the extra range.
* **Shadows/Highlights** palette: *Highlights Amount* first brings back what the rendering
  clips to white (the densest parts of a negative, typically a sky) under a smooth
  shoulder, then darkens the bright areas locally; *Shadows Amount* does the same at the
  other end with what the black point crushes, when the scan holds it. *Clarity* (under
  Highlights, in "Show more options") shows cloud-sized detail in the bright tones and
  calms their grain. They work on any scan: HDR scanning only helps when the scanner
  itself clips or reaches its noise floor, which a normally exposed negative does not.
* **Compare** in the image window's zoom bar shows a before/after split: drag the divider
  across the picture. On an HDR scan, the "before" side can be *HDR off* (the metered
  exposure alone, as a normal scan would give), *No dodge & burn*, or both.

## Command-line examples

```bash
ocs list                       # find the scanner
ocs info                       # capabilities
ocs scan --film negative --dust normal -o neg.tif          # colour negative with IR cleaning
ocs scan --frames all --film bw-negative --unscratch 0.5 --despot -o roll-{n}.tif
ocs detect                     # how many pictures are on the strip, and where
ocs scan --auto-frames --dpi 2900 --film bw-negative --unscratch 0.5 --despot --rotate 270 -o pic-{n}.tif
ocs thumbs -o thumbs/          # all holder slots, plus a contact sheet
ocs eject
ocs unscratch old.tif -o clean.tif --spots --mask mask.png  # clean an existing scan
```

Every scan also keeps its raw scan (DNG) and its settings (XMP sidecar) in a `raw`
folder beside the output (`--raw-folder`); `--film-stock` and `--roll` are stored in the
sidecar. If the files already exist, the scan stops unless `--replace` or `--keep-both`
is given. `ocs develop Roll12/` renders every scan of a folder again from its raw scan
and settings (`--format jpeg`, `--all-copies` for virtual copies), and `ocs process
scan.dng` renders one with the settings given on the command line.
`--hdr 2` scans three exposures (−2, 0, +2 EV) and fuses them (`--hdr-fusion` sets the
strength); the three are kept as DNGs.
Run `ocs <command> --help` to see every option.

## Testing without the scanner

`ocs --sim …` (CLI) and `OCS_SIM=1 opencoolscan` (GUI) use a built-in simulated LS-40. It checks
every command byte-for-byte, and emulates the SA-21 slot limits. With
`OCS_SIM_EXPOSED=2 OCS_SIM_SHIFT=2000`, it simulates a short strip whose pictures straddle the
holder slots, like a real roll.

`OCS_SIM_PICTURES=a.tif,b.tif,…` puts real pictures (grey TIFF/PNG/JPEG, positive) on the simulated strip instead of the synthetic ones.

`OCS_GUI_SCRIPT="detect,frame=2,preview,scan,quit"` drives the GUI automatically, for headless
tests under Xvfb. Each step waits for the scanner, but a step written `&step` runs at once
(e.g. `&gain=0.5` while previews run).

```bash
cargo test --release
```

## Project layout

* `crates/ocs-core`: USB transport, SCSI-over-USB protocol, scanner driver, simulator, image
  processing pipeline
* `crates/ocs-cli`: `ocs`
* `crates/ocs-gui`: `opencoolscan` (egui)
* `docs/PROTOCOL.md`: the scanner protocol

## Legal

OpenCoolScan is an independent project. It is not affiliated with or endorsed by Nikon.
"Nikon", "Coolscan" and "Nikon Scan" are trademarks of Nikon Corporation. "Digital ICE", "ROC",
"GEM" and "DEE" are trademarks of their owners. The image-processing features here are
independent implementations.

Licensed under the GNU General Public License v2.0 or later (see [LICENSE](LICENSE)), the same
as the SANE coolscan backends it learned from.
