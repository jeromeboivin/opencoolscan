# OpenCoolScan

An open-source replacement for **Nikon Scan** on Linux, written in Rust, for the
**Nikon Coolscan IV ED (LS-40)** film scanner.

* Pure-Rust USB driver ([nusb](https://crates.io/crates/nusb)): no libusb, no SANE, no Windows VM.
* A graphical app (`opencoolscan`) and a command-line tool (`ocs`).
* Colour negatives, slides and B&W film, with IR dust removal, scratch removal, frame detection
  and batch scanning of a whole strip.

SANE `coolscan2`/`coolscan3` backends. It is documented in [docs/PROTOCOL.md](docs/PROTOCOL.md).

> **Status: first version.** It has been tested on one real LS-40 (firmware 1.20) with the
> SA-21 strip holder and B&W negatives. Colour film and the IR dust removal have been tested
> only against the built-in simulator. The LS-50 and LS-5000 use the same protocol and may work,
> but they are untested. Reports are welcome.

## Features

| Nikon Scan feature | OpenCoolScan |
|---|---|
| Scanning at 8/12 bits and 90–2900 dpi, with frame selection | ✅ tested on a real LS-40 |
| Batch scanning of frames from the strip holder (SA-21), thumbnails | ✅ "Multi-view" |
| Detecting the pictures actually on the strip, frame position adjustment | ✅ `ocs detect`, `--auto-frames`, `--offset-mm`, GUI "Detect frames" |
| Pictures straddling two holder slots | ✅ scanned one slot at a time and stitched (the SA-21 cannot move the film past the end of a slot) |
| Cropping | manual: drag on the preview, or `--area`. Detected frames are scanned across the whole film width with 1.5 mm of film around the picture, so nothing is lost before editing |
| Autofocus, manual focus, auto-exposure, analog gain | ✅ (auto-exposure is metered inside the picture, so dense B&W negatives are not underexposed) |
| Colour negative, slide, B&W | ✅ negative inversion based on film density, with orange-mask removal |
| Digital ICE (IR dust removal) | ✅ own algorithm, independent of ICE: IR crosstalk correction, then inpainting |
| — (not in Nikon Scan) | ✅ **scratch and spot removal without IR**, which also works on silver B&W film (Digital ICE does not) |
| Digital ROC / GEM / DEE | ✅ equivalents: colour restoration, grain reduction, shadow/highlight adjustment |
| Multi-sample scanning | ✅ hardware multi-sampling (LS-50/5000), or several passes registered and averaged (LS-40) |
| Curve editor, brightness/contrast/gamma, saturation, unsharp mask, rotate/flip | ✅ |
| Remembered settings | ✅ GUI: `~/.config/opencoolscan/settings.json` |
| Output: TIFF 8/16-bit (optionally RGB + IR), PNG, JPEG | ✅ |

## Building

You need a recent stable Rust toolchain ([rustup](https://rustup.rs)). The GUI uses egui, so it
also needs the usual X11/Wayland development libraries.

```bash
git clone https://github.com/jeromeboivin/opencoolscan
cd opencoolscan
cargo build --release
```

This builds `target/release/opencoolscan` (the GUI) and `target/release/ocs` (the command line).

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

1. Insert the film holder. The scanner model and firmware appear at the top of the window.
2. Choose the film type: colour negative, slide, B&W negative or B&W positive.
3. **Detect frames** finds the pictures on the strip and where each one sits. Or pick a holder
   slot, and adjust the film position with the offset slider.
4. **Preview** the frame. To crop, drag a rectangle on the preview. Adjust the curves,
   histogram, cleaning and enhancement options.
5. **Scan** the selected frames to the output folder. Multi-view shows thumbnails of the whole
   strip.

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

`--save-raw` keeps the unprocessed RGBI scan, so it can be processed again later with
`ocs process` (different film settings, cleaning or curves) without rescanning.
Run `ocs <command> --help` to see every option.

## Testing without the scanner

`ocs --sim …` (CLI) and `OCS_SIM=1 opencoolscan` (GUI) use a built-in simulated LS-40. It checks
every command byte-for-byte, and emulates the SA-21 slot limits. With
`OCS_SIM_EXPOSED=2 OCS_SIM_SHIFT=2000`, it simulates a short strip whose pictures straddle the
holder slots, like a real roll.

`OCS_GUI_SCRIPT="detect,frame=2,preview,scan,quit"` drives the GUI automatically, for headless
tests under Xvfb.

```bash
cargo test --release
```

## Project layout

* `crates/ocs-core`: USB transport, SCSI-over-USB protocol, scanner driver, simulator, image
  processing pipeline
* `crates/ocs-cli`: `ocs`
* `crates/ocs-gui`: `opencoolscan` (egui)
  repository.

## Legal

OpenCoolScan is an independent project. It is not affiliated with or endorsed by Nikon.
"Nikon", "Coolscan" and "Nikon Scan" are trademarks of Nikon Corporation. "Digital ICE", "ROC",
"GEM" and "DEE" are trademarks of their owners. The image-processing features here are
independent implementations.

Licensed under the GNU General Public License v2.0 or later (see [LICENSE](LICENSE)), the same
as the SANE coolscan backends it learned from.
