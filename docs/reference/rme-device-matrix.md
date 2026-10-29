# RME USB device matrix — VID/PID, generations, register layout

Status: **reference note, not code.** Compiled 2026-10-29 from the scratch
table Martin Augustyniak (`meg33`, oscmix) sent on 2026-10-28
(`vID_pID Overview.pdf`), cross-checked against the oscmix 0.9.5 source
tree and against what TuxMix has verified on real hardware.

Why it exists: two RME units can share a vendor ID, a product ID or both,
and the same model can expose three different USB personalities. This note
records which ID means what, which mixer register format comes with it,
and where a new model would plug into TuxMix.

## Three personalities, one VID

Every unit can enumerate in up to three modes:

| Mode | Who drives it | VID | Notes |
|---|---|---|---|
| **CC** (class compliant) | stock `snd-usb-audio` | `0424` on V1 units, `2A39` on V2 | the mode a unit is switched into from the front panel / Settings |
| **USB2** (proprietary) | RME's driver, oscmix, usbfs | always `2A39` | bulk control transfers; audio over the proprietary stream |
| **USB3/TB** | RME's driver | always `2A39` | Thunderbolt/USB3 units only; often the shared PID `0101` |

Consequences for identification:

- **`0x0424` is only a V1 indicator in CC mode.** In USB2 mode every unit
  enumerates as `2A39`, V1 and V2 alike. A kernel driver must not key on
  the VID alone.
- **`0101` is not an identity.** Many units use it in USB3/TB mode
  (Fireface UFX II, all three UFX+ entries, MADIface, ARC USB).
- **`3FCD` is ambiguous**: it is the Fireface 802 V1 in USB2 mode *and*
  the 802 FS's CC, USB2 and USB3 ID.
- The reliable identity is **PID + mode**, and when a register read is
  possible, the **interface-mode register**, which is model-specific:
  `0x3D44` on the 802 / UCX / UFX (V1), `0x307C` on the UFX III and UFX+,
  `0x307A` on the UCX II and `0x307B` on the UFX II (oscmix's
  `HARDWARE_CCMODE`; on the UFX II `0x307C` is `HARDWARE_CCROUTING`).

## The table

Transcribed from the PDF. `—` means absent; `?` means the source table
does not say or the value is not verified. "Gen" is Martin's V1/V2 split.

| Model | Gen | CC VID:PID | USB2 VID:PID | USB3/TB VID:PID | Mode reg | In | Out | Ch stride | FX base | FX off |
|---|---:|:---:|:---:|:---:|:---:|---:|---:|---:|---:|---:|
| Babyface | 1 | `0424:3FB7` | `2A39:3FC7` | — | — | 10 | 12 | `0x0030` | `0x0030` | `0x0030` |
| Babyface Pro | 2 | `2A39:3FB0` | `2A39:3FC0` | `2A39:0101` | ? | 12 | 12 | `0x0030` | `0x0030` | `0x0030` |
| Babyface Pro FS | 2 | `2A39:3FB0` | `2A39:3FC0` | `2A39:0101` | ? | 12 | 12 | `0x0030` | `0x0030` | `0x0030` |
| Digiface USB (`3FB2`) | 2 | `2A39:3FB2` | `2A39:3F8C` | — | — | 32/16/8 | 34/18/10 | `0x0030` | `0x0030` | `0x0030` |
| Digiface USB (`3FDC`) | 2 | `2A39:3FDC` | `2A39:3FA0` | — | — | 32 | 34 | `0x0030` | `0x0030` | `0x0030` |
| Digiface AVB | 2 | `2A39:0000` | `2A39:3FF2` | `2A39:3FF1` | — | 0 | 0 | `0x0000` | `0x0000` | `0x0000` |
| Digiface Dante | 2 | `2A39:0000` | `2A39:3FA1` | `2A39:3FA2` | — | 0 | 0 | `0x0000` | `0x0000` | `0x0000` |
| **Fireface 802** | **1** | **`0424:3FDD`** | **`2A39:3FCD`** | — | **`0x3D44`** | **30** | **30** | **`0x0100`** | **`0x0020`** | **`0x0020`** |
| Fireface 802 FS | 2 | `2A39:3FCD` | `2A39:3FCD` | `2A39:3FCD` | ? | 30 | 30 | `0x0100` | `0x0100` | `0x0100` |
| Fireface UC | 1 | `0424:3FC6` | `2A39:3FC6` | — | — | 0 | 0 | `0x0030` | `0x0030` | `0x0030` |
| Fireface (gen 2) | 2 | `2A39:3FCF` | `2A39:0101` | — | — | 0 | 0 | `0x0030` | `0x0030` | `0x0030` |
| Fireface UCX | 1 | `0424:3FB9` | `2A39:3FC9` | `2A39:3FC9` | — | 18 | 18 | `0x0100` | `0x0100` | `0x0100` |
| Fireface UCX II | 2 | `2A39:3FD9` | `2A39:3F82` | — | — | 20 | 20 | `0x0040` | `0x000C` | `0x0001` |
| Fireface UFX | 1 | `0424:3FB8` | `2A39:3FC8` | — | — | 30 | 30 | `0x0030` | `0x0030` | `0x0030` |
| Fireface UFX II | 2 | `2A39:3FC4` | `2A39:0101` | — | — | 30 | 30 | `0x0030` | `0x0030` | `0x0030` |
| Fireface UFX II | 2 | `2A39:3FD1` | `2A39:0101` | — | — | 30 | 30 | `0x0030` | `0x0030` | `0x0030` |
| Fireface UFX III | 2 | `2A39:3FDE` | `2A39:3F84` | `2A39:3F83` | `0x307C` | 94 | 94 | `0x0030` | `0x000D` | `0x0001` |
| Fireface UFX III | 2 | `2A39:3FDE` | `2A39:3F84` | `2A39:3FDE` | ? | 94 | 94 | `0x0030` | `0x000D` | `0x0001` |
| Fireface UFX+ | 2 | `2A39:3FD1` | `2A39:0101` | `2A39:0101` | — | 94 | 94 | `0x0030` | `0x0030` | `0x0030` |
| Fireface UFX+ | 2 | `2A39:3FC2` | `2A39:0101` | `2A39:0101` | — | 0 | 0 | `0x0030` | `0x0030` | `0x0030` |
| Fireface UFX+ | 2 | `2A39:3FC1` | `2A39:0101` | `2A39:0101` | — | 0 | 0 | `0x0030` | `0x0030` | `0x0030` |
| MADIface | 2 | `2A39:3FCC` | `2A39:0101` | `2A39:0101` | — | 0 | 0 | `0x0030` | `0x0030` | `0x0030` |
| MADIface Pro | 2 | `2A39:3FC3` | `2A39:0101` | `2A39:0101` | — | 0 | 0 | `0x0030` | `0x0030` | `0x0030` |
| MADIface USB | 2 | `2A39:3FCA` | `2A39:0101` | `2A39:0101` | — | 0 | 0 | `0x0030` | `0x0030` | `0x0030` |
| MADIface XT II | 2 | `2A39:3FCB` | `2A39:0101` | `2A39:0101` | — | 0 | 0 | `0x0030` | `0x0030` | `0x0030` |
| ARC USB | 2 | `2A39:0101` | `2A39:0101` | `2A39:0101` | — | 0 | 0 | `0x0030` | `0x0030` | `0x0030` |
| ADI-2 Pro | 2 | `2A39:3FD2` | — | — | — | 0 | 0 | `0x0030` | `0x0030` | `0x0030` |
| ADI-2 Pro FS | 2 | `2A39:3FD3` | — | — | — | 0 | 0 | `0x0030` | `0x0030` | `0x0030` |

### Reading the columns

- **In / Out**: physical channel counts. `0` in the source table usually
  means "not captured", not "no channels" (MADIface, ADI-2 and the UFX+
  variants all carry audio).
- **Ch stride**: the per-channel register block, in bytes. For the 802
  this is verified in oscmix: `ctltoreg()` returns `idx << 8 | reg`
  (`device_ff802.c`), i.e. `0x0100` per channel. V2 units use `0x0030`
  (Babyface Pro, UFX II/III/+) or `0x0040` (UCX II).
- **FX base / FX off**: where a channel's FX-return / FX-send block
  starts. On the 802 the MIX_LEVEL matrix puts playbacks at `+0x20`
  (oscmix: `0x4000 + out*0x40 + 0x20 + pb`), matching the `0x0020` here.
  The V2 values (`0x000D` / `0x0001` on the UFX III) are not verified.
- The PDF's last two columns are **not notes on the row**. They are a
  separate `PID → product` lookup (e.g. `3FC0` Babyface Pro, `3FCD`
  Fireface 802, `3FCA` MADIface XT) appended at the right. Do not read
  them as the row's identity.

## Two mixer formats, plus one exception

### V1 — Fireface 802, UCX, UFX (`0424` in CC mode)

Per `device.h` and `device_ff802.c` in oscmix 0.9.5:

- Audio lives **only** in the linear `MIX_LEVEL` matrix:
  `0x4000 + out*0x40 + in`, playbacks at `+0x20`, FX send bus as rows
  30/31 (`0x4780` / `0x47C0` on the 802). The unit never reports this
  matrix.
- The `MIX` window at `0x1EE0 + out*0x100 + src` is **display state**:
  one volume/pan node per source and output pair, 12-bit `0.1 dB`,
  clamped at `-65 dB` by `nodedb()`. The low nibble selects the
  parameter (0 = stereo-pair volume, 4 = mono-output volume, 8 = pan).
- **No pan register.** Pan is the split between the L and R matrix
  cells, reconstructed with the sin/cos law.
- Playbacks have no channel registers of their own: phase, MS and FX
  send are folded into the matrix (a negative cell is phase-inverted).

### V2 — UFX II, UFX III, UFX+

- Packed register, 13-bit signed `0.1 dB` in bits 0-12, bit 14 = pan,
  bit 15 = right half of the output pair.
- `-3000` = `-300.0 dB` = off; the scale clamps upwards at `+6.0 dB`.
- A real pan register exists; a stereo pair is one node on its first
  channel.

### UCX II — V2 by VID, V1 by level encoding

oscmix does **not** set `DEVICE_MIXER_V2` for the UCX II: it writes the
matrix as a signed linear amplitude and reads back the 802's 12-bit
`0.1 dB` format. This is what Martin meant by "the UCX II is something
between V1 and V2". Its VID (`2A39`) and its `0x0040` channel stride are
V2-like; its mixer level encoding is not.

### Babyface Pro / FS — its own crosspoint protocol

Not part of the V1/V2 register family above. `tuxmix-usb` writes 16-bit
crosspoint coefficients on a calibrated curve (`0x2D41` = `+6 dB`, `0`
= mute) and implements pan by attenuating one side of the pair. There is
no packed pan/level register and no `-300` range: the protocol's floor
is mute (`FADER_MUTE_RAW`). So the Babyface cannot carry group headroom
either, independently of the V1/V2 question.

## The `-300` question

Only the V2 packed field can carry `-300 dB`. The V1 display node is
12-bit `0.1 dB` (range about ±204 dB) and `nodedb()` clamps it at `-65`
by construction, so there is nothing to "handle": V1 simply cannot
represent the value. That is not an oscmix oversight.

On V2, TotalMix keeps faders below the `-65 dB` display floor as real
values down to `-300 dB`, because a relative fader group needs the
offsets between its members to survive being pulled down and back up.
`-300 dB` is the only value that means silence. See
[`fader-values-and-groups.md`](fader-values-and-groups.md).

## What TuxMix supports today

- **USB backend**: Babyface Pro FS only, `2a39:3fc0`
  (`tuxmix-usb/src/device.rs`). Hardware-verified.
- **ALSA backend**: the Babyface Pro FS `DeviceProfile`
  (`tuxmix-core/src/profiles/babyface_pro.rs`).
- `DeviceProfile` is **only** for ALSA-selem devices. A Fireface 802 is
  a bulk-register device (oscmix's model), so it needs a `tuxmix-usb`
  backend, not a `DeviceProfile` and not the MIDI-SysEx path used by the
  UCX II / UFX+/III. The existing split is described in
  `tuxmix-core/src/profile.rs` and `CONTRIBUTING.md`.
- **Correction to the PDF**: its Babyface Pro FS row has no CC IDs and
  lists USB2/USB3 as `2a39:0101`. Our hardware-verified IDs are CC
  `2a39:3fb0` and proprietary `2a39:3fc0` (the same PID the sibling
  kernel driver binds). Treat ours as authoritative until Martin
  confirms.

### Adding an 802 backend — what is already known

- oscmix's `device_ff802.c` is a complete V1 register map: 30 in / 30
  out, `MIX_LEVEL` at `0x4000`, stride `0x40` per output, `0x100` per
  channel block, the `0x1EE0` display window, gain/ref-level/48V/EQ
  registers at `idx << 8 | reg`.
- Martin reports (2026-10-28) that the 802 streams on **interface 5**
  with interrupt endpoints `0x01/0x82`, the same scheme as the Babyface
  Pro; this is not yet verified against the descriptors in this repo.
- The TuxMix side would need: a `tuxmix-usb` protocol module per model
  (or a generic V1/V2 register backend), a core profile for 30×30, and
  GUI/TUI assumptions re-checked (the UI currently assumes 12 in / 12
  out and output pairs everywhere).

## Verification status

- PDF transcription: as sent; only the Babyface IDs were checked against
  hardware.
- 802 register facts: from oscmix 0.9.5 (`device.h`,
  `device_ff802.c`, `oscmix.c`), dated 2026-10-24.
- Unverified: the exact meaning of the V2 FX base/offset values and the
  802 FS row.
