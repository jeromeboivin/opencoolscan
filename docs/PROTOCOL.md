# Nikon Coolscan USB protocol (LS-40 / LS-50 / LS-5000)

Based on the SANE `coolscan2` / `coolscan3` backends and on observation of the scanner's USB
traffic.

## USB ids

| PID    | Model                          |
|--------|--------------------------------|
| 0x4000 | LS-40 ED (Coolscan IV ED)      |
| 0x4001 | LS-50 ED (Coolscan V ED)       |
| 0x4002 | LS-5000 ED                     |

Vendor 0x04B0 (Nikon). One interface, one bulk-out and one bulk-in endpoint (USB 1.1 full speed on the LS-40).

## Real LS-40 values (firmware 1.20)

Max 2900 dpi (min 90, any 2900/n), 12 bits per sample, scan area 2870 × 4332 px
(25.1 × 37.9 mm), focus range 0–323. Page C1 is 0x55 bytes. `frames` = 0 with no adapter inserted.

## Command framing

1. host → CDB (6 bytes for opcodes 00 12 15 16 17 1A 1B 1C 1D C0 C1; 10 bytes for 24 25 28 2A E0 E1)
2. host → `D0` (phase query), device → 1 byte: `00` no command, `01` status, `02` data-out, `03` data-in
3. data phase, if any
4. device → 8 status bytes: `[1] & 0x0F` sense key, `[2]` ASC, `[3]` ASCQ

**Status framing (verified on a real LS-40, firmware 1.20)**: the 8 status bytes are read
directly after the data phase, as the SANE backends do. Nikon's own driver writes an extra
`06` byte first; that variant can still be forced with `OCS_STATUS_MODE=nikon`.

**Desynchronisation**: sending more data-out bytes than the CDB declares leaves the extra bytes in
the scanner's command parser; the next session then hangs (bulk-OUT NAKed). A USB port reset does
not clear it. OpenCoolScan drains the IN pipe at open and, if the scanner still does not answer,
resynchronises by issuing `D0` phase queries padded with zero bytes until a phase byte comes back.

Status interpretation: key 0 ready; 2/04 busy; 2/3A no film holder; 9/80/06–07 re-issue command.

## Commands

| CDB | Purpose |
|-----|---------|
| `00 00 00 00 00 00` | TEST UNIT READY (poll until ready) |
| `12 00 00 00 24 00` | INQUIRY (vendor at 8, product at 16 e.g. `LS-40 ED`, firmware at 32) |
| `12 01 C1 00 nn 00` | VPD page C1 = capabilities (ask with nn=4 first; length = byte 3 + 4) |
| `15 10 00 00 14 00` + 20 bytes | MODE SELECT: `00 00 00 00 00 08 00 00 00 00 00 00 00 01 03 06 00 00 <maxres BE16> 00 00` |
| `16 …` / `17 …` | RESERVE / RELEASE UNIT |
| `24 00 00 00 00 00 00 00 3A 80` + 58 bytes | SET WINDOW, one per colour (1 R, 2 G, 3 B, 9 IR). Control byte 0x80 on LS-40/50/4000/5000 |
| `25 01 00 00 00 cc 00 00 3A 00` | GET WINDOW (exposure of colour cc at bytes 0x36..0x39, 10 ns units) |
| `2A 00 03 00 cc 01 <len BE24> 00` + LUT | SEND gamma LUT (BE16 entries, 2^max_bits of them) |
| `2A 00 88 00 00 03 …` | SEND frame table (strip adapter) |
| `1B 00 00 00 nn 00` + colour list | SCAN (`01 02 03` or `01 02 03 09` with infrared) |
| `28 00 00 00 00 00 <len BE24> 00` | READ image data |
| `E0 00 ss 00 00 00 00 00 ll 00` + ll bytes, then `C1 00 00 00 00 00` | Vendor operation + execute |
| `E1 00 C1 00 00 00 00 00 0D 00` | Read focus position (BE32 at bytes 1..4) |

Vendor sub-operations (`ss`, as used by the vendor driver): `A0` autofocus at x,y (9 bytes: `00 x32 y32`),
`C1` set focus (9 bytes: `00 pos32 00 00 00 00`), `D0` eject, `D1` load/feed (13 zero bytes);
also present but not used yet: `81 90 91 A1 B0–B4 C0 D2 D3 D5 D6`.

### Page C1 layout

| Offset | Field |
|--------|-------|
| 0x12/0x14/0x16 | x resolution: default / max / min (BE16) |
| 0x24 | scan area width in max-res pixels (BE32) |
| 0x28/0x2A/0x2C | y resolution: default / max / min |
| 0x3A | scan area height (BE32) |
| 0x4B | number of frames in the holder (strip adapter: 6) |
| 0x4C/0x4E | focus min / max |
| 0x52 | max bits per sample |

Frame pitch = max_y_res × 1.5 + 1 pixels (1.5 inch). Window offsets are in max-resolution pixels;
frame *n* starts at y = (n−1) × pitch.

### Window descriptor (after the 8-byte header `00 00 00 00 00 00 00 32`)

`color, 0, xres16, yres16, x32, y32, width32, height32, 0,0,0, 05, bits, 13×00,
(samples−1)<<4, 0x80|positive, scan type (01 normal, 20 AE, 40 AE+WB), samples==1 ? 02 : 10, 02, FF, exposure32`

### Image data

Line interleaved: for each line, each colour plane in turn, `width` samples (BE16 when bits > 8,
right-aligned). 8-bit lines with odd width carry one pad byte per colour plane. With hardware
multi-sampling (LS-50/5000) each line repeats `samples` times.


## Strip adapter positioning (verified on LS-40 + SA-21)

* The fine position ("film offset", coolscan3's *subframe*) is added to every frame-table
  entry (`2A 00 88`) and to the window Y, as coolscan3 does.
* **Slot travel limit.** Whatever the frame table says, the film never travels past the end
  of the holder slot (multiple of 38.1 mm) in which the window *starts* — sometimes it
  overshoots by ≈0.5 mm. Past that point the scanner keeps reading the same line
  ("stall": identical rows, differing only by sensor noise). Verified with three frame-table
  variants (shifted, nominal, doubled slot length) and a window started from slot 3 with a
  negative offset: all stall at 76.25 mm. A picture straddling a slot boundary must
  therefore be scanned as one window per slot and joined; OpenCoolScan's
  `workflow::scan_span` finds the stall row from the data (repeated-line signature, only
  searched near the slot end), starts the next piece at the slot end (on the first piece's
  row grid) and aligns the pieces on their overlap when the film overshot.
* **Sideways landing.** In the next slot the holder can land a few pixels sideways
  (≈4–6 px at 2900 dpi measured between slots 2 and 3 against a one-piece Nikon Scan
  reference), so the join searches a horizontal shift as well as the vertical one.
* A window may not be taller than `boundary_y` (4332 px): taller windows are rejected with
  sense 05/26/00. A whole-strip overview is therefore made of one tile per slot
  (6 × 4351 px pitch, the 19 px between slots are not scanned).
* SCAN must request all three colours: `1B … 01 00` + `02` (green only) is rejected with
  sense 05/26/02.
* Page C1 `frames` = holder capacity (6 for SA-21), not the number of pictures on the strip.
  OpenCoolScan finds the pictures with a 90 dpi overview (≈13 s per slot, motor-limited) and
  stops at the end of the film.

## Object pages

INQUIRY page 00 lists `00 01 40 41 46 50 51 60 61 C1 D1 E1 F0 F8 E2 FB FC`. Pages 01–61 are
ASCII object names: `01` "6Strip" (adapter type), `40` "SCAN Motor", `41` "AF Motor",
`46` "6SA_OBJECT", `50` "DA_COARSE", `51` "DA_FINE", `60` "EXP_TIME", `61` "GAIN".
`E1 00 <obj> …` reads objects `40`, `41`, `46`, `81`, `91`, `A0` (last AF point), `B3`, `B4`,
`C0`, `C1` (focus), `D2`, `D6`; none of them exposes a frame list.

How the vendor driver reads them:

* Page C1 byte `0x0E` is the page number holding the **film adapter name** and byte `0x0F`
  the page of the adapter object (`01` and `46` above). Byte `0x04` bit 0 and the bytes at
  `0x10`/`0x11` are further flags (several of them may be extended with bit 7 set).
* In an object page the ASCII name starts at byte 5 (`06 pp 00 len 00 'n' 'a' 'm' 'e' 00`).
  The adapter names known to the module are `Mount`, `Strip`, `6Strip`, `36Strip` and two
  more; `6Strip` and `36Strip` are treated as `Strip`.
* With an adapter known, the module then issues `READ` with data type `8E` (6 bytes, not
  understood yet) and `8F` qualifier `03` (frame table: `len16, n, 00` followed by 8 bytes
  per frame), before its first SET WINDOW.
