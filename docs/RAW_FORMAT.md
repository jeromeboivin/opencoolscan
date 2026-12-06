# Raw scans and non-destructive edits: file format

Status: **implemented** (December 2026). This page is the reference
for the implementation and for anyone who wants to read OpenCoolScan files without
OpenCoolScan.

## Principles

OpenCoolScan works like Adobe Lightroom:

* The **document** is the raw scan plus a set of edit settings. TIFF, PNG and JPEG files
  are **exports**: they can always be made again from the document.
* The raw scan is written **once**, at scan time, and never modified afterwards.
* Every edit is stored as settings in an **XMP sidecar** next to the raw, written
  automatically, and re-applied live on top of the raw each time the scan is opened.
* All formats are open standards: **DNG** (Adobe Digital Negative, an ISO 12234-4 based
  TIFF/EP profile) for the pixels, **XMP** (ISO 16684-1) for the settings and metadata.
* Every scan is saved the moment it is made. There is no "unsaved scan" and no raw cache.

## Files on disk

One frame, scanned as an HDR bracket, exported to `Roll12/`:

```
Roll12/photo07.tif                  export (written at scan time, then on File > Export)
Roll12/photo07-BW.tif               export of the virtual copy named "BW"
Roll12/raw/photo07.dng              metered exposure (EV 0)
Roll12/raw/photo07_ev-1.5.dng       darker exposure of the bracket
Roll12/raw/photo07_ev+1.5.dng       lighter exposure of the bracket
Roll12/raw/photo07.xmp              edit settings and metadata (sidecar)
```

* **Raw folder**: a sub-folder of the export folder, named in Preferences (default
  `raw`). All paths stored in the files are relative, so a roll folder can be moved or
  copied as a whole.
* **Stem**: the name given by File Saving Options (`photo07`). The metered exposure is
  `<stem>.dng`; other exposures are `<stem>_ev<sign><EV with one decimal>.dng`
  (`_ev-1.5`, `_ev+1.5`). A single-exposure scan is just `<stem>.dng`.
* **Sidecar**: `<stem>.xmp`, one per frame, shared by all exposures of the bracket and by
  all virtual copies.
* **Exports**: `<stem>.<ext>` for the main edit, `<stem>-<copy name>.<ext>` for a
  virtual copy (`<stem>-copy2.<ext>` when the copy has no name). Characters not allowed in
  file names are replaced by `_`.

### Name clashes

Before a scan or a batch starts, OpenCoolScan computes every file it is going to write
(exports, DNGs, sidecar) for all frames. If any of them already exists it asks **once**,
before scanning:

* **Replace**: the old files of each clashing frame (its DNGs, sidecar and the exports
  the sidecar lists) are moved to the Trash, then the new ones are written.
* **Keep both**: the clashing frames get the next free stem (`photo07-2`, `photo07-3`…),
  checked across all the files of the frame.
* **Cancel**.

Nothing is asked while the scanner runs, so a batch can run unattended.

### Renaming a scan

**Rename Scan** renames a scan's files together: its DNGs (`holiday.dng`,
`holiday_ev-1.5.dng`…), its sidecar, and the exports named after it (`scan001.tif` →
`holiday.tif`, `scan001-BW.jpg` → `holiday-BW.jpg`; an export given another name keeps
it). The sidecar's `ocs:Exposures` and `ocs:Exports` are updated; the DNGs are renamed
but not rewritten (their `OriginalRawFileName` keeps the name they were scanned with).
Nothing is renamed if a file of the new name exists, and a failure half-way puts the
files back. Exports keep their link: their `ocs:Source` still names the old sidecar, and
the sidecar is then found by its document ID (see *Opening files*).

Renaming by hand is not safe: the sidecar lists its DNGs by file name, and a DNG finds
its sidecar by its stem.

### Deleting a scan

**Delete Scan** moves the frame's DNGs, its sidecar and the exports its sidecar lists to
the desktop Trash (freedesktop.org Trash specification), so they can be recovered.

### Writing files safely

Every file is written to a temporary name in the same folder, flushed, then renamed over
the target, so a crash never leaves a half-written DNG or sidecar.

## The raw DNG

One DNG per exposure. Each one is a valid, standalone DNG that Lightroom, Camera Raw,
darktable, RawTherapee and other DNG readers can open (see *Reader support* below).

### What the pixels are

The scanner's own data, with nothing done to it except what cannot be redone later:

* **Linear**: the scanner's gamma table is the identity and **hardware negative
  inversion is never used** when scanning. Negatives are stored as negatives (an orange
  colour negative stays orange); inversion is an edit setting.
* 12 or 14 significant bits per sample, scaled to 16 bits by bit replication
  (`v << s | v >> (bits - s)`, as OpenCoolScan already does when reading the scanner).
* Host multi-pass scans are stored after averaging (the averaged image is the raw).
* Final scans always include the infrared channel, so dust removal can be turned on
  later.
* No dust removal, no cropping, no rotation, no colour correction.

### Structure

| IFD | NewSubFileType | Content |
|---|---|---|
| IFD0 | `1` (reduced resolution) | Thumbnail, at most 256 px on the long side, 8-bit RGB, uncompressed. Carries the DNG-wide tags and the embedded XMP. |
| SubIFD 1 | `0` (main image) | The raw scan: LinearRaw, 3 × 16-bit samples, JPEG XL lossless. |
| SubIFD 2 | `0x10004` (semantic mask) | The infrared channel, when it was scanned (see below). |
| SubIFD 3 | `1` (reduced resolution) | Preview, at most 1024 px on the long side, baseline JPEG, sRGB (`PreviewColorSpace` 2). |

The thumbnail and preview show the picture rendered with the settings in use **at scan
time**. They are never updated (the DNG is never rewritten); they exist so that file
managers and other programs show something sensible.

### IFD0 tags

| Tag | Value |
|---|---|
| DNGVersion | `1.7.0.0` |
| DNGBackwardVersion | `1.7.0.0` (JPEG XL needs a DNG 1.7 reader) |
| Make / Model | `Nikon` / the scanner's product name read from INQUIRY, e.g. `LS-40 ED` |
| UniqueCameraModel | `Nikon <model>`, e.g. `Nikon LS-40 ED` |
| CameraSerialNumber | the scanner's serial number, when INQUIRY reports one |
| Software | `OpenCoolScan <version>` |
| DateTime | time of the scan |
| Orientation | `1` (rotation and flip are edit settings) |
| ColorMatrix1 | the XYZ (D65) → linear sRGB matrix, i.e. the inverse of the sRGB primaries matrix |
| CalibrationIlluminant1 | `21` (D65) |
| AsShotNeutral | `1 1 1` (no white balance: the film base keeps its colour) |
| BaselineExposure | `0` |
| ProfileName | `OpenCoolScan linear sRGB` |
| ProfileEmbedPolicy | `3` (no restrictions) |
| RawDataUniqueID | 16 random bytes, different for every DNG |
| OriginalRawFileName | the DNG's file name when it was written |
| XMP (tag 700) | scan metadata, see *Embedded XMP* |

The colour tags only say "these numbers are linear sRGB". They are not a measured
profile of the scanner: there is no colour calibration of the Coolscan yet.

### Main image (SubIFD 1)

| Tag | Value |
|---|---|
| PhotometricInterpretation | `34892` (LinearRaw) |
| SamplesPerPixel / BitsPerSample | `3` / `16 16 16` |
| PlanarConfiguration | `1` (interleaved) |
| Compression | `52546` (JPEG XL), lossless (modular mode) |
| Tiles | 512 × 512 |
| BlackLevel / WhiteLevel | `0 0 0` / `65535 65535 65535` (one per sample) |
| X/YResolution, ResolutionUnit | the scan resolution in dpi |
| DefaultScale | `1 1` |
| DefaultCropOrigin / DefaultCropSize | `0 0` / full image (the user's crop is an edit setting) |

### Infrared channel (SubIFD 2)

Each exposure stores the infrared channel scanned with it, as a DNG 1.6 **semantic mask**:

| Tag | Value |
|---|---|
| NewSubFileType | `0x10004` (65540, semantic mask) |
| PhotometricInterpretation | `52527` (semantic mask) |
| SamplesPerPixel / BitsPerSample | `1` / `16` |
| Compression | `52546` (JPEG XL), lossless |
| SemanticName | `OpenCoolScan.Infrared` |
| Size | same as the main image, pixel for pixel |

Semantic masks are meant to hold weights between 0 and 1; here the values are the
scanner's infrared transmission (65535 = clear film), scaled like the visible channels.
Programs that do not know the name `OpenCoolScan.Infrared` ignore the mask.

### Embedded XMP (scan metadata)

IFD0's XMP packet describes how the exposure was scanned. It is written once with the
DNG and never changed; everything that can change lives in the sidecar.

```xml
<rdf:Description rdf:about=""
    xmlns:ocs="https://github.com/jeromeboivin/opencoolscan/ns/1.0/"
    xmlns:xmpMM="http://ns.adobe.com/xap/1.0/mm/"
    xmpMM:DocumentID="xmp.did:6f1c…"
    ocs:FormatVersion="1"
    ocs:BracketID="9b2e…"
    ocs:EV="-1.5">
  <ocs:Scan rdf:parseType="Resource">
    <ocs:Scanner>LS-40 ED</ocs:Scanner>
    <ocs:Firmware>1.20</ocs:Firmware>
    <ocs:Adapter>SA-21</ocs:Adapter>
    <ocs:Frame>7</ocs:Frame>
    <ocs:FrameOffsetMm>0.0</ocs:FrameOffsetMm>
    <ocs:AreaMm>0.0 0.0 25.1 37.9</ocs:AreaMm>      <!-- left top width height, or absent = whole frame -->
    <ocs:Dpi>2900</ocs:Dpi>
    <ocs:Bits>14</ocs:Bits>
    <ocs:HardwareSamples>1</ocs:HardwareSamples>
    <ocs:Passes>1</ocs:Passes>
    <ocs:Infrared>True</ocs:Infrared>
    <ocs:AutoExposure>Smart</ocs:AutoExposure>      <!-- Off | On | WhiteBalance | Smart -->
    <ocs:Exposure>1.0 1.0 1.0 1.0</ocs:Exposure>    <!-- multiplier r g b, as actually used -->
    <ocs:AnalogGain>1.0 1.0 1.0</ocs:AnalogGain>
    <ocs:Focus>AutoCentre</ocs:Focus>               <!-- Keep | AutoCentre | AutoAt | Manual -->
    <ocs:FocusPosition>161</ocs:FocusPosition>
  </ocs:Scan>
</rdf:Description>
```

`BracketID` is the same random ID in every DNG of one bracket; it is how the exposures
of a bracket find each other.

## The XMP sidecar

A standard XMP file (`<?xpacket?>` wrapper, `x:xmpmeta`, one `rdf:Description`). It holds:

* the list of exposures that make the document,
* the current edit (`ocs:Develop`), its named snapshots, and its virtual copies,
* descriptive metadata,
* the exports made from it.

### Namespace

| Prefix | URI |
|---|---|
| `ocs` | `https://github.com/jeromeboivin/opencoolscan/ns/1.0/` |

Standard namespaces used as well: `dc` (title, caption, keywords), `xmp` (dates, creator
tool), `xmpMM` (document IDs).

### Top level

| Property | Type | Meaning |
|---|---|---|
| `ocs:FormatVersion` | integer | Version of this file layout. `1` for this document. |
| `ocs:ProcessVersion` | integer | Version of the image pipeline the settings were made with (see *Versioning*). |
| `xmpMM:DocumentID` | text | Random ID of the document; exports point to it. |
| `xmp:CreatorTool`, `xmp:CreateDate`, `xmp:ModifyDate` | | as usual |
| `ocs:Exposures` | Seq of struct | The DNGs, darkest first (below). |
| `ocs:Develop` | struct | The current edit of the main version. |
| `ocs:Snapshots` | Seq of struct | Named snapshots of the main version. |
| `ocs:VirtualCopies` | Seq of struct | Other versions of the same raw. |
| `ocs:Exports` | Seq of struct | Files exported from this document. |
| descriptive metadata | | see below |

### Exposures

```xml
<ocs:Exposures><rdf:Seq>
  <rdf:li rdf:parseType="Resource">
    <ocs:File>photo07_ev-1.5.dng</ocs:File>        <!-- relative to the sidecar -->
    <ocs:RawDataUniqueID>4f0a…</ocs:RawDataUniqueID> <!-- hex, must match the DNG -->
    <ocs:EV>-1.5</ocs:EV>
  </rdf:li>
  …
</rdf:Seq></ocs:Exposures>
```

The measured exposure ratios and alignment shifts are recomputed when the scan is
opened; they are not stored.

### Develop settings

`ocs:Develop` is a struct. **A writer always writes every property**, even when it has
its default value, so that a file renders the same even if a later version changes the
defaults. A reader uses the default for a missing property and ignores properties it does
not know.

Numbers are written in decimal with `.` as the separator, using the shortest text that
reads back to the same `f32`. Lists of numbers are space-separated.

| Property | Type | Default | Meaning (field of `ProcessSettings` / GUI) |
|---|---|---|---|
| `ocs:FilmKind` | `Positive` \| `ColorNegative` \| `BwNegative` | `Positive` | Film Type menu |
| `ocs:Grayscale` | boolean | `False` | render in grayscale |
| `ocs:FilmBase` | 3 reals, or absent | absent = measured | `film_base` |
| `ocs:AutoLevels` | real | `0.0005` | `auto_levels` |
| `ocs:NegativeClip` | real | `0.005` | `negative_clip` |
| `ocs:NegativeWhiteClip` | real | `0.015` | `negative_white_clip` |
| `ocs:EnableIce` | boolean | `False` | Digital ICE switch |
| `ocs:Dust` | `Off` \| `Fine` \| `Normal` \| `Strong` | `Off` | `dust` |
| `ocs:DustOnBw` | boolean | `False` | `dust_on_bw` |
| `ocs:Unscratch` | real 0..1 | `0` | `unscratch` |
| `ocs:ScratchPolarity` | `Bright` \| `Dark` \| `Both` | `Both` | `scratch_polarity` |
| `ocs:Despot` | boolean | `False` | `despot` |
| `ocs:EnablePostProcessing` | boolean | `False` | ROC / GEM switch |
| `ocs:RestoreColors` | real 0..1 | `0` | `restore_colors` |
| `ocs:Grain` | real 0..1 | `0` | `grain` |
| `ocs:EnableShadowsHighlights` | boolean | `True` | Shadows/Highlights switch |
| `ocs:ShadowsAmount`, `ocs:HighlightsAmount` | real 0..1 | `0` | `shadows_highlights.{shadows,highlights}.amount` (0 = off): what the rendering crushes below black / clips beyond white brought back, then the local lift / darkening |
| `ocs:ShadowsTone`, `ocs:HighlightsTone` | real 0..1 | `0.5` | tonal width of each |
| `ocs:ShadowsRadius`, `ocs:HighlightsRadius` | real, pixels | `150` | neighbourhood of each, in pixels of the scan the document holds (the final scan, at its own resolution) |
| `ocs:ShadowsHighlightsColor` | real −1..1 | `0.2` | `shadows_highlights.color`: saturation of the adjusted areas |
| `ocs:MidtoneContrast` | real −1..1 | `0` | `shadows_highlights.midtone_contrast` |
| `ocs:HighlightClarity` | real 0..1 | `0` | `shadows_highlights.highlight_clarity`: local contrast of the bright tones, grain calmed |
| `ocs:EnableColorBalance` | boolean | `True` | Colour Balance switch |
| `ocs:Brightness`, `ocs:Contrast` | real | `0` | |
| `ocs:ColorBalance` | 3 reals −1..1 | `0 0 0` | `color_balance` |
| `ocs:Gamma` | real | `1` | `gamma` |
| `ocs:Saturation` | real | `1` | `saturation` |
| `ocs:EnableCurves` | boolean | `True` | Curves switch |
| `ocs:Curve` | curve | identity | master curve |
| `ocs:CurveRed`, `ocs:CurveGreen`, `ocs:CurveBlue` | curve | identity | `channel_curves` |
| `ocs:EnableLch` | boolean | `True` | LCH Editor switch |
| `ocs:LchLightness`, `ocs:LchChroma`, `ocs:LchHue` | curve | identity | `lch` |
| `ocs:EnableUnsharpMask` | boolean | `True` | Unsharp Mask switch |
| `ocs:Sharpen`, `ocs:SharpenRadius`, `ocs:SharpenThreshold` | real | `0`, `1`, `0.01` | |
| `ocs:EnableLocal` | boolean | `True` | HDR / Dodge & Burn switch |
| `ocs:HdrFusion` | real 0..1 | `1` | `hdr_fusion` |
| `ocs:Strokes` | Seq of stroke | empty | dodge & burn (below) |
| `ocs:Straighten` | real, degrees | `0` | new: straighten angle, clockwise |
| `ocs:Crop` | 4 reals, or absent | absent = no crop | new: crop (below) |
| `ocs:Rotate` | integer 0..3 | `0` | quarter turns clockwise |
| `ocs:Flip` | boolean | `False` | horizontal flip |

The `Enable…` switches are stored apart from the values, as in Lightroom: turning a
palette off keeps its settings.

**Curve**: a struct with the control points and the levels of the Curves palette:

```xml
<ocs:Curve rdf:parseType="Resource">
  <ocs:Points>0,0 0.25,0.21 0.75,0.8 1,1</ocs:Points>   <!-- x,y pairs, 0..1 -->
  <ocs:Levels>0 1 1 0 1</ocs:Levels>  <!-- input black, input white, gamma, output black, output white -->
</ocs:Curve>
```

**Stroke** (dodge & burn):

```xml
<rdf:li rdf:parseType="Resource">
  <ocs:EV>0.5</ocs:EV>            <!-- > 0 dodge, < 0 burn, in stops -->
  <ocs:Radius>0.05</ocs:Radius>   <!-- fraction of the image's longer side -->
  <ocs:Feather>0.6</ocs:Feather>  <!-- fraction of the radius -->
  <ocs:Points>0.41203 0.33018 0.41377 0.33102 …</ocs:Points>  <!-- x y x y …, 0..1 -->
</rdf:li>
```

**Geometry**: brush points are in the coordinates of the raw scan (before straightening,
crop, rotation and flip), so changing the crop never moves a stroke. The pipeline applies
straightening (about the centre of the scan), then the crop, then rotation and flip.
`ocs:Crop` is `left top right bottom`, as fractions 0..1 of the straightened scan.

### Snapshots and virtual copies

```xml
<ocs:Snapshots><rdf:Seq>
  <rdf:li rdf:parseType="Resource">
    <ocs:Name>Before curves</ocs:Name>
    <ocs:Date>2026-12-04T10:12:00+01:00</ocs:Date>
    <ocs:Develop rdf:parseType="Resource">…all properties…</ocs:Develop>
  </rdf:li>
</rdf:Seq></ocs:Snapshots>

<ocs:VirtualCopies><rdf:Seq>
  <rdf:li rdf:parseType="Resource">
    <ocs:Name>BW</ocs:Name>
    <ocs:Develop rdf:parseType="Resource">…</ocs:Develop>
    <ocs:Snapshots>…</ocs:Snapshots>
  </rdf:li>
</rdf:Seq></ocs:VirtualCopies>
```

A virtual copy shares the exposures and the descriptive metadata of the document. Undo
history is kept in memory only, for the session.

### Descriptive metadata

| Property | Meaning |
|---|---|
| `dc:title` (Alt, `x-default`) | title |
| `dc:description` (Alt, `x-default`) | caption |
| `dc:subject` (Bag) | keywords |
| `ocs:FilmStock` | film stock, e.g. `Kodak Portra 400` |
| `ocs:Roll` | roll name or number |
| `ocs:FrameNumber` | frame number on the roll (what's printed on the film, not the scanner frame) |

Film stock and roll are entered once for the next scans (File Saving Options), and can be
edited per picture afterwards (File > File Info), with the frame number.

### Exports

```xml
<ocs:Exports><rdf:Seq>
  <rdf:li rdf:parseType="Resource">
    <ocs:Copy></ocs:Copy>               <!-- virtual copy name, empty = main version -->
    <ocs:Path>../photo07.tif</ocs:Path> <!-- relative to the sidecar -->
    <ocs:Format>Tiff16</ocs:Format>     <!-- Tiff16 | Tiff8 | Png16 | Png8 | Jpeg -->
    <ocs:JpegQuality>95</ocs:JpegQuality>
    <ocs:KeepIr>False</ocs:KeepIr>
    <ocs:Date>2026-12-04T10:15:00+01:00</ocs:Date>
    <ocs:DevelopDigest>a41c09…</ocs:DevelopDigest>
  </rdf:li>
</rdf:Seq></ocs:Exports>
```

`DevelopDigest` is a digest of the `ocs:Develop` the export was made with. When it
differs from the digest of the current settings, the window shows that the export is
out of date. Exports are only rewritten by **File > Export**, which reuses the last
path, format and options of that version.

### Writing the sidecar

* Written automatically about one second after the last change, and when a window closes.
* Properties and namespaces that OpenCoolScan does not know (written by digiKam,
  exiftool, another tool or a newer OpenCoolScan) are kept as they are. A property
  unknown to it *inside* `ocs:Develop` is not kept when an older version rewrites the
  file.

## Exports

An exported TIFF, PNG or JPEG is a normal image. Its embedded XMP (TIFF tag 700, JPEG
APP1, PNG `iTXt`) points back to the document:

| Property | Meaning |
|---|---|
| `xmpMM:DerivedFrom` / `stRef:documentID` | the sidecar's `xmpMM:DocumentID` |
| `ocs:Source` | path of the sidecar relative to the export, e.g. `raw/photo07.xmp` |
| `ocs:Copy` | virtual copy name, empty for the main version |
| `ocs:Develop` | a copy of the settings it was rendered with |
| `dc:title`, `dc:description`, `dc:subject` | copied from the sidecar |

The embedded `ocs:Develop` lets a lost export be traced back to the edit that made it
even if the sidecar has changed since.

## Opening files

**File > Open** accepts:

* **A DNG** (any exposure of a bracket): the sidecar is `<stem>.xmp` beside it, where
  `<stem>` is the file name without `_ev…`. The exposures are the ones the sidecar lists,
  checked against their `RawDataUniqueID`. If the sidecar is missing, a new one is
  created with the current default settings, and the bracket is gathered from the DNGs
  in the folder with the same `BracketID`.
* **A sidecar** (`.xmp`): as above.
* **An export** linked to a document: OpenCoolScan offers to open the document instead
  (or the export as a plain image). The sidecar is the one `ocs:Source` names when its
  document ID matches; otherwise (the scan was renamed, or its files moved by hand) the
  sidecar with that document ID is looked for in the folder `ocs:Source` points into,
  the export's folder and the export folder's sub-folders.
* **Any other image**: opened as a plain image, as today.

If an exposure of a bracket is missing, the document opens with the others and a warning;
HDR rendering uses what is left.

The old raw files (`*-raw.tif` with infrared stored as alpha, and `*-raw-ev±x.tif`) are
no longer supported.

## Command line

`ocs-cli` scans to the same layout. A new `develop` command renders exports from
documents without the GUI:

```
ocs-cli develop Roll12/raw/photo07.xmp            # re-export with its last export options
ocs-cli develop Roll12/ --format jpeg --all-copies
```

## Versioning

* **`ocs:FormatVersion`** changes only when the file layout changes in a way an older
  reader would misread. New properties do not change it: readers ignore what they do not
  know, and a property never changes meaning (a new one is added instead).
* **`ocs:ProcessVersion`** changes when the pipeline renders the same settings
  differently (like Lightroom's process versions). A document keeps the version it was
  made with; moving it to the current version is an explicit user action, because the
  picture changes.

## Reader support

Checked: exiftool reads every IFD and tag of the DNG (main image as Linear Raw / JPEG XL,
the infrared semantic mask with its name, the preview), the sidecar and the links of the
exports. On a real LS-40 colour negative scan, JPEG XL lossless makes the main image 67 %
of its uncompressed size (65 MB → 44 MB), written and read in about 0.3 s each.

Still to check:

* JPEG XL compression in DNG is part of DNG 1.7 (2023). Lightroom and Camera Raw read it.
  Check darktable/rawspeed, RawTherapee and digiKam (LibRaw) before relying on them; the
  fallback is lossless JPEG (compression 7), which every DNG reader supports, with the
  backward version lowered to 1.6.
* Check that Lightroom and darktable open a DNG with the infrared semantic mask present,
  and that Adobe's `dng_validate` accepts the file without errors.
* `NewRawImageDigest` is not written yet: a wrong digest would make `dng_validate` fail,
  so it waits until it can be checked against Adobe's SDK.

## Out of scope

No catalog or library view, no persistent edit history, no ratings or colour labels, no
shooting date, camera or lens fields, no translation of the settings to Lightroom's
`crs:` namespace, and no measured colour profile of the scanner.
