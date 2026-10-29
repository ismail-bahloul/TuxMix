# Fader values, the `-300 dB` sentinel, and fader groups

Status: **design note.** Written 2026-10-29 from Martin Augustyniak's
(oscmix) 2026-10-28 mail and the oscmix 0.9.5 source. No behaviour change
yet; this records the constraint before any group support is added to
TuxMix.

## Three scales, one value

| Where | Range | Unit | "Off" |
|---|---|---|---|
| TotalMix/TuxMix display | `-65 … +6 dB` | dB | below `-64.9` |
| TotalMix internal / V2 register | `-300 … +6 dB` | `0.1 dB` in 13-bit signed | `-3000` (`-300.0 dB`) |
| OSC `/mix/.../fader` | `-300 … +6 dB` | dB, float | `< -64.9` |
| V1 (802/UCX/UFX) display node | `-65 … +6 dB` | `0.1 dB` in 12-bit | clamped at `-65` |
| TuxMix model | `0 … 2` | linear amplitude | `0.0` |

The number `-300` is not a gain. It is the last value of a hidden part of
the scale that exists so relative fader groups keep their ratios.

## Why the hidden range exists

A relative fader group moves its members by the same dB offset. Suppose
one member sits at `-80 dB` and another at `-120 dB`: both display as
off (below `-65`), but the second must stay 40 dB below the first. If
the group is pulled down and back up, a model that stored `0.0` for both
would bring them back at the same level. TotalMix therefore keeps the
real values down to `-300 dB` internally, and `-300 dB` is the only
point that means silence.

Martin's 2026-10-28 report: TotalMix's OSC side already sends grouped
faders in at least the `-600 … +300` range, while oscmix's groups are
still UI/server-only (a relation between faders held in its database,
with no OSC I/O and no hardware registers of their own).

oscmix 0.9.5 implements the range at the register layer, and partially
at the OSC layer:

- **Write** (`setv2node`): `db = round(200 * log10(vol))`, clamped to
  `[-3000, +60]` (`-300.0 … +6.0 dB`), so `vol == 0` sends `-3000`.
- **Read** (`regtoctl`): 13-bit signed `0.1 dB`; `val <= -3000` becomes
  `0`, everything else `10^(val/200)`, clamped at `2.0`.
- **OSC out** (`reportmix`): sends `20 log10(vol)`, so a value that came
  back from the register as `-300 dB` is reported as `-300`; a silent
  cell (`vol == 0`) is reported as `-inf`, **not** `-300`.
- **OSC in** (`/mix/.../fader`): `vol < -64.9` becomes `0`, so the hidden
  under-range is not accepted from a client. The comment says the range
  down to `-300` is what keeps group distances intact on the UI side.
- **V1**: `nodedb()` clamps at `-65` because the 12-bit display field
  cannot hold more; the linear matrix can, but the value is not reported.

## What TuxMix does today

- `InputChannel::volumes` and `PlaybackChannel::volumes` are `Vec<f32>`
  linear (`0.0 … 2.0`, i.e. up to `+6 dB`); `OutputChannel::volume` is
  the same (`tuxmix-core/src/channel.rs`).
- The RME OSC dialect converts both ways in `tuxmix-gui/src/osc.rs`:
  - in: `/mix/.../fader` is dB, anything below `-64.9` becomes `0.0`;
  - in: `/mix/.../faderlin` is a `0..1` position on the RME fader curve;
  - out: `linear_to_db(0.0)` emits `RME_SILENCE_DB` (`-300.0`), the same
    sentinel oscmix uses.
- There are no group addresses. The two grouping-like features are:
  - stereo pair links (`DeviceSettings::output_link` /
    `input_link`, per pair) — a display/control link, not a level group;
  - the **temporary fader group** (`F` in the sidebar), which is the
    strip multi-selection: faders move together relatively, but the
    selection is GUI state, not a group object (`tuxmix-gui/src/sidebar.rs`).

So TuxMix speaks the same `/mix` value convention as oscmix, but the
**model** has the same headroom problem Martin describes: `0.0` means
off, and any fader driven below `-65 dB` loses its position. If group
support is added on top of the current linear model, a group pulled down
and back up will flatten its quiet members to the same level.

One wire-level difference to settle with Martin: for a silent cell TuxMix
emits `-300.0` (`RME_SILENCE_DB`), while oscmix 0.9.5 emits `-inf`
(`reportmix`). Both are below `-64.9`, so both are read as off by either
server today, but a strict client may care which one it sees.

## What must change before relative groups

1. **Store gain in dB (or `0.1 dB` raw) per crosspoint**, with `-300 dB`
   as the only "off" and `-65 dB` as a display threshold only. Keep the
   linear value derived (`10^(db/20)`) for the pan split, meters and the
   device write, so the rest of the code does not have to change.
   A `Gain` newtype with `linear()` / `db()` / `is_off()` would keep the
   conversion in one place.
2. **Keep the scene format compatible.** Scenes serialise
   `volumes` as linear floats today (`tuxmix-core/src/scene.rs`); either
   add a versioned `volumes_db` alongside, or deserialize old scenes into
   the new representation. Do not silently reinterpret an old file.
3. **Clamp only at the device boundary.** The Babyface Pro's crosspoint
   curve starts at `-62 dB` (`FADER_CURVE` in `tuxmix-core/src/curves.rs`,
   `0x0000` = mute), and the V1 802 display node cannot go below `-65`.
   The model and OSC can carry `-300`, the hardware write must clamp.
4. **Do not invent an OSC group address space.** Martin has not settled
   the representation yet. When he does, mirror oscmix's addresses so the
   two servers stay interchangeable.

## Open questions for Martin

- The `-600 … +300` range he mentions: is it `0.1 dB` (`-60.0 … +30.0`)
  or dB? And is it on `/mix/.../fader`, or a separate group address?
- Will grouped faders be reported as **absolute dB** (including the
  hidden under-range) or as an offset from the group master? The latter
  is easier to keep consistent across servers.
- Are the eight groups exposed over TotalMix's OSC API at all, or only
  between TotalMix and its own UI?
- For a silent fader, does TotalMix expect `-300.0` or `-inf` on
  `/mix/.../fader`? oscmix sends `-inf`, TuxMix sends `-300.0`.

## See also

- [`rme-device-matrix.md`](rme-device-matrix.md) — which models have a
  V1 or V2 mixer format, and why `-300` cannot exist on V1.
- `tuxmix-gui/src/osc.rs` — the RME dialect, `RME_OFF_DB`,
  `RME_SILENCE_DB` and the fader curve.
