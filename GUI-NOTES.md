# GUI Improvement Notes

Observations and roadmap for polishing the TuxMix GUI, beyond the current
pre-alpha functionality-first baseline.

## Current state

The GUI is **functionally complete and well-architected**:

- Custom canvas fader with dB tapering, snap-to-default, fine-drag (Shift),
  scroll-wheel nudge, double-click reset — all the ergonomics of a real
  console fader.
- VU meters with proper ballistics (fast attack, tapered release),
  interpolated between keyframes at display refresh rate (144 Hz smooth).
- Collapse/expand animation for channel strips.
- Live UI zoom (Ctrl+=/Ctrl+-/Ctrl+0) scales every widget proportionally.
- Multi-select (Ctrl/Shift+click) with grouped mute/solo/collapse/volume/pan.
- Dark theme, consistent type scale, spacing constants, corner radii.

**What it needs is visual polish, not re-architecture.** The codebase is
healthy; the skin is what's rough.

**2026-09-06 update**: most of the polish this section called for has
since happened (§9/§10) — palette, fader/meter/knob redesign, the right
sidebar, and a from-scratch Matrix view in both the GUI and TUI. A
hardware-audit pass on top of that found and fixed several real
correctness bugs (not just cosmetic ones) that had nothing to do with
visual polish: ALSA-backend Mute/Solo were silent no-ops, Hardware
Output VU meters read the wrong pair (or a permanent zero) in both
UIs, and the EQ frequency controls (a knob in the GUI, keyboard
stepping in the TUI) mapped a 3-decade range linearly instead of
logarithmically. See §7's updated roadmap table and the hardware-audit
entries scattered through the rest of this file for the specifics —
this top section is kept as the original framing, not rewritten, since
it was accurate for what it was assessing at the time.

---

## 1. Visual polish — high impact, low effort

### 1.1 Icons instead of text labels — mostly already done on inspection

Re-checked against the actual code (`widgets/strip.rs`, `theme.rs`)
before implementing — three of the four items here were stale:

- **48V / PAD** — already styled as colored badges via
  `theme::toggle_button` (filled background + glow shadow when active,
  press-darken, rounded corners). Nothing to do.
- **M / S** — kept as plain text, deliberately, not a gap. These are
  the universal mixing-console abbreviation (every DAW, every hardware
  strip, TotalMix itself) — real icons (speaker/headphones) would cost
  clarity for the target audience for no real gain. `🔇`/headphone
  glyphs are also emoji codepoints Inter doesn't cover (confirmed via
  the font's cmap), so they'd render as tofu on top of being a UX
  downgrade. Not pursuing this.
- **Collapse/expand** — done. Swapped `-`/`+` for `▼`/`▶` in
  `header_row` (`widgets/strip.rs`). Confirmed via the font's cmap
  that Inter covers U+25B6/U+25BC (it doesn't cover emoji, which is
  why those stay off the table above), so the old "no chevron, risk of
  tofu boxes" comment in the code was stale — updated it in place.
  Verified visually via headless screenshot: ▼ expanded, ▶ collapsed.

### 1.2 Visual depth and hierarchy

| Element | Current | Proposed | Status |
|---|---|---|---|
| Background | `#0d0d0d` flat | Subtle dark gradient or very faint grid | **Done** — `theme::root` now a top-to-bottom `iced::gradient::Linear`, ~3.5% white blended in at the top fading to pure `BG_DEEP` at the bottom. First attempt used `Radians(FRAC_PI_2)` and rendered as a barely-visible *horizontal* gradient — `Radians::to_distance` subtracts its own `FRAC_PI_2` before building the direction vector (`0` = "to top", CSS-angle convention), so `PI` is what's actually top-to-bottom. Found by reading `iced_core`'s source, not guessing twice. Confirmed via pixel sampling down the left margin: 21 → 20 → 18 → 15 → 13, matching the exact blended value at each stop. |
| Strip panel | flat | Subtle border glow on hover/selection | **Done** — selection already had a border; hover now gets its own (lighter border + soft `ACCENT`-tinted shadow), losing to selection's border when both apply. Needed real state since `container::Style` closures don't get a hover `Status` the way `button` does: `TuxMix::hovered_strip`, driven by `mouse_area::on_enter`/`on_exit` in `widgets/strip.rs`, threaded through `strip_params()` like every other per-strip flag. Confirmed via headless screenshot — visibly lighter border + halo on the hovered card vs. its unhovered neighbors. |
| Top bar | Same shade as strips (`SURFACE`) | Slightly different shade to delineate | **Done** — now `blend(SURFACE, BG_DEEP, 0.45)`, confirmed via pixel sample (`rgb(19,19,20)`, exactly the expected blend) |
| Buttons (M/S/48V) | Flat color fill | Subtle inner shadow when pressed, slight border | Already effectively covered by existing `toggle_button` (press-darken + border) — not a true inset shadow, but reads the same; not revisiting |

### 1.3 Fader cap styling

- Rounded cap — already there (`cap_radius`).
- Different shade when dragging — already there (near-white on drag).
- **Thin center line as a position indicator — done.** The cap already
  drew 3 grip ridges; the middle one (`i == 2`) sits exactly at `cap_y`
  (the value position), so instead of adding a 4th line on top of it,
  it's now drawn brighter/white instead of the dark grip color —
  serves as both grip texture and position marker. Not confirmed
  visually (headless canvas-layering limitation, see `run-gui-headless`
  skill notes) but it's a deterministic color swap on existing,
  already-correct geometry, and the build/test suite is green.
- Subtle glow on the cap — not done, same "needs a screenshot to judge"
  caveat as the background gradient above.

### 1.4 Pan indicator — already done on inspection

Re-checked `widgets/fader.rs::PanIndicator` before touching anything:
this is already a real canvas widget — a dot/puck on a groove line,
color shifts on active drag (`ACCENT` → near-white while dragging),
with the numeric text ("L25"/"C"/"R50") kept below it as a readout,
not instead of it. This note was describing the target state of a
widget that had since been built; nothing left to do here. (No hover
tooltip on the numeric value specifically, but that's a minor addition,
not the missing "visual indicator" this item was originally about.)

---

## 2. Layout improvements — medium effort

### 2.1 Strip width flexibility

`STRIP_W = 104px` is still fixed (no compact/wide mode) but the third
item here is **done**: when a row's content is narrower than the
window, it's now centered instead of left-aligned with dead space to
the right (`app.rs::responsive_row`, tracking real window width via
`Message::WindowResized`). Falls back to the existing horizontal
scrollable once content overflows. Verified via headless screenshots
at 2400px (centered, equal margins) and 1000px (scrolls, no clipping).

Still open:
- **Compact mode** for dense layouts (16+ channels): narrower strips,
  smaller fader, hide labels
- **Wide mode** for precision: full width with larger fader and extra spacing

### 2.2 Channel groups / separators

Visual separator lines between channel types already exist (AN → IN → AS →
ADAT), but they're thin rules. Consider:
- Color-coded section backgrounds (blue tint for Mic, green for Line, etc.)
- Collapsible channel groups (collapse all ADAT at once)
- Drag-to-reorder strips within a group

### 2.3 Output section layout — done

Implemented in `widgets/strip.rs`: three multipliers (`OUTPUT_WIDTH_MULT`
1.25x, `OUTPUT_FADER_MULT` 1.15x, `OUTPUT_BUTTON_MULT` 1.2x), applied only
for `ChannelId::Output`, computed once via `matches!(cid, ChannelId::Output(_))`
inside `full_strip`. `full_width(cid)` (the new home for what used to be
the bare `STRIP_W` constant) is `pub(crate)` and also used by
`app.rs::set_collapsed`, so the collapse/expand width animation targets
the correct wider size for output strips instead of snapping.

"Show output assignment / label at the top" wasn't actually missing —
output strips already show their own name (`AN1 OUT`, etc.) via the same
header every strip uses; no separate work needed there.

Verified: `cargo test -p tuxmix-gui` 20/20, and a headless screenshot with
pixel-edge measurement confirming the output row's cards render measurably
wider (~130px vs. ~95-104px for input/playback strips, matching the 1.25x
multiplier) with visibly taller faders and M/S buttons.

---

## 3. New features — medium to high effort

### 3.1 Drag & drop strip reordering

Allow dragging strips horizontally to reorder them. The `RmeDevice` trait
uses positional indices, so reordering would be a UI-only view transform
(id → position mapping) rather than changing hardware channel IDs.

### 3.2 Color tagging

Let users assign a color to any channel. The color should appear as:
- A small dot or bar at the top of the strip
- A tinted background tint when the strip is not selected
- Persisted in Scene JSON

### 3.3 Search / filter bar

A search box in the top bar that filters visible strips by name substring.
Useful when working with 20+ channels (ADAT-heavy configurations).

### 3.4 Fullscreen mode

A simple toggle (F11 or View menu) — most studio setups run the mixer on a
dedicated screen in fullscreen.

### 3.5 Web UI

An HTML/JS web frontend communicating with the existing OSC bridge would
allow tablet control from the studio couch — a common workflow pattern.
The OSC bridge already supports the full address space; a web UI would
just be a client.

### 3.6 Undo / Redo

Push state snapshots onto a stack. Low priority for v0.1 but important for
production use — especially with destructive scene operations.

### 3.7 Quick Control mode — done

Implemented in `app.rs` (`View` enum, `quick_view`, `quick_channel_options`,
the `strip_params` helper factored out of `mixer_view` so both views build
strips from the same logic). QUICK is now the default tab, left of
MIXER/MATRIX in the top bar.

Scoped down from the original mockup to what `tuxmix-core`'s `RmeDevice`
trait actually exposes today — no DIM, no SENS switch, neither exists in
the data model independent of this feature:

```
Source [ AN1 · IN  v]

┌─── AN1 MIC ─┐    ┌─── AN1 OUT ──┐
│  M  │  S    │    │  M  │  S     │
│ 48V │ PAD   │    │              │
│   ██▌       │    │   ██▌        │
│  -2.5 dB    │    │   0.0 dB     │
└─────────────┘    └──────────────┘
```

- **Source** picker lists every input/playback channel; the destination
  block is always `Output(sel_out * 2)` — the existing Submix picker
  already in the top bar doubles as "select destination", so there's no
  second picker to build or keep in sync.
- Both blocks are the *exact same* `strip::strip()` widget used in the
  Mixer view, just rendered at 2x scale (`QUICK_SCALE_MULT`) — not a
  bespoke widget. Gets fader drag/scroll/reset, VU ballistics, mute/solo,
  48V/PAD, tooltips, and OSC feedback for free, with zero new interaction
  code to maintain.
- Tab key still cycles Mixer/Matrix as before; from Quick it lands on
  Mixer. Leaving Quick is otherwise via the tab buttons, as the original
  note intended.
- Verified: builds, `cargo test -p tuxmix-gui` 20/20, and a full headless
  visual pass — default-open-on-Quick, the source dropdown listing all
  channels correctly, switching source (IN3, no 48V/PAD as expected for
  an INST channel), and Mixer/Matrix still rendering correctly after the
  `strip_params` refactor.

**Why this is a good idea:**

- Neither TotalMix nor oscmix has a simplified mode — this is a unique
  differentiator
- Very low development effort (backend unchanged, just a new view in the
  UI)
- Lowers the entry barrier for non-technical users (podcasters,
  streamers, remote workers)
- Works equally well in GUI and TUI — the simplified TUI stays readable
  even at 80×24
- Perfect if a future Web UI needs to run on tablet/phone

**Placement in the UI:**

```
Top bar: [Quick] [Mixer] [Matrix]
             ↑ new default tab — simplest possible view
```

The app opens on Quick by default. New users never see the matrix unless
they need it.

---

## 6. Killer features — strategic differentiators

These features go beyond polish. They fundamentally change what the
project is capable of and who it serves — things no competitor
(TotalMix, oscmix, bbfpromix) can match.

### 6.1 TUI (terminal / SSH) — already done, under-marketed

Already implemented in `tuxmix-tui` (ratatui + crossterm). This is
the single biggest differentiator vs TotalMix and every other RME
controller we know: oscmix v2.x runs headless and over SSH, but it has
no terminal mixer.

**Killer use cases:**
- Broadcast server in machine room → adjust levels via SSH from the
  control booth, no X forwarding, no VNC
- Fixed installations (conference rooms, houses of worship, theaters)
  → headless machine, full control over SSH
- Live sound → quick adjustments from FOH terminal
- CI / automation → scripts that tweak mixer state programmatically

**Polish pass — done:**
- Fixed a real functional gap, not just cosmetics: strips showed *no*
  level readout at all — only mute/solo/48V/PAD flags and a VU meter
  that's only ever nonzero in `--mock` (`input_meter`/`playback_meter`
  return `0.0` on real hardware). A real-hardware TUI user had zero way
  to see what level a channel was actually at. Every strip now shows a
  dB readout (`db_text`, formatted to match `tuxmix-gui`'s own), sourced
  from `ch.volumes[0]`/`ch.volume` — always accurate regardless of
  device backend.
- Added the missing **PAD** key (`P`, mirroring `p` for 48V) — was
  gated the same way as `tuxmix-gui`'s strip (Mic-type inputs only).
  Footer help text updated.
- Deduplicated the five copies of the `section → ChannelId` match
  arm into `selected_channel_id()`.
- Module doc comment now documents the actual use cases (SSH control
  room, headless fixed installs, live sound, scripting) instead of just
  the two launch commands.
- Added `tests` module (`db_text`, `selected_channel_id`) — this crate
  had zero tests before.
- Verified: `cargo test -p tuxmix-tui` 2/2, and an actual pty capture
  (`python3`'s `pty.fork`, no `tmux` installed in this sandbox) of a
  live `--mock` run — confirmed the dB readout, the 48V flag, and the
  updated footer all render correctly with no panics.

**Deferred, not done:** a dedicated Quick Control view for the TUI
(mirroring `tuxmix-gui`'s — see §3.7). That's a new view, not polish;
scoping it in here would have blown well past a "polish" pass. Also
still missing, same as the GUI's own submix picker: the TUI only ever
reads/writes submix bus 0 (AN1/2) — `+`/`-` hardcode `dev.volume(cid, 0)`,
pre-existing, not touched by this pass.

---

### 6.2 Web UI (tablet / phone control)

An HTML/JS web frontend communicating with the existing OSC bridge
would allow **tablet control from anywhere in the studio** — no
proprietary app, no OS restrictions.

**Why it's a killer:**
- TotalMix has NO web UI. oscmix v2.x has both an HTTP/SSE server UI
  and a static browser-only build, covering the 802, UCX, UCX II, UFX,
  UFX II, UFX III and UFX+ (oscmix issue #31). TuxMix's angle is a web
  client for its own bridge and the Babyface's mixer, not a browser
  MIDI client.
- Put a tablet on the piano → musician adjusts own headphone mix
- Give a limited view to a guest artist ("here, tweak your monitor")
- Works on iPad, Android, any laptop
- Nothing to install on the client device — just a browser

The OSC bridge already supports the full address space with 20+ test
cases. The web UI is just a client waiting to be written.

**Effort:** weeks (depends on polish level). A minimal version can be
done in days using the existing OSC bridge.

### 6.2.1 OSC debug log panel — done

Not originally in this document — added after comparing against oscmix's
own Qt UI screenshot (`doc/qt-preview.png` in their repo), which has a
dedicated debug log window (incoming/outgoing OSC traffic, filters,
max-lines cap). Genuinely useful and cheap to add given the bridge already
existed: every message crossing `osc::worker` in either direction now
formats a `dir addr args` line (`osc.rs::log_line`) and sends it as
`Message::OscLog`, independent of whether the panel is open — so opening
it after a burst of activity isn't a blank page. Stored in a capped
(`OSC_LOG_MAX = 500`, matching oscmix's own default) `VecDeque`, newest
first, docked as a fixed-height drawer under the main view rather than a
separate OS window — `tuxmix-gui` doesn't use multi-window anywhere else,
so a floating window would've been the one inconsistent part of the UI.
Toggled via an "OSC LOG" button in the top bar, only rendered when
`--osc` is active.

Verified end-to-end: `cargo test` unaffected (39/39 across the workspace),
and a full headless run with `--mock --osc` — sent real UDP OSC messages
via the existing Python test client, confirmed both the fader moving *and*
the corresponding `IN`/`OUT` lines appearing in the panel with correct
timestamps/addresses/args, including the ~100-line startup snapshot burst.

---

### 6.3 MIDI-triggered scene crossfade

Recall any saved scene via a MIDI trigger (footswitch, controller
keyboard), but instead of snapping instantly, **transition smoothly**
over a configurable duration (0.5s / 2s / 5s).

**Correction:** a plain MIDI-trigger → scene recall is *not* unique —
TotalMix FX already does this (snapshots 1-8 mapped to MIDI notes via
Options > MIDI Control, see
[RME's MIDI Remote docs](https://docs.rme-audio.com/aoxd/850-1c_midi_remote_tmfx/)).
The actual differentiator is the **crossfade**: TotalMix always snaps
instantly, with no transition. Combining the two — a footswitch that
triggers a *smooth* scene change — is what neither TotalMix nor oscmix
offers.

Transition every parameter linearly: volumes crossfade, mute states
change at defined points, pan positions move smoothly.

**Why it's a killer:**
- Live musicians: change entire routing between songs with one foot
  tap, no click or pop
- Radio / podcast: fade from "guest mic only" to "all hosts live"
  without a jump
- Live: crossfade between two completely different monitor mixes
  during a set change — no interruption
- Stream: transition between scenes without viewers hearing a jump

**Why it's feasible:** the `RmeDevice` trait already has `capture_scene`
and `apply_scene`. Morphing is just running `apply_scene` in small
increments over time, interpolating the vector of floats between the
current state and the target scene. MIDI triggering needs a new
worker — no MIDI infra exists in the project yet — following the same
pattern as `osc.rs` (never touch `state.device` off the update-loop
thread).

**Effort:** 1-2 weeks (interpolation engine in core, UI duration
control, MIDI listener worker).

---

### 6.4 Headless mode + HTTP / REST API

Run TuxMix without any UI at all, controlled entirely over HTTP:

```bash
rmixd --headless --listen :8080
curl -X POST localhost:8080/scene/load -d '{"name":"Studio"}'
curl localhost:8080/channels/input/0/level
```

**Why it's a killer:**
- Integration with broadcast automation (OCTOPUS, Dalet, WideOrbit)
- Theaters → QLab / sound control systems talk HTTP
- Conference rooms → Crestron / Extron touch panels
- Home automation → Home Assistant / OpenHAB
- Scripting for load tests, monitoring dashboards, cron jobs

Every established audio control protocol (OSC, MIDI) requires specific
hardware or knowledge. HTTP is universal. A REST API makes TuxMix
integrable into **any** modern system.

**Effort:** 1 week (HTTP layer on top of existing `RmeDevice` trait).

---

### 6.5 Scene morphing + MIDI recall + Quick Control = The Trifecta

Individually, each of these features is useful. Together, they create
a **workflow that doesn't exist anywhere else in the RME ecosystem**:

```
Podcaster setup:
  1. Create scenes: "Solo" / "Interview" / "Panel"
  2. Assign each to a MIDI footswitch button
  3. Quick Control view shows only what matters: mic volume + headphones
  4. Step on switch #1 → gradual crossfade to "Solo" over 2 seconds
  5. Open Web UI on tablet to adjust levels from across the room
```

This is not a "better TotalMix." This is a **whole new category** of
RME controller that TotalMix — tied to its desktop GUI and snapshot
model — cannot be.

---

## 4. Comparison with oscmix UI

See [README.md](README.md) for the feature comparison. On UI specifically:

| Aspect | TuxMix (iced) | oscmix-gtk | oscmix-web |
|---|---|---|---|
| **Fader** | Custom canvas with dB taper, snap, fine-drag | GTK scale widget | HTML range slider |
| **VU meter** | Animated, ballistics, color gradient | GTK levelbar (colored blocks) | HTML meter element |
| **Visual polish** | Dark theme, consistent, basic | GTK native (varies by theme) | Functional, minimal |
| **Channel strip** | Compact, collapsible | Fixed width | Details-based |
| **Layout** | Horizontal scroll per section | Vertical paned sections | Scrollable flex |
| **EQ plot** | None | Custom canvas widget in GTK | SVG canvas in browser |
| **Effects** | None | Reverb + Echo panels | Same via sidebar |
| **Matrix view** | Dedicated matrix tab | Routing mode (submix/free) | Routing mode selector |

**oscmix's strengths:**
- Full EQ + FX control (reverb, echo, dynamics) — much deeper hardware control
- Working EQ plot widget (custom GtkWidget with frequency curve)
- Web UI runs in any browser, no install needed
- Control Room + DURec integration

**TuxMix's strengths:**
- Higher-quality fader (dB tapered, snap, fine-drag, scroll — all absent in oscmix)
- Smoother VU meters with proper ballistics
- Dedicated Matrix view (oscmix does routing but no grid-style matrix)
- Scene save/restore (oscmix has no preset system)
- TUI mode (oscmix is headless/SSH-capable and has a web UI, but no
  terminal mixer)
- Collapsible strips for dense layouts

**Bottom line:** oscmix has *deeper hardware control* (EQ, FX, DURec, Control
Room) because its target device (UCX II) exposes those features. TuxMix has
*better core mixer UX* — the fader, meters, and matrix view are already more
polished and usable than oscmix's equivalent controls.

---

## 7. Priority roadmap

**This table predates the 2026-09 redesign (§9/§10) and the hardware-
audit pass that followed it — updated 2026-09-06 rather than left to
mislead a future read as "Undo/Redo: not for v0.1" when it's been
shipped for days.** For what actually changed and why, §9/§10 and the
hardware-audit entries scattered through this file are the real record;
this table is just the priority-tier summary kept in sync with them.

```
Priority │ Feature                       │ Effort   │ Why
─────────┼───────────────────────────────┼──────────┼──────────────────────────────
   Done  │ Icons for M/S/48V/PAD         │ —        │ Chevron done; badges/pan were already there
   Done  │ Pan visual indicator          │ —        │ Was already a real widget, not text
   Done  │ Quick Control mode            │ —        │ Unique differentiator, big audience
   Done  │ TUI polish + doc              │ —        │ dB readout, PAD key, dedup, doc, tests
   Done  │ Output strip distinction      │ —        │ Wider/taller/bigger-buttons, measured via pixel edges
   Done  │ Strip visual polish           │ —        │ Bg gradient + hover glow, both pixel-verified
   Done  │ Undo/Redo                     │ —        │ §10: Vec<Scene> stacks, is_undoable() gate
   Done  │ Right sidebar (control strip) │ —        │ §10: device chip, M/S, Snapshots, Groups, Layout
   Done  │ Matrix view rebuild (GUI+TUI) │ —        │ Real TotalMix axes, both UIs; hidden-fader cells (GUI)
   Done  │ Real ALSA mute/solo/metering  │ —        │ Hardware-audit pass: silent no-ops fixed, AN1/AN2 VU
   P2    │ MIDI-triggered scene crossfade│ 1-2 wks  │ Crossfade is unique; MIDI trigger alone isn't
   P2    │ Drag-to-reorder strips        │ 5-8 hrs  │ Usability for large sessions
   P2    │ Color tagging                 │ 3-4 hrs  │ Studio workflow standard
   P2    │ Search/filter bar             │ 2-3 hrs  │ Useful with 20+ channels
   P3    │ Fullscreen mode               │ < 1 hr   │ Common studio setup
   P3    │ Web UI (tablet)               │ weeks    │ Tablet control, big differentiator
   P3    │ Headless + HTTP API           │ 1 wk     │ Broadcast/theatre integration
   P3    │ Non-exclusive solo/PFL mode   │ medium   │ Needs usb.rs's exclusive-solo logic touched — see §10
```

**P0/P1** = all done. **P2** = usability improvements for power users —
the next open tier, untouched by the 2026-09 work above (still real
gaps, not stale entries). **P3** = ambitious, unlocks new audiences, or
(the last row) scoped out of every pass so far for a specific,
documented reason rather than just not gotten to yet.

The Done items alone already make TuxMix the most versatile RME
controller on any platform — P2/P3 are about going further, not catching up.

---

## 8. Resize & scale — decisions (2026-09-02)

Recording the conclusion of the resize/scale thread so it doesn't get
re-litigated blind:

- **Model: fixed geometry + scroll, manual zoom only.** After trying every
  resize-driven scaling (unbounded = huge strips; a cap = "rescale plateau";
  shrink-to-fit = tiny controls), the chosen behaviour is the pro standard:
  strips keep a fixed, legible size; a window too narrow for a row scrolls
  horizontally, too short scrolls vertically; and zoom is an explicit,
  sticky user action — Ctrl+molette, Ctrl+=/Ctrl+- and Ctrl+0
  (`ZoomIn`/`ZoomOut`/`ZoomReset` → `zoom`, bounded by `SCALE_MIN`..`SCALE_MAX`).
  A window drag never touches `ui_scale`, so it's cheap and fluid by design.
- **`RESIZE_THROTTLE` (16 ms) kept**: it still coalesces `Resized` events in
  `apply_pending_resize` (a drag fires them faster than the display can
  present) so `window_width`/scroll decisions update ~once per frame instead
  of rebuilding on every single event.
- **Real fix for the empty space on the right** (kept from the adaptive era):
  strip-width bookkeeping counts *rendered* strips per pair (linked → 1,
  split → 2), not every channel — over-counting linked rows ~2× used to
  shrink everything and leave the gap.
- **Open (needs eyes + hardware):** whether narrow windows should shrink to
  `SCALE_MIN` before scrolling (current) or stop at a readable floor and
  give each row its own draggable horizontal scrollbar (TotalMix v2 shows a
  per-row scrollbar once a row overflows). Both are cheap to switch; pick
  after looking at a live `--mock` window drag on a real screen.

---

## 9. Bus/channel-strip visual redesign (2026-09-02) — palette + fader/meter/knob pass

First concrete pass at the "make it look like TotalMix" redesign, using
real sampled colors from the live 2026-08-30 screenshots (`Totalmix UI
Screenshots/`, now copied into the repo checkout itself — no NTFS mount
needed) rather than guessing. Verified live via the `run` skill (KDE
XWayland + `xdotool` + `spectacle`, same technique as the 2026-08-29
session), not just build+test.

**Palette (`theme.rs`)** — every color sampled by pixel-picking the real
screenshots (`python3`/PIL `getcolors()` on cropped regions, not eyeballed):
`BG_DEEP`→`#14171a`, `SURFACE`→`#384147` (a cool blue-gray strip card —
previously near-black, almost the same shade as the background, so cards
barely read as separate from the page), `BORDER`→`#4a545c`, `ACCENT`→`#d48354`
(a muted terracotta orange — TotalMix's own dominant "engaged" color,
used almost everywhere something is lit: stereo link, EQ on, route/
settings open, the submix picker, 48V/PAD). `MUTE_COLOR`→`#17bfcf` (cyan)
and `SOLO_COLOR`→ the same orange as `ACCENT` — this cyan/orange pairing
is TotalMix's own specific signature (confirmed via a clean zoomed crop
of its sidebar M/S/F buttons), previously red/amber here. `PHANTOM`
(48V) also moved to the same orange (real TotalMix's `+48V` pill is
orange, not red) — dropped the separate "danger red" in favor of
matching the reference. Left `MGREEN`/`MRED` (meter hot-zone gradient)
untouched — TotalMix's own ruler ticks use the same red-top/green-lower
convention, so these were already directionally right.

**Pan knob arc (`widgets/knob.rs`)** — added `Knob::arc_from_center: bool`,
a filled orange arc from 12 o'clock (the range's center/default position)
round to the current value, matching a confirmed live-screenshot detail
(the "L57" pan knob showing a gold arc swept toward the panned side).
Enabled for every *bipolar/centered* knob (Pan, Pitch, Width, EQ band
gain — all default to the middle of a symmetric range) and left off for
one-sided ranges with no meaningful center (Gain, EQ freq/Q, low-cut
freq) — inferred consistently rather than confirmed pixel-by-pixel for
every one of those sites, flagged here in case a future screenshot shows
otherwise for Width/Pitch specifically.

**Fader dB ticks (`widgets/fader.rs`)** — floor changed from -65 to -60
and the ticks now exactly match the real ruler's set: `0, -6, -10, -20,
-40, -60` (dropped the unlabeled +6 top tick to match what the reference
actually shows).

**Fader/meter/ruler reorder + a real layout bug fix (`widgets/fader.rs`,
`widgets/strip.rs`)** — the biggest structural change. TotalMix's real
layout is `[fader][ruler][meter]` left-to-right; ours had `[meter+ruler]
[fader]`. Reordering (`Fader::layout_x`, replacing the old `track_x`)
incidentally **fixed a real, live bug**, not just a cosmetic mismatch:
the old code centered the *track alone* on the canvas width and tucked
the meter/ruler to its left assuming there'd be room, but at the strip's
actual on-screen width (`STRIP_W=80`) that pushed the meter/ruler column
to a *negative* x — almost entirely clipped off the card. Confirmed via
live screenshot: the ruler's tick labels were rendering as stray
parenthesis-shaped fragments (only the rightmost curve of each digit
survived the clip). Centering the *whole three-part group* on the
canvas width instead fixes this unconditionally, not just for the
default strip width.

Reordering also exposed a second instance of the same class of bug: the
settings-gear/EQ/collapse buttons sit in a side column *next to* the
fader (`row![fader_widget, icon_col]`), eating into the same width
budget — with the meter now on the *right*, its two-digit ticks
("10"/"20"/"40"/"60") started rendering underneath those buttons instead
of off-canvas. **First fix attempt (wrong, corrected by the user):**
moved gear/EQ/collapse into a row *below* the fader instead, reasoning
(incorrectly) that a narrower crop of the reference showed them there.
The user caught this directly — a fuller zoom on an actual strip shows
the gear/EQ column sitting on the *right flank*, beside the fader/meter,
spanning roughly the fader's lower half, not underneath it. Reverted:
gear/EQ/collapse are back in `row![fader_widget, icon_col]` beside the
fader. The *actual* fix for the width collision was widening `STRIP_W`
80→96 (see its own doc comment) — the real shortfall was that 80px never
had room for `[track+ruler+meter]` *and* a side icon column together at
these widget sizes, regardless of which side anything was on; moving
things to a new row had just been treating the symptom.

**Verified live**: QUICK and MIXER views both screenshotted after each
change (`--mock`, KDE XWayland via `env -u WAYLAND_DISPLAY DISPLAY=:0`).
Confirmed: strip cards now read as visibly separate blue-gray panels
against the near-black page; the fader's dB ruler shows full two-digit
labels with no clipping/occlusion; pan knobs render (arc is zero-length
and invisible at the default centered value, as expected — not yet
visually confirmed with a knob actually turned off-center); gear/EQ/
collapse column sits cleanly beside the fader on every strip, at the
wider `STRIP_W`, with no clipping. `cargo test -p tuxmix-gui`: 27/27
throughout, including after the revert.

**Explicitly deferred, not attempted this pass** (scope was "get the
fader/meter/knob structure and palette right first," per the user's own
framing of Bus design as the starting point):
- The real TotalMix meter is a **monochrome amber peak-hold line + small
  decaying marker**, not a filled green→red bar — kept our own gradient
  fill since it's arguably more informative and the peak-hold mechanic is
  a real chunk of new interaction/animation state, not a palette tweak.
- **Mute-by-solo vs. explicit-mute** visual distinction (real TotalMix
  shows an implicitly-muted-via-another-channel's-solo button as an
  *outlined* cyan badge, vs. a *solid-filled* badge for an explicit press)
  — noticed in the same live screenshot the M/S colors came from, not
  implemented; would need a new "why is this muted" concept in the data
  model, not just a color swap.
- Didn't re-verify Mute/Solo *active* colors with an actual click in this
  session — interactive `xdotool` clicks on the running mock instance hit
  coordinate drift (clicks landed on the wrong strip/control repeatedly,
  possibly a HiDPI scaling mismatch between the screenshot pixel grid and
  the window's own coordinate space) and cost more time than the check
  was worth; the colors themselves are exercised by nothing but the
  `theme.rs` constant values, so this is a "should look right" not a
  "confirmed via screenshot" for the active states specifically (unlike
  the palette/knob-arc/layout fixes above, all of which *were* screenshot-
  confirmed).
- Matrix view and Quick view weren't given their own pass beyond
  inheriting the shared `strip()`/`fader()`/`knob()` widget changes.

**Collapsed-strip redesign, same session, right after the above.** User
flagged that the collapsed/narrow strip state should also match TotalMix
("regarde les Bus collapsé pour comprendre"). Pixel-measured a live
collapsed strip in the reference (`Screenshot 2026-08-30 124715.png`):
narrow strips there are ~29px against ~75px full strips (a ~0.39 ratio)
— ours were 60/80=0.75, roughly double the real proportion, and the name
was plain horizontal text (fits fine at that width, but not at a
TotalMix-accurate narrower one). Two changes in `widgets/strip.rs`:

- `COLLAPSED_W` 60→44 (keeping the same ~0.39-ish ratio against the now-
  wider `STRIP_W=96`, capped from going narrower only by the existing
  `vu_meter` widget's own fixed width — matching TotalMix's exact ratio
  would need a narrower meter too, not attempted this pass).
- New `RotatedLabel` canvas widget (`rotated_label()`) — the collapsed
  strip's name is now rotated -90° (reads bottom-to-top), matching the
  reference exactly; a plain `text()` doesn't fit at 44px width for
  most channel names and iced's `text()` has no rotation of its own, so
  this is a small dedicated `canvas::Program` using `Frame::rotate`.
  `COLLAPSED_METER_H`'s tuning offset (76→30) was re-derived to
  compensate for the taller name canvas, same "measure a collapsed and
  full strip side by side" methodology as the original number.

Verified live: rotated name renders correctly ("IN3/4" reading bottom-
to-top, centered), collapsed strip visibly narrower and much closer to
the reference proportion, collapsed/full strip heights still closely
matched (a few px off, same tolerance as the pre-existing tuning).
`cargo test -p tuxmix-gui`: 27/27.

**Output-strip height parity — same session, next user catch.** *"je
crois que les Bus ont pas tous la même hauteur et largeur, et écart
entre eux, alors qu'il le faudrait comme sur totalmix nn ?"* Checked all
three (width, height, gap) rather than assuming: width and the gap
between cards were already uniform (`full_width()` returns the same
`STRIP_W` for every channel kind, and every row-building site in
`app.rs` uses the same unscaled `theme::SPACE_MD` — confirmed via pixel
measurement after ruling out a red herring: per-channel-type background
tinting was throwing off a naive brightness-threshold column scan,
making gaps look inconsistent when they weren't). Height was the one
real bug: Output strips skipped the pan-knob row entirely (`if
!matches!(cid, ChannelId::Output(_))`), making them measurably shorter
than Input/Playback strips (~257px vs ~307px in a live screenshot).

The real TotalMix reference (`Screenshot 2026-08-30 124744.png`,
Hardware Outputs section) shows every output strip *with* a knob in
that exact spot, labeled "C" same as an input's pan. Checked what that
knob actually is before assuming it's literally pan: `RmeDevice::
set_pan`'s signature is `(channel, output)` — built for routing a
channel's signal *into* a submix, meaningless for an output channel
itself — and neither `tuxmix-core` nor `tuxmix-usb`'s protocol layer
(`tuxmix-usb/src/{device,protocol}.rs`) has anything resembling an
output-master **balance** register, which is what that knob almost
certainly really is on real hardware. Rather than fake a knob that
would silently do nothing, `widgets/strip.rs::full_strip` now always
pushes the pan row, but for `ChannelId::Output` it's an empty
`iced::widget::Space` sized off the knob's own real footprint
(new `widgets/knob.rs::BOX_SIZE` constant, `pub(crate)`, replacing a
second hand-copied `DIAMETER + MARGIN * 2.0` — exists specifically so
this spacer can't drift out of sync with the real knob's size) — height
parity now, honest about not having a working control there yet.

**Flagged, not implemented — needs a future session on the protocol
level, not just the GUI:** confirm against real hardware / the sibling
`babyface-pro-linux` protocol docs whether the Babyface Pro FS actually
exposes an output-balance register at all before building a real control
for this slot. Until then this stays a blank spacer, not a fake knob.

Verified live (resized to 1200px tall to see all three sections at
once): Hardware Outputs cards now visibly match Input/Playback height
almost exactly (a live-screenshot pixel measurement still showed ~16px
off, but a direct crop-by-crop visual comparison of the two cards'
bottom edges shows them landing at the same relative position — the
16px reading is most likely leftover measurement noise from the same
per-type-tint issue as the gap check above, not a real residual gap).
`cargo build --workspace` + `cargo test -p tuxmix-gui`: 27/27.

**Meter/fader order — corrected back, same session, 4th user catch.**
User: *"c pas plutôt le VU meter qui est à gauche et le fader qui est au
centre... les indicateurs de dB en chiffres sont sur le VU lui-même et
les '-' qui montrent les paliers sont partagés sur le VU et sur le fader
nn ?"* Section 9's own earlier entry ("Fader/meter/ruler reorder") had
put the meter on the *right* of the fader (`[fader][ruler][meter]`) —
wrong, and this time confirmed wrong with hard evidence rather than
another crop guess: an 8x zoom on a live strip (`crop_ruler_full_height.
png`, cropping `(0,180)`-`(45,510)` from `Screenshot 2026-08-30
124744.png`) shows an actual **solid green meter-fill segment** sitting
low in the numbers/ruler column, immediately left of the fader rail —
unambiguous proof that column is a real, live VU meter, not just static
tick labels, and that it sits on the strip's *left*, with the fader to
its right. Exactly matches the user's description: dB numbers printed
on the meter itself, tick dashes shared between the meter and the fader
rail immediately next to it.

Reverted `Fader::layout_x` (`widgets/fader.rs`) to put the meter+ruler
group first (left) and the track second (right) — the mirror image of
what section 9's entry above describes, keeping the *actual* fix from
that entry (centering the whole 3-part group on `bounds_width`, not just
the track alone, so nothing clips regardless of which side anything is
on). `is_over_track`'s boundary check flipped to match (track-clickable
zone is now everything *right* of the meter, not everything left of it).
No `widgets/strip.rs` changes needed — the icon column already sits as
the fader row's trailing sibling, so `[meter][fader][icons]` falls out
automatically once the canvas's own internal order is fixed.

**Not resolved, still an open question**: the reference also shows a
separate thin orange peak-hold line + decaying marker further right,
between the fader and the T/gear/EQ column (visible in the same 8x zoom)
— unclear whether the user considers that part of "the VU meter" too, or
a distinct element. Not implemented either way this pass (already
tracked as the deferred "real TotalMix meter is a monochrome peak-hold
line" item above) — flagging so the *order* fix isn't mistaken for
having also resolved that separate, still-open item.

Verified live: `cargo test -p tuxmix-gui` 27/27, and a screenshot
confirms the meter (with its own dB numbers) now renders left of the
fader on every strip.

**Numbers overlaid on the meter, not beside it — 5th user catch, same
session, immediately after.** User: *"ça a tout décalé sur la droite...
il faudrait que les indications de niveau en dB soient superposés au VU
meter."* Root cause: `draw_meter` drew a slim 7px pill anchored to the
meter rect's own left edge, and `draw_ruler` drew its numbers *beside*
that pill (in the same 30px-wide rect, but their own lane to its right)
— so the combined column was sized for "pill width + gap + label width"
added together, wider than it needed to be, pushing the fader (and
everything after it) further right than the reference. The file's own
`METER_RULER_W` doc comment already *claimed* "the meter is a
translucent wash... ruler ticks drawn on top of it" — true of the
design intent, not of what the code actually did; the pill-beside-
numbers layout must have drifted in at some earlier point without that
comment being corrected.

Fixed both functions to match the comment's own (correct) description:
`draw_meter`'s fill now spans the *entire* rect width (`FILL_ALPHA`
constant, 0.55, added so the translucent color doesn't blot out text
drawn on top of it), `draw_ruler`'s numbers are now centered in that
same rect instead of offset into their own lane, and the tick dash moved
to the rect's own right edge (immediately before the fader track begins
— the "shared between meter and fader" position the user described).
`METER_RULER_W` narrowed 30→22 and `GAP` 6→4 now that the column only
needs to fit a 2-digit label, not a pill-plus-label combination —
`METER_PILL_W` became unused and was deleted rather than left as dead
code.

Verified live: `cargo test -p tuxmix-gui` 27/27, and a screenshot
confirms the "0/6/10/20/40/60" labels now render directly on the green/
red meter fill (legible, verified via a 4x zoom crop) with the fader
sitting noticeably closer to it than before — no more dead gap between
meter and fader.

**Meter narrowed further — 6th user catch, right after.** *"il faut que
les VU soient plus fins (moins larges)."* `METER_RULER_W` 22→17 —
tighter than what the overlay fix alone needed, since that fix's own
value (22) was still sized with some of the old pill-plus-label slack
left in it. 17px is the tightest this goes before actually clipping a
2-digit label at `theme::TEXT_MICRO`, confirmed via a live 5x zoom crop
(digits sit right up against the column edge but stay fully rendered).
Verified: `cargo test -p tuxmix-gui` 27/27.

**Pan knob drag color + Output balance knob — two independent fixes,
same message from the user.**

1. *"Quand on bouge le potard du pan ca s'allume en blanc, ca fait
   qu'on voit plus rien."* `widgets/knob.rs`'s `draw()` flipped the
   face to near-white (`0xf0f1f4`) while dragging, mirroring the fader
   cap's own drag-lit look — but a knob is small enough that the label
   text fills most of the face, so the flip blew the label away
   entirely, and the tick/arc/label all had their own compensating
   "go dark instead" branches bolted on to cope. Replaced with one
   subtle change instead of two opposing ones: face lightens by a small
   blend (`theme::blend(SURFACE, WHITE, 0.18)`, new `DRAG_LIGHTEN`
   constant) rather than flipping to near-white, so it stays dark
   enough that the tick/arc/label never need a dragging-only color of
   their own — removed all three of those branches, one visual state to
   reason about instead of two. `theme::blend` made `pub(crate)` (was
   private) so `widgets/knob.rs` could reuse it instead of duplicating
   the lerp math a second time.

2. *"sur les hardware outputs ya pas le potard de pan sur chaque bus."*
   The empty `Space` spacer added in the height-parity fix above (see
   its own entry) technically matched TotalMix's *height*, but the user
   caught that a blank gap doesn't read as "control not built yet" the
   way an actually-present, visibly-inert knob does. Added
   `Knob::interactive: bool` — when `false`, `update()` returns `None`
   immediately (before the `match`) so all mouse handling is genuinely
   unreachable, `mouse_interaction()` stays `Idle`, and `draw()` dims
   the border/tick/label to 40% alpha and skips the arc entirely (no
   real value to point at). Output strips now get a real `Knob` in that
   slot — same "C" label TotalMix shows, visibly dimmed, `on_change`/
   `on_reset` wired to `unreachable!()` since `interactive: false`
   makes them provably uncallable rather than silent no-ops. The
   now-unused `knob::BOX_SIZE`/`Space` plumbing from the earlier fix was
   removed along with it (`BOX_SIZE` reverted from `pub(crate)` back to
   private — nothing outside `knob.rs` needs it anymore).

Verified live: `cargo test -p tuxmix-gui` 27/27; a drag on AN1/2's pan
knob screenshotted mid-drag shows a legible "C" on a gently-lightened
(not blown-out) face; Hardware Outputs strips all show a dimmed pan
knob in the same spot Input/Playback strips show a working one.

**Collapse icon: chevron → "—".** User: *"pour faire un 'moins'?"*, then
*"c'est pas mieux un '—' plutôt ?"* Swapped the full strip's collapse
button (`widgets/strip.rs`'s `icon_col`) from "▼" to a plain hyphen
first, then to an em dash (U+2014) at the user's follow-up — reads as a
deliberate "minus" mark rather than a stray dash-shaped artifact at this
size. `TEXT_SM` (was `TEXT_MICRO`, too small for either glyph to read
clearly). Pairs with the collapsed strip's own "+" expand button
(unchanged). Verified via a 6x zoom crop each time. `cargo test
-p tuxmix-gui` 27/27.

**Collapse button relocated next to the dB readout, plain "-" again —
and a real layout bug found and fixed along the way.** User: *"il
faudrait remettre - plutôt... et le mettre plus bas, à côté du display
de la valeur du volume en dB comme sur les screens de totalmix."*
Confirmed against the reference: TotalMix shows "0.0" then a small "-"
pill on the *same row*, near the bottom of the strip — not up in the
gear/EQ icon column. Moved the collapse trigger out of `icon_col`
entirely into its own row alongside the dB display (`row![db_display,
Space::Fill, collapse_btn]`), reverted the glyph back to a plain "-"
now that it's sitting in the exact spot/shape the reference uses.

**Real bug, not just a relocation:** the first version of this button
used `centered_label("-", ...)` with no explicit `.width()`/`.height()`
pinned on the surrounding `button()` — every *other* `centered_label`
button in this file pins that down explicitly, because `centered_label`
wraps its text in `container(...).center(Length::Fill)`, which needs a
bounded parent to fill. Without that pin, the result wasn't just a
mis-sized button — **every strip in the app rendered as a blank card**
(section headers still showed, since those are separate from strip
building). Confirmed live in both QUICK and MIXER views, and bisected
by temporarily short-circuiting pieces of the new row until the exact
line was isolated, rather than guessing. Fixed by using a plain
`text("-")` instead of `centered_label` for this specific button — it's
meant to size to its own content anyway (pill-style, like the route/
LOOP buttons elsewhere on the strip), not fill a fixed box the way the
gear/EQ icon buttons do.

**Lesson**: `centered_label` is only safe inside a button/container that
gives it an explicit, bounded size — every future use needs that same
pin, or reach for a plain `text()` instead when the button should size
to its content. Verified: `cargo test -p tuxmix-gui` 27/27, and a fresh
screenshot after the fix shows strips rendering normally again with the
"-" sitting next to "0.0 dB" at the bottom of each strip.

---

## 10. Right sidebar ("control strip") — 2026-09-03

TotalMix's right-hand panel: device chip, Undo/Redo, an M/S/F row, "FX
show %", an Options panel (routing/meters/show/2-row/solo-mode), a
Snapshots panel (Mix 1-8 + store), a Groups panel (4 mute/solo/fader
groups + edit/clear), a Mixer Layout panel (Layout 1-6 + store,
all/submix). Full scope, functions included — user chose "tout d'un
coup" over phasing it, after confirming: (1) the M/S/F row and several
Options rows would be visual skeleton only (no real TotalMix semantics
to confirm from a static screenshot — see below), (2) two Options rows
("routing: free", "meters: RMS") don't map to this app's architecture
at all and should render disabled/dimmed, same treatment as the Output
strip's inert balance knob.

New files: `tuxmix-gui/src/sidebar.rs` (all sidebar rendering — mirrors
the existing `matrix.rs` precedent of a self-contained view region
getting its own module) and `tuxmix-gui/src/layouts.rs` (Mixer Layout
persistence, mirroring `scenes.rs`'s own file-per-slot pattern —
`~/.local/share/tuxmix/layouts/Layout N.json`, plain serde since
`ChannelId` already derives `Serialize`/`Deserialize`; needed adding
`serde_json` as a direct `tuxmix-gui` dependency, previously only
pulled in transitively through `tuxmix-core`). `app.rs::view()` changed
from `column![top, content]` to `column![top, row![content, sidebar::
sidebar(state)]]`.

**What's real, and what it's built on:**
- **Snapshots** — genuinely new work only in the sense of wiring; the
  underlying mechanism is the *existing* scene save/load
  (`scenes.rs::save_scene_file`/`load_scene_file`,
  `RmeDevice::capture_scene`/`apply_scene`), just 8 fixed slot names
  ("Mix 1".."Mix 8") instead of a user-typed one.
- **Undo/Redo** — `Vec<Scene>` stacks (`TuxMix::undo_stack`/
  `redo_stack`, capped at 50), using the same capture/apply pair.
  `is_undoable()` (a blacklist of UI-only messages, defaulting to
  "capture" for anything not explicitly excluded) decides which
  messages push a pre-action snapshot at the very top of `update()`,
  before the big `match`. Fader drags snapshot once, on `FaderPressed`
  (not on every `VolumeChanged` during the drag — that would flood the
  stack with one entry per mouse-move). Known, accepted gap: knob-driven
  values (pan, gain, trim, EQ params) have no distinct "drag start"
  message the way faders do, so a knob drag pushes one snapshot per
  tick rather than one per gesture. Also known: `Scene` only captures
  *device* state, so sidebar-only concepts (group membership, which
  snapshot/layout slot is selected, panel collapse) aren't touched by
  undo/redo at all — `is_undoable` excludes their messages not just to
  reduce noise but because capturing around them would be a no-op.
- **Groups** — `sidebar::Group { members: Vec<ChannelId>, mute_linked,
  solo_linked, fader_linked }`, 4 of them in `TuxMix::groups`.
  Membership assignment reuses the *existing* multi-select
  (`state.selected`, Ctrl/Shift-click) as the picker: `edit` toggles
  `group_editing`, then clicking a group's `M1`/`S1`/`1` cell assigns
  the current selection as that group's members and engages that link.
  Propagation is a **generalization of code that already existed** —
  `apply_grouped_volume`/`apply_grouped_pan` already did relative-delta
  multi-select propagation before this session; the Mute/Solo handlers
  did absolute (non-delta) multi-select propagation. New shared
  `propagation_set(state, cid, link)` unions "multi-selected, if `cid`
  is part of one" with "member of a `link`-engaged group `cid` belongs
  to," and all four handlers (Mute, Solo, `apply_grouped_volume`,
  `apply_grouped_pan`) now go through it — meaning fader-linked groups
  get the *real* relative-delta behavior TotalMix has, not a simplified
  lockstep fallback (the original implementation plan assumed lockstep
  would be needed; the existing selection-delta code turned out to be
  directly reusable once generalized).
- **Mixer Layout** — a layout is just `TuxMix::collapsed` (which strips
  are collapsed; no strip-reordering exists yet, so that's the whole
  story), persisted via `layouts.rs`. Recall clears `collapse_anim`
  too, so a stale in-flight collapse/expand animation can't fight the
  bulk-applied target state.

**What's deliberately skeleton** (per the user's own framing —
built to match the reference shape, not wired to guessed-at behavior):
the M/S/F row (no `on_press` at all — S shown lit, M cyan-bordered,
purely as a static visual matching the reference's own screenshot, not
read from any state), "FX show %" (fully static — no FX/reverb/echo
processing exists in this app), and three Options-panel pairs (`show:
names/trim`, `2 row/2 row in`, `solo/pfl mode: excl. solo/live`, plus
the Mixer Layout panel's own `all/submix` row) — these DO respond to
clicks (toggle which side is highlighted, `sidebar::SkeletonPairs`) so
they don't read as dead buttons, they just don't change anything else.
`solo/pfl mode` specifically was scoped to skeleton rather than real
because real non-exclusive solo would mean touching `usb.rs`'s
hardcoded exclusive-solo logic (`usb.rs:603-618`) — the kind of
hardware-adjacent backend change this project has repeatedly flagged
and scoped into its own dedicated session rather than folding into a
GUI pass (see the 2026-08-29 stereo-link-migration entry above for the
same caution applied to a different feature).

**A real bug in the first draft, caught by inspection before it shipped
further**: `segmented_row` (the shared 2-way toggle row builder) always
derives the right side's highlight as `!left_active` — correct for a
genuine exclusive pair, wrong for "both sides are simply off," which is
what the `meters: post fx / RMS` row needed (both disabled). Passing
`left_active: false` there lit "RMS" instead of leaving both dim,
confirmed via a live screenshot before being fixed with a dedicated
`disabled_segmented_row` (40% text alpha, no `on_press` on either
side, same dim treatment as the Output strip's inert balance knob).

**Verification — mixed, and said so rather than overclaiming.**
`cargo build --workspace` + `cargo test --workspace`: 133/133 (10 new
tests added directly against `app::update()` — undo/redo revert+reapply
+ redo-cleared-on-new-action, UI-only messages don't grow the undo
stack, group mute/solo/fader propagation including a negative case
(solo-link doesn't leak into mute), group clear, layout recall).
Visually confirmed live (`--mock`, resized to see all four panels at
once) that the whole sidebar renders correctly against the reference
crop, and that the `disabled_segmented_row` fix actually looks dim in
practice, not just in code.

**Whole-sidebar collapse ("rabattable"), same session, right after.**
User wanted the sidebar itself foldable — distinct from the existing
per-panel "−" headers (`sidebar_panels_open`), which only collapse
content *within* an expanded sidebar. New `TuxMix::sidebar_open: bool`
(default `true`) + `Message::ToggleSidebar`. `sidebar::sidebar()`
branches early: collapsed renders just a `COLLAPSED_WIDTH` (22px) rail
with a "‹" expand button — not nothing, which would leave no way back
— expanded gets a "›" collapse button as its own first row, above the
device chip. Verified live both ways: screenshotted the real default
(expanded, confirmed the new "›" button renders), then temporarily
flipped the `new()` default to `false` in code, rebuilt, and
screenshotted again to confirm the collapsed rail actually reclaims the
width and shows the "‹" button correctly — reverted the default
immediately after. Also added a unit test (`toggle_sidebar_flips_and_
is_not_undoable`) following this session's own pivot to testing
`update()` directly rather than fighting synthetic clicks (see below).
`cargo test --workspace`: 134/134.

**Top bar decluttered — the device chip was a straight duplicate, the
rest wasn't.** User asked whether the top bar's own elements were still
needed now that the sidebar exists. Checked rather than assuming either
"yes, keep everything" or "no, remove everything": the top bar has 5
things — the device identity chip, the Quick/Mixer/Matrix view tabs, and
a "session" toolbar (Scene name/Save/load picker, Submix picker, Clock
Source button). Of those, only the **device chip** is a genuine, content-
identical duplicate of the sidebar's own `sidebar::device_chip`. The
other four have no sidebar equivalent at all: the view tabs are core
navigation; the Submix picker selects which of the 6 output buses is
being edited (the sidebar's `routing: submix` in Options is a fixed
architecture readout, not a per-bus selector); the Clock Source button
opens the existing clock/sample-rate/SPDIF drawer; and Scene Save/Load
is a genuinely different feature from the new Snapshots panel — arbitrary
user-named presets vs. TotalMix's own fixed 8 numbered slots, not a
subset of it.

Removed just the device chip from `top_bar` (`app.rs`) — but it carried
information (the connected/simulated status dot + label) the sidebar's
own chip didn't have yet, so that moved over too rather than being lost:
`sidebar::device_chip` now shows the same "● Babyface Pro FS (mock) /
Simulated" the top bar used to. `theme::TEXT_LG` (the "device name gets
slight emphasis" type-scale tier) moved with it rather than being
deleted as dead code — same size, same purpose, just relocated, keeping
the 6-tier type scale's own design intact (`GUI-NOTES.md`'s type-scale
section is explicit that it's meant to be a complete, named vocabulary,
not a formula with gaps in it). Net effect: the top bar is shorter (one
fewer chip, and it was already the one flagged for overflow risk on
narrow windows back in the 2026-08-29 audit — this should help that too,
not just declutter), the sidebar's own device chip does slightly more
work, nothing was actually lost.

Verified: `cargo build --workspace` + `cargo test --workspace` 134/134,
and a live screenshot confirms the top bar now reads as title + tabs +
session tools with no duplicate identity chip, while the sidebar's own
chip correctly shows the status dot/label it absorbed.

**Two follow-up fixes, same day: device-chip overflow, and Scene
save/load merged into Snapshots.** (1) The sidebar's device chip
(absorbed from the top bar, above) overflowed its box in `--mock`: user
caught it directly ("le nom de la babyface ça dépasse de la case et
c'est sale comme ça"). Root cause: `model_name()` grows a `" (mock)"`
suffix for scene-compatibility checks (`mock.rs`), and that suffix
alone pushed `"Babyface Pro FS (mock)"` past the ~150px text budget
left in the 210px-wide sidebar chip once the status dot, dropdown
arrow, padding, and spacing are accounted for. Fixed by stripping the
suffix for *display only* (`strip_suffix(" (mock)")` in
`sidebar::device_chip` — `model_name()` itself is untouched, still used
verbatim for scene compatibility) since the status line right below
already says "Simulated," making the suffix redundant there anyway; the
name text also got an explicit `.width(Length::Fill)` so it's bounded
instead of able to overflow again for any future longer device name.
(2) User: now that Snapshots lives in the sidebar, fold the top bar's
separate Scene save/load chip into it — same underlying mechanism
(`save_scene_file`/`load_scene_file`), no reason for two homes. Checked
first that this was actually true rather than assumed: confirmed
`Message::SnapshotClicked`/`SnapshotStore` already call the exact same
`load_scene_file`/`save_scene_file` functions as the top bar's
`SceneLoad`/`SceneSave`, just with fixed `"Mix N"` names instead of a
free-form one — a real, not superficial, duplication. Moved the
text_input/Save button/load `pick_list` (unchanged `Message` variants:
`SceneNameChanged`, `SceneSave`, `SceneLoad`) into
`sidebar::snapshots_panel`, stacked vertically below the Mix 1-8 slots
behind a thin divider (the sidebar's 210px width doesn't fit the top
bar's horizontal layout), and removed them from `app.rs::top_bar`'s
`session` chip entirely, leaving just Submix + Clock Source there.
Verified: 134/134 tests, live screenshot confirms the top bar now only
has Submix/Clock, the sidebar's Snapshots panel has both the Mix 1-8
slots and the free-named save/load row beneath them, and the device
chip reads "Babyface Pro FS" cleanly with no overflow.

**Free-named Scene save/load removed outright, same day.** Right after
merging it into the Snapshots panel (above), user: "name save et load
tu peux supprimer, vu qu'on en a plus besoin" — the 8 fixed Mix 1-8
slots cover the need, no reason to keep the free-form variant at all.
Removed for real, not just hidden: the text_input/save/load block out
of `sidebar::snapshots_panel`; `Message::SceneNameChanged`/`SceneSave`/
`SceneLoad` and their `update()` handlers and `is_undoable()` blacklist
entries; `TuxMix::scene_name`/`scene_list` fields and their `new()`
init; the now-fully-unused `scenes::list_scene_files()` function
(deleted, not just unreferenced — nothing else called it, checked with
a repo-wide grep first). `load_scene_file`/`save_scene_file` stay —
Mix 1-8 still use them directly, untouched. 134/134 tests, clean
build (no dead-code warnings from the removal), live screenshot
confirms the Snapshots panel now ends cleanly at "store" after Mix 8.

**Device-chip font size, and M/S in the M/S/F row made real.** Two more
user catches, same day. (1) The device name at `TEXT_LG` (15px) still
read as too big for the sidebar's dense 210px column, even after the
overflow fix above — dropped to `TEXT_MD` (13px, the "default body
text" tier), which left `TEXT_LG` with zero remaining callers, so it
was deleted outright rather than kept as unused dead weight (per this
project's own stance on backwards-compat cruft). (2) The M/S/F row
(`sidebar::msf_row`) was deliberately built as pure visual skeleton
back when the sidebar first shipped — no `on_press` at all, since a
static reference screenshot couldn't confirm TotalMix's real semantics
there. User asked to make M and S real; asked back what exactly they
should do (real semantics still unconfirmed) rather than guess, via
`AskUserQuestion` — user picked "Mute/Solo globaux": **M** toggles
every channel's mute at once (all Input/Playback/Output channels;
lights when all are already muted, so a second press undoes the
first), **S** clears every currently-active solo (one-shot, not a
toggle — there's no sensible "solo everything," lights when at least
one channel is soloed so there's visibly something to clear). **F**
stays skeleton — nothing in this app corresponds to TotalMix's own
third button there either.

New `Message::GlobalMuteToggle`/`GlobalSoloClear`, handled in
`app.rs::update()` by iterating `all_channel_ids()` (a new helper:
every `ChannelId::Input`/`Playback`/`Output` the device currently
exposes) through the *existing* `set_channel_mute`/`set_channel_solo`
choke points — no new device-layer code, this is pure orchestration
like Groups was. Two new `pub(crate)` helpers
(`all_channels_muted`/`any_channel_soloed`, reading straight off
`RmeDevice::inputs()/playbacks()/outputs()`'s own `mute`/`solo` fields)
drive both the toggle direction and the buttons' lit state, shared
between `app.rs` (the handler) and `sidebar.rs` (the button styling).
Neither new message is undo-blacklisted — same as plain `Mute`/`Solo`,
a global mute/solo-clear is exactly as undoable as a per-channel one.
3 new unit tests (`update()`-driven, continuing this session's
click-testing-limitation workaround): mute-toggle mutes everything then
unmutes on a second press, solo-clear clears solos without touching
mute state, and mute-toggle is undoable. 137/137 tests, live screenshot
confirms the smaller device name and the row's baseline (unlit)
rendering; the toggle/clear behavior itself is verified by the new
unit tests rather than a synthetic click, per this sandbox's own
documented click-testing limitation.

**Global "S" made a real toggle, not one-way.** Right after M/S
shipped, user: "le S doit pouvoir toggle les anciens S nn ?" — a fair
catch, since `GlobalMuteToggle` was already symmetric (mute-all, then
unmute-all on a second press) but `GlobalSoloClear` was one-way
(clear, with no way back short of re-soloing channels by hand).
Renamed `Message::GlobalSoloClear` → `GlobalSoloToggle` and gave it a
memory: new `TuxMix::last_cleared_solos: Vec<ChannelId>`. First press
with something soloed clears every soloed channel and remembers
exactly which ones; a press with *nothing* currently soloed restores
solo on that remembered set instead (real "solo everything" has no
sane meaning, so restoring the prior set is the toggle's other
direction rather than that). Soloing something new between two presses
correctly replaces the remembered set rather than resurrecting a stale
one, since the handler always re-derives "what's soloed right now"
before deciding which branch to take. Caught and fixed a test bug
while adding coverage for this: a test using `Input(8)` alone expected
only that channel in the cleared set, but every input pair is
hardware-linked by default in mock (`mock.rs`'s own
`test_input_pair_linked_by_default_and_moves_both_channels`), so
soloing channel 8 mirrors onto channel 9 too — the test's assumption
was wrong, not the code; fixed the assertion to check set membership
instead of an exact channel list, and documented the linked-pair
behavior inline so it doesn't get re-discovered as a false bug later.
2 new tests (restore-after-clear, replace-stale-set-on-new-solo) plus
the existing clear test renamed to match — 139/139 total. Live
screenshot confirms baseline rendering unaffected (both buttons unlit
with nothing soloed, matching before).

**Global "M" reworked to match "S"'s precise-restore behavior, not just
blanket unmute-all.** Right after the S-toggle fix, user: "le M
centralisé ça marche comme ça, de la même manière que le S" — the
original `GlobalMuteToggle` was a toggle already, but a blunt one:
second press unmuted *everything*, even a channel that had been muted
independently (by hand, before the global press) and had nothing to do
with the global action. Rewrote it to the same shape as
`GlobalSoloToggle`: first press mutes only the channels that *aren't*
already muted and remembers exactly which ones it touched
(`TuxMix::last_globally_muted`); second press (once everything reads
muted) restores mute-off on exactly that remembered set, leaving any
independently-pre-muted channel untouched. New test
`global_mute_toggle_leaves_a_pre_muted_channel_muted_after_restoring`
covers the actual distinction (pre-mute one linked pair, global-mute
toggle twice, assert that pair is still muted while everything else
came back off) — the earlier, less precise test
(`..._mutes_everything_then_unmutes_on_second_press`) still passes
unchanged since it starts from a fully-unmuted baseline, where the old
and new logic happen to produce the same result. 140/140 tests, live
screenshot confirms baseline rendering unaffected.

**Matrix view: channel-type color coding, a bounded consistency pass —
not a full redesign.** After the hardware-validation audit wrapped up,
picked this up as the other flagged-but-deferred item ("Matrix view
and Quick view only inherited the shared widget changes, no dedicated
pass" — [[project_gui_tui_audit_2026_08]]). Checked Quick view first:
turned out to need nothing — it already renders via `strip::strip(...)`
directly (`app.rs::quick_view`, just scaled up 2x), so it inherited the
full redesign automatically, no separate work required. Matrix view
(`matrix.rs`) was the real gap: every column header rendered in flat
`TEXT_SEC` gray regardless of channel type, unlike every other view in
the app (Mixer strips, the sidebar) which color-codes by type. No
TotalMix reference screenshot of the actual Matrix/routing-grid view
exists in `Totalmix UI Screenshots/` (checked a sample before starting,
per this session's own hard rule about not inventing layout facts) —
so this was deliberately scoped to *safe, already-verified* colors
(`app::type_tag()` for inputs, `app::PB_TAG` for playbacks — the exact
same functions/constants Mixer strips already use) rather than a
structural redesign guessing at proportions with nothing to check
against. Verified live via `--mock`: AN1/AN2 read cyan (Mic), IN3/IN4
and AS1/AS2 orange (Instrument/Line), ADAT3-8 purple, every "PCM ..."
playback column teal — a real, immediately visible readability win
over the previous flat gray. 140/140 tests, clean build.

**Matrix view rebuilt from scratch against a real TotalMix screenshot,
superseding the "bounded consistency pass" above the same day.** User
shared an actual TotalMix Matrix-window screenshot right after that
color-coding pass shipped — revealing the whole structure was wrong,
not just the colors: real TotalMix has individual output *channels* as
columns (Out 1..12), individual input/playback *channels* as rows
(In 1..12, Pb 1..12), bare numeric dB cells (blank when unrouted, not
a fader), two-level headers (per-channel + per-pair-group), and a
separate master "Outputs" row — our version had output *pairs* as rows
and a tiny fader per cell, backwards on both axes. Confirmed before
rebuilding: no such reference screenshot existed in `Totalmix UI
Screenshots/` when the color-coding pass shipped (checked two samples,
found none), so that pass's own "no reference, so don't guess
structure" reasoning was sound at the time — this wasn't a mistake to
avoid, just new information arriving mid-stream.

Asked the user how far to take it (`AskUserQuestion`) rather than
assume "faithful" meant redoing the interaction model too — picked the
full rebuild. Rewrote `matrix.rs` entirely:
- **Row groups**: the two Mic-type inputs (AN1, AN2) are each their own
  physical jack, shown solo; every other input type is an inherent
  hardware pair (Instrument, Line, ADAT), shown as a 2-row group —
  derived from `ChannelType`, not guessed, and reuses `pair_bus_label`
  (made `pub(crate)`) for the combined name so the wording matches what
  Mixer strips already call a linked pair.
- **Playback groups**: one pair per hardware output bus, labeled with
  this app's own verified `OUT_LABELS` — not TotalMix's own
  instance-specific renaming in the reference screenshot (its "Main" is
  that user's own label for what this hardware's ALSA/USB surface
  actually calls "PH3/4"; copying it would have overridden a
  previously-verified fact with an unrelated screenshot's cosmetic
  choice).
- **Cells**: bare "-9.8"-style text, blank when the crosspoint is at
  (near-)zero, matching TotalMix leaving unrouted cells empty rather
  than printing "-inf" everywhere.
- **L/R column placement**: our own per-channel model stores one
  volume *per output pair*, not per individual physical output channel
  — matching real hardware, which (per `babyface.rs`'s own crosspoint
  comment) has no way to route a non-mono source differently into a
  pair's left vs right side at all. Each row's value is shown in
  whichever single column (left/right) that channel naturally feeds
  (`idx % 2`, the same convention `set_channel_volume` already uses
  everywhere), leaving the pair's other column blank for that row. The
  4 true-mono sources (AN1-4) are the one real exception — genuinely
  independent L/R — decoded on the fly from the same (volume, pan) pair
  the fader/pan knob already edit, so both of their columns show real,
  distinct values.
- **Master "Outputs" row**: each output channel's own master volume,
  visually separated by a divider from the crosspoint grid above it.

**Known, explicitly-flagged gap, not silently dropped**: cells are
display-only this pass — no click-to-type or scroll-to-adjust.
TotalMix's own editing gesture on a grid this dense is a real,
separate interaction-design question that deserves its own pass with
the user's input on the exact mechanism, not a rushed guess bolted onto
a structural rebuild already this large.

**Verified twice, mock and real hardware** (the card was still
connected from this same day's earlier audit): mock showed every
cell densely populated at first, which read as a possible bug — turned
out to be `InputChannel::new`'s own default (`volumes: vec![1.0;
outputs]`, i.e. mock ships with every crosspoint at unity into every
output, not a realistic sparse routing table). Re-checked against the
real card to be sure: AN1/AN2 correctly showed blank at the AN1/2 pair
(matching their `-∞ dB` Quick-view reading) while other pairs showed
real, pre-existing `-6.0` routes — confirming the density was real
hardware state, not a rendering bug, and that the natural-side L/R
column split was behaving correctly (alternating filled/blank columns
per row, as designed). One screenshot-capture mistake along the way:
`spectacle -a` grabbed an unrelated browser window instead of TuxMix
once (focus race after `windowactivate`) — caught immediately, the
image was discarded unread rather than analyzed, and the capture was
redone after explicitly confirming `getactivewindow` matched TuxMix
first. 140/140 tests, clean build (first try — the type-based
row-grouping and `pair_bus_label` reuse meant no surprises).

**Matrix cells made click-drag interactive, closing the gap flagged in
the rebuild above — same day.** User picked "clic-glisser vertical,
comme un mini-fader caché" over scroll-to-adjust (scroll was already
spoken for by the grid's own horizontal/vertical scrolling — a
scroll-on-cell gesture would fight it). Extended `widgets/fader.rs`'s
`Fader<Message>` with two new fields rather than a parallel widget:
`show_track: bool` (skips drawing the groove/cap entirely when
`false`, while every press/drag/release/wheel/double-click handler in
`canvas::Program::update` stays fully live — the whole canvas still
counts as "over track") and `label: Option<String>` (drawn centered via
the same `Frame::fill_text` the ruler ticks already use). Only one
other call site existed (`strip.rs`'s own strip fader) so extending the
struct instead of adding a new type was cheap — updated it with
`show_track: true, label: None` and nothing else about it changed.

Matrix cells now build a `Fader` with `show_track: false` and their own
bare dB text as `label` — a fully working drag hidden behind the
number, not a second visible control fighting the numeric display for
attention. Kept this view's own pre-existing convention (`on_press`/
`on_drag` write `Message::VolumeChanged` directly, not `strip.rs`'s
`FaderPressed`) — Matrix edits were never undo-tracked before this
pass either, and changing that is a separate decision from wiring up
the drag itself. Only the column a channel can actually reach is
interactive (`idx % 2`, matching `set_channel_volume`'s own left/right
convention); the other column of that pair — genuinely unreachable on
this hardware for every source except the 4 true-mono AN1-4 inputs —
stays a plain static cell, not a dead-but-visually-identical fader.
The master "Outputs" row got the same treatment for free (each output
channel's real master volume).

Caught and fixed one visual inconsistency before calling this done: the
Fader canvas sizes itself to the *track's* own width (`TRACK_W`, 26px)
when `show_meter` is `false`, narrower than a plain cell's 40px slot —
left bare, interactive cells looked like a different, unbordered kind
of thing next to their bordered static neighbors. Wrapped the fader in
a `container` matching `cell()`'s own size/border/background exactly.
**Known residual gap**: the click/drag *hit target* is still only the
inner ~26px canvas, not the full 40px visual cell (the container's
extra padding is click-through) — a real, if minor, target-size
mismatch, not chosen deliberately; left for a future pass rather than
reaching for a `Stack` to fix it (this codebase's own documented
click-handling scar tissue). 140/140 tests, clean build (first try),
live screenshot confirms consistent cell chrome. Not click-verified
for the actual drag gesture itself — this sandbox's synthetic-click
limitation applies here same as everywhere else — but the underlying
`Fader` press/drag/release mechanics are the exact same, already-proven
code path every strip fader already uses, just re-skinned.

**Real VU meter signal added for the ALSA backend — AN1/AN2 only, a
genuine correctness constraint, not a scope shortcut.** User: "il
faudrait qu'on mette le signal dans les VU meter". Before this, the
ALSA/kernel-driver backend's meters were 100% fake — the driver
exposes no meter register at all, unlike the USB backend, which
computes real peaks host-side from the raw isochronous stream it
already owns (`tuxmix-usb`'s `input_peaks()`). Confirmed the user
wanted the real thing (not a fake animation) and that it was worth
doing now despite being a genuinely different kind of work (a
real-time audio capture thread, not ALSA mixer controls).

Went to implement full input coverage and hit a real, not just
big-scope, blocker: the capture-channel-to-physical-input mapping is
**disputed inside the sibling repo's own documentation**.
`tools/usbdump/PROTOCOL.md` (the original RE) says capture words 0/1 =
AN1/2 (confirmed by an actual mic test), but words 2/3 are described
as *contextual* — IN3/4 at idle, or the PH3/4 output bus's loopback
signal if that's engaged, not a fixed channel at all — and the same
document explicitly flags an earlier "words 2/3 = AN3/AN4" reading as
wrong. `KERNEL-DRIVER.md` (newer, 2026-08-25) describes the tail end
differently again (words 12/13 = a fixed-gain playback tap, not
ADAT7/8). Asked the user how to handle this rather than guess — a
wrong mapping would show a level moving on the *wrong* input, worse
than no level at all. Scoped down to AN1/AN2 only, the one mapping
both documents and a live test agree on.

**Implementation**: new `tuxmix-core/src/capture_meter.rs`
(`alsa`-feature-gated) opens the card's own ALSA capture PCM directly
— just 2 channels requested, which (per the kernel driver's own
`babyface_capture_copy`, walking its channel map for `i in
0..channels_requested`) lands exactly on device words 0/1 without
needing to open all 12 and discard the rest. Runs its own thread
(`snd_pcm_readi` blocks) reading small 256-frame periods so `Drop` can
stop it quickly rather than being stuck in a long blocking read;
peaks accumulate in a `Mutex<[f32; 2]>`, drained (and reset) once per
poll, mirroring `tuxmix-usb`'s own draining convention exactly.
`BabyfacePro` now overrides `RmeDevice::meters()` (previously unused
by this backend — the default `None`), returning a full-length vec
with only indices 0/1 ever populated. `DeviceHandle::has_input_meters`
(app.rs) gained a per-channel sibling, `has_input_meter(idx)` — the
Mixer view's per-strip `meter_available` now checks the specific
channel instead of one blanket flag, so IN3/4 onward correctly keep
showing the dashed "N/A" meter treatment instead of a fabricated
silent reading.

**Verified against the real card** (still connected): launched
without `--mock`, confirmed no startup errors, and a zoomed screenshot
crop shows AN1/2's meter column rendering as a real (solid black,
currently-silent) meter while IN3/4's right next to it still shows the
dashed N/A pattern — the per-channel gate working exactly as designed.
Also confirmed the new background thread shuts down cleanly: killed
the process and checked `ps` immediately after — no lingering/zombie
process, meaning the `Drop`-triggered stop-flag-then-join shutdown
path works, not just the happy path. 140/140 tests, clean build (both
`cargo build -p tuxmix-core --features alsa` alone and the full
workspace) on the first real attempt — every `alsa` crate API guess
(`HwParams::any`, `Format::S32LE`, `PCM::state()`/`recover()`) landed
right without needing a second pass.

**Known, deliberately scoped gap**: IN3/4, AS1/2, ADAT3-8, and every
playback channel still read "N/A" on the ALSA backend — not a bug,
a direct consequence of the disputed/contextual mapping above.
Resolving it for real would need either empirical testing with an
actual signal plugged into each of those inputs, or reconciling
`PROTOCOL.md` against `KERNEL-DRIVER.md` at the driver-source level —
both out of scope for this pass, flagged rather than guessed past.

**Real crash in the new capture thread, caught by the user within
seconds of running it for real.** `thread '<unnamed>' panicked at
.../num/mod.rs:426:5: attempt to negate with overflow`. Root cause:
`capture_meter.rs`'s peak loop called `buf[...].abs()` on raw `i32`
audio samples — `i32::abs()` panics in debug builds on exactly
`i32::MIN`, a real bit pattern that showed up in practice within
seconds of real capture, not a theoretical edge case. Fixed with
`unsigned_abs()` (returns `u32`, has no such hole — `i32::MIN`'s
magnitude fits fine, just not as a same-signed `i32`), reworking the
per-buffer peak accumulator to `u32` throughout rather than patching
just the one call. While investigating, also added a real, separate
fix rather than declaring the panic fix sufficient and moving on:
`pcm.prepare()` alone doesn't start a capture stream collecting
samples the way a playback stream auto-starts on its first write —
without an explicit `pcm.start()`, `readi` was erroring immediately
every call (empty ring buffer), `recover()` "succeeding" (a legitimate
no-op from ALSA's own point of view), and the loop spinning as fast as
the CPU allowed instead of ever actually blocking on real audio.
Caught independently by checking CPU usage after the panic fix rather
than assuming a clean exit meant a clean fix — found ~70% CPU, then
ruled out it being new/caused by this session's own work at all by
comparing against `--mock` (which never touches ALSA capture and
showed the *same* ~70%, confirming this specific CPU level predates
today entirely and is a separate, out-of-scope characteristic — not
conflated with the actual bug being fixed). Verified the real fix by
running the app against the real card, unattended, for ~55 seconds
straight (`ps`-checked at 25s and 55s) — no panic, log stayed empty
both times. 140/140 tests, clean build.

**Real, pre-existing meter/ruler scale bug found by the user's own
sanity check ("t'es sûr que l'échelle est bonne ?"), same day.** Good
question to ask right after real signal started flowing for the first
time — this bug existed in `draw_meter`/`draw_ruler` before today, but
every real backend showed "N/A" dashes until this session's AN1/AN2
work, so it never had real data to expose it. Root cause:
`draw_meter`'s fill height was `track.height * l` — `l` being raw
*linear* amplitude (1.0 = 0 dBFS) — while `draw_ruler`'s dB gridlines
(and the fader track right next to the meter) are positioned on the
*tapered* curve (`db_to_t`/`vol_to_t`, the same power curve the fader
itself travels). Checked the actual numbers rather than eyeballing it:
a genuine -6 dBFS signal (linear amplitude 0.5) should top out right at
the ruler's "-6" gridline, but the old linear fill only reached 50% up
the column while `vol_to_t(0.5)` ≈ 0.63 — the fill was landing well
*below* where its own label said it was, and the gap widens further
down the scale (the whole point of a tapered curve is compressing the
quiet end). Fixed by filling to `track.height * vol_to_t(l)` instead —
now the meter and the ruler agree by construction, not by coincidence.

Also found, in the same investigation, a smaller **second** issue:
`draw_meter`'s fill track reserves a strip at the top for the clip LED
(`CLIP_H`+`CLIP_GAP`) that `draw_ruler`'s tick positions never
accounted for — a few-px offset stacked on top of the curve mismatch.
Extracted the inset into a named `meter_track()` helper and *tried*
applying it to both functions — but that would have fixed the meter/
ruler pairing at the cost of breaking the ruler/fader-cap pairing
instead (`draw_track`'s own cap position uses the full, uninset
canvas height, and was already correctly aligned with the ruler before
touching any of this). Reverted `draw_ruler` back to measuring off the
full rect deliberately, leaving that small, pre-existing gap alone
rather than trading one alignment bug for another under time pressure
— documented in both functions' own comments so it doesn't read as an
oversight later.

New test `meter_fill_curve_is_tapered_not_linear` locks in the fix
(asserts the tapered `t` differs from raw linear 0.5 by a real margin,
and that it matches `db_to_t` fed the same dB value the ruler itself
uses) — a case chosen specifically to fail against the old linear
code, not just any assertion. 141/141 tests, clean build, and a mock
screenshot with a genuinely non-zero meter reading (mock's own
synthetic level) confirms the fill still renders sensibly (green
mid-scale, red near the top with the clip LED lit) after the curve
change — not just "compiles."

**EQ frequency knobs were linear over a 3-decade range — same class of
bug as the meter, found by continuing the same audit lens.** After
fixing the meter's scale, kept looking for the same "wrong curve"
pattern elsewhere rather than treating that as a one-off. `Knob`'s
`value_to_t`/`t_to_value` are purely linear (`(value-lo)/(hi-lo)`) —
correct for pan/gain/Q/pitch/width/trim (already-additive quantities:
dB, percent, a linear position), but the EQ Band Freq and Low Cut Freq
knobs pass `range: (20.0, 20_000.0)` — three decades — through that
same linear map. A linear knob over 20 Hz-20 kHz squeezes the entire
bass/low-mid range (20 Hz-2 kHz, most of what EQ work actually targets)
into a sliver of the drag travel while the top octave alone eats
roughly a quarter of it — the standard, well-known reason every real
piece of audio software maps frequency controls logarithmically, never
linearly.

Added `Knob::log_scale: bool` rather than a second widget or a
special-cased branch scattered through call sites: `value_to_t`/
`t_to_value` switch to natural-log interpolation when set (falls back
to linear if `range`'s low end isn't strictly positive, rather than
taking `ln` of a non-positive number). Only 2 of the 8 `Knob{}`
call sites got `log_scale: true` (EQ Band Freq, Low Cut Freq); the
other 6 (pitch, width, gain, trim, Q, band gain, plus the 2 pan knobs
in `strip.rs` missed on the first pass and caught by the compiler)
got `log_scale: false` — correctly staying exactly as they were.
3 new tests, including one specifically checking the log-mapped
midpoint lands at the *geometric* mean (~632 Hz for 20-20,000 Hz), not
the arithmetic one (10,010 Hz) — the exact number that would still
pass if the fix silently degraded back to linear. 144/144 tests, clean
build (first try once the 2 missed `strip.rs` call sites were added —
the compiler caught both immediately via the new required field, no
silent gap possible), live screenshot confirms no crash/regression.

**Closed the Matrix cell hit-target gap flagged as a known residual —
same day, after the first commit landed.** `Fader`'s canvas used to be
hardcoded to `TRACK_W` (26px) whenever `show_meter: false`, even though
the Matrix view wraps it in a 40px `cell()`-sized container for visual
consistency — meaning about a third of every cell's visible width
looked clickable but wasn't. Added `Fader::compact_width: f32`
(ignored when `show_meter: true`, so `strip.rs`'s own fader — the only
other caller — just passes a dummy `0.0`), and `matrix.rs` now passes
`CELL_W` directly: the canvas *is* the full cell, so the wrapping
container's width/height are redundant with the canvas's own now, kept
only for the shared border/background styling. 144/144 tests, clean
build, live screenshot shows no visual regression (identical rendering
to before — this was a hit-testing fix, not a visual one).

**Hardware Output VU meters were reading wrong/zero for almost every
pair — found by continuing the same index-confusion audit that caught
the Matrix rebuild's own L/R placement earlier, applied to code that
predates this whole session.** `DeviceHandle::output_meters()`
power-sums every input/playback's contribution into each output, but
indexed `ch.volumes` — sized per *output pair* (`output_pair_count()`,
6 entries) — with the loop variable `o`, which actually ranges over
individual output *channels* (`outputs().len()`, 12, 2 per pair). Real
effect: every odd channel read a different, wrong pair's crosspoint
value instead of its own pair's; every channel whose pair index was
>= 6 (i.e. every pair past the first three: ADAT5/6, ADAT7/8, and
whichever pair happened to sit there) silently read a permanent zero
via `.get()`'s `None` fallback, regardless of actual routed audio.
Fixed by indexing with `o / 2` (the pair), the same convention
`set_channel_volume` already uses everywhere else for the identical
individual-channel-to-pair relationship.

Pulled the computation out into a free, pure `power_sum_output_meters`
function rather than leaving it as a `DeviceHandle` method, specifically
so it's testable with deterministic meter values — the mock backend's
own `input_meter`/`playback_meter` are randomized (`rand::thread_rng`),
so a test going through `DeviceHandle` itself could never assert an
exact number for either the bug or the fix. 2 new tests: one routes a
known signal into pair 2 only and confirms pairs 0/1 read exactly zero
while pair 2's two channels both read the full level; one specifically
exercises the old bug's out-of-bounds failure mode (a pair index past
a volumes array's own length) and confirms it stays a silent zero, not
a panic. 146/146 tests, clean build. Not screenshot-confirmed for the
live Hardware Outputs meters specifically — scrolling the Mixer view
down to them hit the same synthetic-input unreliability as every other
interaction test this session — but the fix targets the exact,
deterministically-reproduced bug scenario the two new tests assert
against, which is the stronger claim of the two anyway.

**Same Hardware Output meter bug existed in the TUI too — checked
rather than assumed, since it's a separate crate with its own
independent copy of the logic.** `tuxmix-tui` has its own `DeviceHandle`
(not shared with `tuxmix-gui`'s), and its `output_meters()` was a
byte-for-byte duplicate of the same buggy indexing. Ported the
identical fix: extracted `power_sum_output_meters` as a free, pure
function here too, fixed `o` → `o / 2`, added the same 2 deterministic
tests. 148/148 workspace tests. Not live-verified in an actual
terminal — this sandbox's bash tool has no real TTY, and a ratatui app
fails at terminal setup without one (`Os { code: 6, ... "No such
device or address" }`, an environment limitation, not a code issue);
the logic-level tests are the verification here, same reasoning as
every other test-only-verified fix this session.

**TUI Matrix view rebuilt to match the GUI's own axes — checked and
confirmed, not assumed, then rebuilt with the user's explicit "full
rebuild" choice.** `tuxmix-tui`'s `render_matrix` had the identical
backwards structure the GUI had before its own fix: rows were output
*pairs* (`OUT_LABELS`, 6), columns were input/playback channels
(capped at 8 for terminal width). Asked how to handle it given the
terminal-width constraint (full rebuild vs. a pair-granularity
compromise vs. leave it) — user picked the full rebuild, same axes as
real TotalMix and the GUI's own rebuild: individual output *channels*
as columns, individual input/playback *channels* as rows, with the
same row-grouping rule (`matrix_input_groups`, Mic-type solo/everything
else paired) and pair-label combining (`matrix_pair_label`) ported
over as this crate's own copies (no shared code between the GUI and
TUI binaries).

Since a terminal is rarely wide enough for all 12 output columns at
once (unlike the GUI's scrollable canvas), added real horizontal
scrolling: `matrix_col: usize` state in `run()`'s loop, Left/Right
guarded to only scroll while the Matrix view is showing (`KeyCode::Left
if show_matrix`, ahead of the plain `KeyCode::Left` arm that still
drives normal channel navigation everywhere else — first-match-wins
guard ordering, not a full key-interception branch, so nothing else
about existing key handling changed). `render_matrix` clamps the
requested offset against the *actual* visible column count computed
from the real terminal width at render time, so a stale/over-scrolled
offset can never go out of range even across a live window resize.
One deliberate simplification vs. the GUI, called out in the function's
own doc comment: every row (including the 4 true-mono AN1-4 inputs that
the GUI can show independent L/R values for via pan) shows on a single
fixed side per pair — not worth a second numeric column pair's width
cost for a first terminal implementation.

3 new tests (row-grouping split, pair-label combining, cell-text
formatting) plus the existing output-meter tests already covered the
shared `o/2` pair-index math. Live-verified for real this time — this
sandbox has real terminal emulators (alacritty) on the X display, so
launched one, confirmed the full un-scrolled grid renders correctly
(all 12 columns, correct row groups, correct alternating natural-side
cells), resized the window narrower, confirmed it correctly reports
"cols 1-9 of 12," then scrolled right 3 times and confirmed "cols
4-12 of 12" with the right cells shifting — the actual interactive
behavior working live, not just unit-tested logic. 151/151 tests,
clean build.

**Same log-scale class of bug, third occurrence, in the TUI's discrete
frequency stepping.** After fixing the GUI knob's drag curve, checked
whether the TUI's keyboard-driven EQ freq/low-cut editor (`Left`/
`Right`/`PgUp`/`PgDn` in `adjust_eq_field`) had the analogous issue —
it did, just manifesting differently: a *fixed additive* step (10 Hz
fine, 100 Hz coarse) across the same 20 Hz-20 kHz range meant reaching
20 kHz from 20 Hz took ~1800 fine presses or 180 coarse ones, while the
low end (where musically-relevant precision actually matters) already
had plenty of resolution at that same fixed step. Same root cause as
the knob (linear stepping over a multiplicative range), opposite
symptom (too slow instead of too imprecise) — replaced with a new
`step_freq_hz` helper that steps *multiplicatively* (~5%/press fine,
~25% coarse), covering the same 3 decades in roughly 140/30 presses
instead, and feeling like a constant amount of adjustment at any point
in the range rather than speeding up disproportionately as the value
grows.

3 new tests (near-constant percentage move at both ends of the range,
reaches 20 kHz in well under 100 coarse presses, stays in bounds).
Live-verified in a real alacritty window (now an established technique
for this crate, not a one-off): opened the EQ editor for AN1, pressed
Right 5 times on Band 1 Freq, watched 1000 Hz → 1277 Hz — matches
1000×1.05⁵≈1276 (small per-step rounding, expected) almost exactly,
confirming the live behavior matches the tested math, not just that
both happen to compile. 154/154 tests, clean build.

**Sensitivity wired to a mechanism that was already fully implemented
and hardware-verified — nothing new needed on the protocol side.**
Before assuming a real capture campaign was needed to finish Clock
Source/Sensitivity, checked `babyface-pro-linux`'s own `PROTOCOL.md`
for whether either had ever actually been captured — both had, and
more thoroughly than expected. Sensitivity (Instr 3/4's +4dBu/-10dBV
switch) turned out to be the *exact same hardware feature* as
`RmeDevice::set_ref_level` (Instr 3/4's ref-level switch,
`cap_reflevel2.pcap`, "hardware-verified live" per the doc), already
fully implemented in `tuxmix-usb`/`usb.rs` — just never wired to the
`set_sensitivity` entry point the GUI/TUI actually call, which still
returned its old "not mapped in the USB protocol yet" error even
though the underlying write had been real for weeks. Fixed by mapping
`Sensitivity::Plus4dBu`/`Minus10dBV` to the existing `REF_PLUS_4DBU`/
`REF_MINUS_10DBV` codes and delegating to `set_ref_level` directly —
no new protocol work, a pure wiring fix.

Clock Source turned out to need *nothing at all*: `usb.rs::
set_clock_source` was already fully implemented, using the same
`cap_clk.pcap`-derived keepalive-bit mechanism (hardware-verified via
`clktest.c` back in August), with a passing test
(`settings_word_matches_captured_keepalives`) already covering the
exact byte values. The earlier claim that Clock Source was "missing"
was accurate only for the ALSA/kernel-driver backend's own control
surface (confirmed via `amixer` — still true, that gap is real and
would need kernel-driver C work, a separate task); the USB/libusb
backend already has it, this session just hadn't checked that backend
specifically before drawing a general conclusion.

Updated the GUI's Sensitivity-knob dimming: it was gated on
`is_mock()` (a stand-in for "no real backend supports this yet," true
when it was written), now on a proper `DeviceHandle::
has_sensitivity_control()` that's `true` for Mock *and* USB, `false`
only for the still-genuinely-unsupported ALSA backend — the TUI's own
sensitivity toggle needed no code change at all, since it never had a
dimmed/disabled visual language to begin with; it was silently
failing before and now silently succeeds on the USB backend, same
code path either way. 154/154 tests, clean build. Not live-verified
against real hardware this pass — the card is currently running via
the kernel driver, and the USB/libusb backend can't open the device
while that driver owns it (by design); switching to test this
specific 6-line mapping fix would mean unloading the kernel module, a
more disruptive step than this change's risk warrants given the
underlying write mechanism was already hardware-verified independently.

**Not click-verified.** Attempting to actually click Snapshot/Group/
Layout controls this session hit something worse than the earlier
"coordinate drift" — `xdotool getactivewindow` after a synthetic click
returned a *different* window ID than TuxMix's, even immediately after
`windowactivate --sync` and a direct click on the title bar. This
sandbox appears to mix native-Wayland windows (this coding session's own
terminal) with XWayland ones (the iced-rendered TuxMix window) in a way
`xdotool` — an X11 tool — can observe and nominally "activate" but not
reliably move real input *focus* to, at the Wayland-compositor level
synthetic clicks actually need. This is a deeper, session-spanning
environment limitation, not a per-click coordinate offset (see the
`project_bus_redesign_2026_09` memory for the earlier, milder version of
this problem and how this session's understanding of it evolved).

**How this gap was actually closed**: rather than keep fighting
synthetic clicks, added unit tests that call `app::update()` directly
with the real `Message` variants a click would send — same code path,
no window/focus/coordinate cooperation needed from the environment.
This is *more* reliable than a screenshot-based click test would have
been even in a cooperative environment (a passing visual check can't
distinguish "worked for the right reason" from "worked by coincidence"
the way an assertion on the resulting `TuxMix` state can) — worth
reaching for this approach earlier next time a GUI feature's *logic*
(not its rendering) needs verifying, rather than defaulting to
screenshot-driven interaction tests.

**Trim ("T") button added on Hardware Inputs.** User: *"au-dessus du
bouton de la roue crantée faudrait mettre un bouton T pour le talkback,
sur les hardware inputs et les software playback comme sur totalmix."*
Checked before building anything: `RmeDevice::set_trim(idx, db)` already
exists (`tuxmix-core/src/device.rs`, -65..+6 dB on the master curve) —
this is **Trim**, not Talkback (no talkback concept exists anywhere in
the codebase); flagged the naming mismatch to the user, who confirmed
Trim was right. Also checked scope before implementing on both sections
as asked: `usb.rs`'s `set_trim` calls `input_source(idx)`, which only
maps to real hardware input sources (An1-4/As12/Adat34/56/78) — Software
Playback indices don't resolve through it at all. Asked the user how to
handle that gap rather than shipping something broken on Playback; they
picked "Trim, Hardware Inputs only."

**Implementation** (mirrors the existing Gain/EQ wiring shape exactly,
nothing novel):
- `tuxmix-core`: `InputChannel.trim: f32` (new field, `#[serde(default)]`
  for old scene JSON) — `set_trim` had no getter and no backend persisted
  the value anywhere, unlike every other setter in the trait (`set_gain`
  et al always write into the channel struct); added that write to
  `usb.rs`'s real override and to a new `mock.rs` override (the trait
  default is a silent no-op with nowhere to store a value, which would've
  made the "T" button look broken in `--mock`).
- `widgets/strip.rs`: `FlyoutKind::Trim`, `StripParams::has_trim`/`trim`,
  a "T" trigger in `icon_col` *above* the gear icon (per the user's own
  placement), gated on `has_trim` — `true` unconditionally for every
  `ChannelId::Input`, unlike `has_gain` (Mic/Instrument only) or `has_eq`
  (analog-only), matching the reference showing "T" on ADAT/AS strips
  too. Lights up whenever trim ≠ 0, same "shows live state" idea as the
  EQ trigger's `eq_open || eq_enabled`.
- `app.rs`: `Message::TrimChanged`/`TrimReset`, a `trim_popover` (one
  `Knob`, -65..+6 dB, `arc_from_center: false` since the range isn't
  centered around 0 the way Pan's is) — same "pushes the row" shape as
  `settings_popover`/`eq_popover`, wired into `mixer_view`'s *input* loop
  only (not the Playback loop, per the scope decision above), sized off
  the existing `strip::FLYOUT_W` (Route's own width) rather than a new
  constant, since it's a single knob with nothing wider to fit.

**Verified**: `cargo build --workspace` + `cargo test --workspace`
124/124. Visually confirmed live (MIXER view, `--mock`) that "T" renders
above the gear icon on every Hardware Input (analog and ADAT/AS alike)
and is absent from every Software Playback and Hardware Output strip —
exactly the intended gating. **Not confirmed**: actually clicking "T" to
open the flyout — every synthetic click attempt this session landed on
the wrong element (see the `project_bus_redesign_2026_09` memory's note
on `xdotool`/screenshot coordinate drift in this sandbox, which got
worse, not better, over the session). The flyout wiring itself is a
direct, mechanical copy of the already-proven Settings/EQ pattern (same
message, same `state.flyout_open` check, same row-push mechanism) —
high confidence, just not click-verified end-to-end. Worth a real click
test next time this file is open in an environment where that works.

**Fader centering + dB readout moved under the fader, not the meter.**
User: *"le fader sur le bus [devrait être] parfaitement centré (...un
tout petit peu à droite)... et la valeur des dB [devrait être] centrée
juste en dessous du fader et non du VU meter."* Measured before fixing:
a live screenshot pixel measurement put the fader cap's center 1.5-2px
right of the card's true center — small, but real and in the direction
the user described, not imagined.

**Root cause**: `Fader::layout_x` centered the `[meter+track]` *group*
on the canvas's own `bounds_width` — correct for keeping the meter
on-screen (that was the original fix this replaced), but the canvas
itself is narrower than the strip's full content width, because
`icon_col` (gear/EQ/T) is a `row!` sibling that shrinks the canvas's
`Length::Fill` allocation without the canvas ever knowing that
sibling exists. Self-centering on a narrower-than-true-content canvas,
plus the track sitting toward the *right* side of the meter+track group
rather than at the group's own center, compounded into a small but
real rightward bias.

**Fix**: new `Fader::reserved_right` field — the width `icon_col`
claims outside the canvas — lets `layout_x` center the *track itself*
(not the group) on `(bounds_width + reserved_right) / 2`, which reduces
to exactly `content_width / 2` (the strip's true center) once
`reserved_right` correctly accounts for everything the canvas doesn't
know about. The meter is then positioned `GAP` to the track's left,
with the same negative-x safety clamp the original fix had (shift the
whole group right instead of letting the meter clip). Matrix view's
compact fader (no meter, no `icon_col` sibling) passes `reserved_right:
0.0` and takes an early-return branch that reproduces its old
self-centering exactly — unaffected by this change.

For the dB readout: it previously sat in `row![db_display, Space::Fill,
collapse_btn]` — left-anchored under roughly where the *meter* is, not
the fader (TotalMix-accurate positionally, per the actual reference
screenshot, but not what the user asked for this time). Restructured
into a **symmetric** row instead: a blank spacer on the left exactly
`collapse_btn`'s own width (now pinned via `.width(ICON_BTN_W * scale)`,
previously content-sized), `db_display` centered in a `Length::Fill`
container between the two, `collapse_btn` on the right. Because both
bookends are equal width with equal gaps, the centered container's
midpoint is the row's true center — which, now that the fader row above
is centered the same way, is exactly where the fader sits. No `Stack`
needed (deliberately avoided — this file has direct prior experience
with `Stack`-based overlays breaking click handling; a plain symmetric
`row!` sidesteps that risk entirely).

Verified: `cargo build --workspace` + `cargo test --workspace` 124/124,
and a live screenshot pixel measurement confirms the fader cap now sits
within 0.5px of the card's true center (down from 1.5-2px), with "0.0
dB" visibly centered directly under the fader's own rail in a 4x zoom
crop.

**Hardware Inputs gap uniformity — real bug this time, not the
tint-color measurement illusion from earlier in this file.** User: *"que
sur les hardware input... y'ait le même écart partout que sur les
hardware outputs et software playbacks."* Section 9's own "width/height/
gap" entry above had checked this once already and concluded the gaps
*were* uniform, blaming an apparent inconsistency on per-channel-type
background tinting confusing a crude brightness-threshold pixel scan —
that conclusion was **wrong**. Re-measured properly this time (a hard
darkness threshold, `sum(rgb) < 100`, cleanly separating card from page
background regardless of tint) and found a real, reproducible pattern:
gaps between AN1/2↔IN3/4↔AS1/2↔ADAT3/4 (each a different `ChannelType`)
measured 13px, while ADAT3/4↔ADAT5/6↔ADAT7/8 (same type, ADAT) measured
6px.

**Root cause**: `mixer_view`'s Hardware Inputs loop (`app.rs`) inserted
a 1px `rule::vertical` divider every time `channel_type` changed between
consecutive pairs — a deliberate, intentional feature (a group divider
between Mic/Instrument/Line/ADAT sections). Since the row's own
`.spacing(theme::SPACE_MD)` applies on *both* sides of that extra
child, a divided gap came out to `SPACE_MD + 1 + SPACE_MD` (~13px)
against a plain `SPACE_MD` (~6px) everywhere else — exactly the
measured pattern. Software Playback's own loop already had a comment
noting it deliberately has "no channel-type dividers to worry about",
confirming Input was the *only* section with this asymmetry, not an
illusion affecting all three equally.

Removed the divider insertion entirely — every gap on every row (all
three sections) is now the same plain `SPACE_MD`. Verified via the same
darkness-threshold pixel scan: all 5 Hardware Input gaps now measure
exactly 6px, matching Playback/Outputs precisely (down from 13px at 3 of
the 5 transitions). `cargo build --workspace` + `cargo test --workspace`
124/124.

**Lesson, worth remembering**: the first "gap consistency" investigation
in this file used a weak measurement method, got a plausible-sounding
"it's just measurement noise" answer, and moved on — the user re-raised
the exact same complaint later in the session and this time it turned
out to be a real bug the weak method had actually missed. A pixel
measurement that produces a boring/expected answer isn't automatically
trustworthy just because it's convenient; the method matters as much as
the result, especially for anything below ~15px where a threshold choice
can flip the conclusion.

**Collapse animation growing the strip's height mid-transition.** User:
*"pendant que ça se minimise le bus augmente de hauteur un peu et après
ça se remet normal."* Root cause: `strip()`'s dispatch renders
`full_strip` (not `collapsed_strip`) for the *entire* ~160ms width
animation (`CollapseAnim::is_settling`), only switching to
`collapsed_strip` once it's fully settled — so every `text()` inside
`full_strip` is exposed to the animated, shrinking width the whole time.
iced's `text()` defaults to word-wrapping (`Wrapping::Word`); once the
animated width dropped below what a long channel name ("Instr. 3/4",
"ADAT7/8") needs on one line, it wrapped to two lines, growing that
row's — and so the whole card's — height for the remainder of the
animation, snapping back once the width animation finished and the name
had room again (or once it switched to `collapsed_strip`, which uses the
rotated-canvas name label, immune to this since it's not a `text()`
widget at all).

**Fix**: added `.wrapping(advanced_text::Wrapping::None)` to every plain
`text()` in `full_strip`/`header_row` that sits in the animated-width
flow — the header name/type-tag, the dB readout, the route button's bus
label, "LOOP". None of these are ever *meant* to wrap (every label in
this card is a deliberate single line), so this is a correctness fix for
the whole card's animation, not a narrow patch for one label — text that
doesn't fit now gets clipped by the card's own existing `.clip(true)`
instead of wrapping and pushing the card taller.

**Not directly observed mid-animation** — the transition is ~160ms,
well under what a screenshot round-trip in this sandbox can reliably
catch (and this session's own `xdotool` coordinate-drift problems, see
the Trim-button entry above, make even *triggering* the collapse
reliably via synthetic click a coin flip). Verified instead: resting-
state rendering (both expanded and, by inspection, the always-single-
line label set) is visually unchanged after the fix — `cargo build
--workspace` + `cargo test --workspace` 124/124. The fix itself is a
direct, well-understood application of iced's own documented `Wrapping`
API to the exact failure mode described, not a guess.

**VU meter scale, Sensitivity wiring, and three newly-wired proprietary-mode
features: CUE, EQ-for-Record, Optical Out format (2026-09-06).** User
caught the first bug directly by asking a pointed question: "t'es sur
que l'echelle est bonne ? entre le VU de TuxMix et le VU de la carte
physique." Root cause: `fader.rs::draw_meter`'s fill height used the raw
linear amplitude while `draw_ruler`'s tick marks (and the fader cap
itself) already went through the tapered `db_to_t` curve — so the meter
fill and its own ruler disagreed on where a given dB value should sit.
Fixed by routing the fill height through the same `vol_to_t(l)` curve
(new `meter_track(r, scale)` helper, used only by `draw_meter` —
deliberately *not* shared with `draw_ruler`, since that would have
reintroduced a separate, already-correct ruler/fader-cap alignment).
New test `meter_fill_curve_is_tapered_not_linear`.

That question led to a wider check: whether the remaining known gaps
(Clock Source, Sensitivity, plus two settings found not yet wired up)
actually needed new Windows USBPcap captures, or were already solved in
the sibling repo's `PROTOCOL.md` and just never connected to Rust code.
Checked before concluding either way (per explicit instruction — "Oui
tu peux faire ca" — to verify against existing documentation first
rather than guess): **Clock Source** was already fully implemented.
**Sensitivity** (`set_ref_level`, Instr 3/4 +4dBu/-10dBV/Boost) existed
in `tuxmix-usb` and was fully hardware-verified, but `usb.rs`'s
`set_sensitivity` was still a stub returning `Err("not mapped")` —
wired it to the real mechanism. Along the way, found two more
already-solved-but-never-wired settings sharing the same "keepalive
settings-word" register as Clock Source (`0x10` VendorRequest,
`0x05CF`, sent ~every 3s): **EQ for Record** (bit 6) and **Optical Out
format, ADAT vs SPDIF** (bit 10) — plus a genuinely new feature, **CUE**
(monitor-bus preview, `cap_cue.pcap`), which mutes every playback pair's
low-map crosspoint into the AN1/2 monitor bus except the one being
cued, reusing the existing `set_low_map_volume` mechanism already
proven for Mute/Solo. User approved all three via `AskUserQuestion`:
"Oui, les 3 (CUE + EQ-for-Record + format optique)."

Implementation ran the full stack: `tuxmix-usb::device::BabyfaceUsb`
gained tracked `clock_optical`/`eq_record`/`spdif_out` bool fields and a
private `send_settings_word()` so the three flags share one register
without one write stomping the others (the settings-word is a single
`u16`, not three independent writes — composing it from all three
tracked flags on every send was the actual fix, not just adding new
setter functions). `tuxmix-core::device::RmeDevice` gained
`set_eq_for_record`/`set_optical_out_format`/`set_cue` trait methods
(default `Err`, per this project's own established pattern for
backend-optional controls) plus two new `DeviceSettings` fields; all
four struct-literal construction sites (`scene.rs`, `usb.rs`, `mock.rs`,
`babyface.rs`) needed updating for the new fields to compile.
`OutputChannel` gained a non-persisted `cue: bool`
(`#[serde(default, skip_serializing)]`, mirroring `pitch_percent`'s own
momentary-state pattern) with CUE's exclusivity (only one output pair
can be cued at a time — there's one physical AN1/2 monitor bus to
share) implemented identically in `usb.rs` and `mock.rs`.

**Caught mid-implementation, not after**: adding the 3 new trait
methods with default bodies made `cargo build --workspace` pass clean
with zero errors — but that was misleading. `DeviceHandle` (the enum
`app.rs`/`tuxmix-tui/main.rs` use to abstract over backends via a
`delegate!` macro) needed *explicit* `delegate!` arms added for each of
the 3 new methods in both files, or calls would silently hit the
trait's own always-erroring default instead of ever reaching the real
backend — reasoned through the macro's mechanics before trusting the
clean build, rather than assuming green-build meant fully-wired.

GUI: new `Message::EqForRecordChanged`/`OpticalOutFormatChanged`/
`CueChanged`, two new toggle rows in the existing `device_panel()`
Global row ("EQ for Record"/"Opt Out: SPDIF", same `spdif_toggle`
closure as MS Proc/AN1>2/Input Link), and a new "C" button in
`full_strip`'s M/S row (Output strips only, `has_cue`/`cue` added to
`StripParams`) styled and positioned like Mute/Solo. TUI: three new
single-key bindings (`f`=EQ-for-Record, `w`=Opt-Out-SPDIF, both global;
`c`=CUE, Output section only, mirroring the existing `l`=Loopback
pattern), a `[CUE]` tag alongside the existing `[M]`/`[S]`/`[LOOP]` tags
on Output strips, and both new toggles added to the Overview status
line and the header key-legend. Live-verified all three in a real
`alacritty` window (`xdotool key` delivery is reliable there, unlike
synthetic clicks against this app's XWayland window — see the
click-testing-limits note elsewhere in this file): `f`/`w` flip
`EQRec:`/`SPDIFOut:` in the Overview line, `c` adds `[CUE]` to the
selected Output strip. The GUI's own device-panel toggle rows were
*not* independently click-verified — the triggering "Internal ▾" button
click didn't register in two attempts (same known sandbox limitation),
so that half relied on direct code review (the two new rows are
structurally identical to the already-shipped, already-working MS
Proc/AN1>2/Input Link rows in the same `row!`) plus a new `update()`-
driven unit test, `eq_for_record_and_optical_out_format_toggles_reach_device_settings`,
which specifically asserts that toggling EQ-for-Record does *not* stomp
the SPDIF-out flag — the regression the shared-settings-word register
made possible before `send_settings_word()` was written to compose all
three flags together.

**Flagged, deliberately not fixed**: `apply_scene` (`usb.rs`) only
updates `self.settings = scene.settings.clone()` for global settings —
it never re-issues the actual USB writes for `clock_source`, `an12`,
`ms_proc`, and now `eq_for_record`/`optical_out_spdif` too, so loading a
saved Scene doesn't actually restore these to real hardware, only to
the in-memory model. Pre-existing, affects many fields beyond the two
added here — out of scope for this pass, worth its own session.

`cargo build --workspace` clean, `cargo test --workspace` 158/158 (60
GUI + 51 core + 17 TUI + 30 tuxmix-usb, 8 ignored live-hardware-only).

**Follow-up, same day: user asked for an honest status check, then
"corrige tt ça" — fixed every gap that check surfaced.** Asked whether
the GUI "marche nickel," and answered with 4 concrete gaps rather than
a blanket yes: the `apply_scene` hardware-write gap (flagged just
above), the device-panel toggle rows not yet click-verified, several
deliberately-inert sidebar rows, and the meter/ruler clip-LED
misalignment left as a known residual. User: fix all of it. Tackled in
order of real impact:

1. **`apply_scene`'s hardware-write gap, both backends.** `usb.rs`:
   added unconditional re-application of `an12`/`ms_proc` (previously
   only re-applied when `true`, never explicitly turned back *off*) plus
   `eq_for_record`/`optical_out_spdif` (previously not re-applied at
   all) and `clock_source` (guarded by a new pure
   `should_reapply_clock_source(clock_source, clock_sources)` — skips
   an empty string or a value the scene's own `clock_sources` list
   doesn't recognize, so a stale/legacy field can't abort the whole
   scene load via `set_clock_source`'s own validation `Err`). New unit
   test for the guard function. `babyface.rs` (the ALSA/kernel-driver
   backend) turned out to have a *much* bigger version of the same gap,
   found by actually reading its `apply_scene` rather than assuming it
   mirrored `usb.rs`'s: it never re-applied mute, solo, loopback,
   ms_proc, an12, width, fx_send, or clock_source at all — only volume.
   Added all of them, but selectively: only the controls this backend
   actually implements (mute/solo/loopback/ms_proc/an12/width/fx_send/
   clock_source), explicitly skipping phase/ref_level/stereo_split/
   eq_for_record/optical_out_spdif/cue, none of which `babyface.rs`
   overrides (they'd hit the trait's always-`Err` default and abort the
   load over an unsupported field). `ms_proc`/`an12`/`width`/`fx_send`/
   `clock_source` are called best-effort (`let _ =`, not `?`) since
   `clock_source` specifically is a real ALSA control only under
   Class-Compliant mode, not the currently-loaded proprietary driver
   (see [[project_proprietary_usb_status]]) — a missing optional control
   shouldn't abort mute/solo/loopback, which always work. **Live-
   verified against the real, currently-connected Babyface Pro FS**, not
   just unit-tested: new `live_hardware_apply_scene_reissues_mute_and_
   loopback_not_just_the_model` (capture a baseline scene, apply a
   modified one with AN2 muted + loopback engaged, re-open a second
   handle to force a fresh ALSA read and confirm both actually changed
   on hardware, then re-apply the baseline and confirm loopback reads
   back off again) — ran with `--ignored` against the real card, passed,
   confirmed via `amixer` afterward that the card was left exactly as
   found. `usb.rs`'s half of the fix could *not* be live-tested the same
   way (the USB backend can't open the device while the kernel driver
   owns it, unloading that module felt disproportionate) — relies on
   code review plus the new unit test instead, consistent with how this
   gap's discovery was originally documented.

2. **Device-panel toggle rows, actually click-verified this time.**
   The earlier "Internal ▾" click to open `device_panel()` kept missing
   (same XWayland limitation as every other late-session flyout this
   project has hit). Sidestepped it the way this session's own sidebar
   work already established: temporarily flip `show_device_panel`'s
   `new()` default to `true`, rebuild, screenshot, revert — no click
   needed at all. Confirmed live: "EQ for Record" and "Opt Out: SPDIF"
   render correctly, identical styling to the already-shipped MS Proc/
   AN 1>2/Input Link rows beside them.

3. **Meter/ruler clip-LED misalignment, actually fixed, not left as a
   residual this time.** The earlier VU-meter fix (routing the fill
   through `vol_to_t`) left a smaller *second* mismatch: `draw_meter`'s
   fill/background measured against `meter_track(r)`, inset from the
   top by the clip-LED's reserved strip, while `draw_ruler`'s ticks (and
   the fader cap) measured against the full, uninset `r` — so a fill's
   top landed a few px below its own ruler gridline at every dB value,
   worst at 0 dBFS. Previously left alone specifically to avoid
   reinsetting the ruler and breaking its own correct pairing with the
   fader cap. Realized the fix everyone had been avoiding was simpler
   than assumed: make the *meter* match the ruler/cap's full-`r`
   coordinate system instead (the direction not previously tried) —
   removed the inset entirely (`meter_track` helper and `CLIP_GAP`
   constant both deleted, now dead once nothing insets against them),
   background box and fill now both measured against the same full `r`
   the ruler already uses. The clip LED still draws last and fully
   opaque, so at high levels the fill now correctly reaches up to meet
   it (matching how a real peak meter's top segment sits right under
   the clip lamp) instead of stopping short in a reserved gap. Live-
   verified via a zoomed `--mock` screenshot crop: the clip LED sits
   flush against the background box's rounded top corner with no seam,
   and the "0" gridline lines up with the fader cap's own rest position
   as expected. 159/159 workspace tests (158 plus the new
   `should_reapply_clock_source` test; the new babyface.rs
   live-hardware test is `#[ignore]`-gated like its siblings and ran
   separately with `--ignored` against the real card, passing).

4. **Two genuinely dead-code warnings, same day.** User ran `cargo run
   -p tuxmix-gui` directly (not through this session's usual `cargo
   build --workspace`) and saw a `never used` warning for
   `DeviceHandle::input_meter`/`playback_meter` (singular, per-channel)
   in `app.rs`. Checked before deleting: only the plural
   `input_meters()`/`playback_meters()` (whole-Vec) are ever called from
   anywhere in the GUI — the singular pair had no callers at all.
   `tuxmix-tui` had the identical pair plus a third,
   `outputs_one_per_pair` — checked that one too before removing it:
   its own doc comment claimed it was "needed to map an output-strip
   channel index back to the submix pair index `set_loopback` expects,"
   but the TUI's actual loopback key handler (`l`) computes that pair
   via `PairItem` matching instead, never calling it — the comment
   described an intended design that GUI (where the equivalent method
   *is* real code, called at `app.rs:1586`/`1735`) uses but this file
   never ended up wiring up. Deleted all 3 dead methods outright rather
   than leaving them for "later" — `cargo build -p tuxmix-gui` now
   matches the user's own report with zero warnings, 159/159 tests
   unaffected (none of the deleted methods had a test depending on
   them).

**Two more real bugs in `usb.rs`, found while porting Ref Level/Phase
to the sibling kernel driver (`babyface-pro-linux`) and fixed here too,
same day.** Implementing these in C required re-deriving exactly how
the shared preamp byte and the phase negation compose, which surfaced
that `usb.rs`'s own versions of both were subtly wrong:

- **`set_ref_level` forced 48V on for AN1/AN2 as a side effect of
  changing Instr 3/4's ref level.** It sent the raw captured bytes from
  `cap_reflevel2.pcap` verbatim (`0x000F`/`0x0003`/`0x0003`) — bytes
  that happened to have both mics' 48V bits baked in during that
  specific capture, since the preamp state is one shared byte (48V bits
  0-1, ref-level bits 2-3, PAD bits 4-5). Fixed by composing from
  `preamp_bits()` (the ALREADY-correct helper `write_preamp_state`/
  `write_preamp_block` use for 48V/PAD writes) `|` a new
  `ref_level_bits()`/`ref_level_commit()` pair — pulled out as a pure
  `ref_level_contribution(code)` free function specifically so the
  composition is unit-testable without a real USB handle. Also found
  the mirror-image gap while fixing this: `write_preamp_state`/
  `write_preamp_block` themselves hardcoded `PREAMP_BASE` (+4dBu) as
  the ref-level contribution on every 48V/PAD toggle, regardless of
  what the user had actually selected — silently resetting Instr 3/4
  back to +4dBu. Both directions fixed together (they share the same
  two helpers now, so they can't disagree again). Also mirrors
  `set_ref_level`'s write across both Instrument channels — there's
  only one physical switch for the pair, not independent per-channel
  bits, so `inputs[2].ref_level`/`inputs[3].ref_level` could previously
  disagree depending on which index was last written through.
- **`set_phase` double-negated for the AN1/2 destination specifically,
  silently no-opping phase invert there.** `protocol::set_phase`
  already negates its input internally (hardware-verified,
  `cap_ctrl.pcap`) — but `usb.rs`'s own caller pre-negated the value
  *before* passing it in for the `out==An12` case only, canceling the
  inversion right where it matters most (every other output correctly
  negated once, via a separate manual write path). Also fixed the
  known composition gap flagged when this was first shipped: a fader
  move on a phase-inverted analog input silently undid the inversion,
  since `set_volume` had no idea phase existed. Both fixed together via
  one new shared helper, `write_l_with_phase(out, src, raw, phase)` —
  `set_phase` calls it once per output when toggled, and `set_volume`
  now calls it as a follow-up correction after its normal mono write,
  whenever the channel being moved is phase-inverted. The exact same
  bug classes (byte composition, hot-path phase-awareness) were just
  fixed in the C kernel driver's own Ref Level/Phase controls — this
  is the reverse-flow benefit of implementing the same protocol twice.
- Not live-hardware-tested this round (the USB backend can't open the
  device while the kernel driver holds it) — relies on the existing
  `protocol::set_phase`/`ref_level_writes_labeled_pairs` tests (both
  already hardware-verified) plus a new
  `ref_level_contribution_never_bakes_in_an_unrelated_48v_bit` test and
  careful code review, consistent with how this session's other
  USB-backend-only changes were verified. 160/160 workspace tests.

**`babyface.rs` (ALSA/kernel-driver backend) wired to the 3 new
kernel-driver controls, same day.** Asked what to do next; user picked
closing the ALSA-backend gap over the driver's remaining "Input Trim"
follow-up. Three real fixes, all live-verified against the actual card
(fresh second-handle re-reads, the file's own established pattern):

- **`set_sensitivity`** used to look for a control name
  (`"Line-{name} Sens."`) that never existed on this driver, guessed
  from a naming grammar rather than a real capture — errored honestly,
  but genuinely unusable. Now targets `"Instrument Ref Level"` (the
  real control just added to the kernel driver), mapping this trait's
  2-state `Sensitivity` enum onto 2 of its 3 states (Boost, item 2,
  isn't representable here — see `RmeDevice::set_ref_level`'s own
  3-state `REF_*` codes, which the USB backend already uses for that).
  Mirrors the write across both Instrument channels — one real switch,
  not two independent ones. `DeviceHandle::has_sensitivity_control()`
  flipped to `true` for the ALSA backend too (was gated off).
- **`set_phase`/`set_stereo_split`** didn't exist in `babyface.rs` at
  all before this — the trait's default (`Err`) was silently the only
  behavior. Both now target the kernel driver's new per-channel/per-pair
  controls (`"<name> Phase"`, `"PBx Stereo Split"`).
- **All 3 also gained attach-time readback** (`attach_mixer_elements`),
  which didn't exist before either — a fresh `BabyfacePro::open()`
  previously had no way to know the real hardware's current Sensitivity/
  Phase/Split state at all (always defaulted to unset/false regardless
  of reality). Boost reads back as the closer of the 2 states
  (-10dBV, since it shares those state bits) rather than being silently
  lost.
- **Not yet wired to any UI** — neither Phase nor Stereo Split have a
  button/key anywhere in the GUI or TUI (checked via grep before
  assuming otherwise: both only had `delegate!` forwarding, dead ends
  with zero callers, same class of thing the dead-code cleanup earlier
  today removed). Backend-complete and live-verified; a UI pass is a
  separate, explicitly-scoped follow-up, not silently bundled in here.
- 3 new/replaced live-hardware tests (`live_hardware_sensitivity_
  round_trip` — replaces the old "honestly unmapped" test, which no
  longer describes reality — plus new `live_hardware_phase_round_trip`/
  `live_hardware_stereo_split_round_trip`), all ran with `--ignored`
  against the real card, passed, hardware confirmed left in its
  default state afterward. 160/160 non-ignored tests.

**Phase/Stereo Split given real UI in both GUI and TUI, same day —
user asked for this before committing the backend wiring above.** New
`StripParams::has_phase`/`phase` (reuses `ch.eq.is_some()` for the
gate — already exactly "the 4 analog inputs," no parallel condition to
drift out of sync) and `has_split`/`split` (Playback strips
unconditionally). GUI: a new "Ø" icon-column button (Hardware Input
strips, same row as T/gear/EQ) and a new "SP" button (Playback strips)
— `Message::PhaseChanged`/`StereoSplitChanged(ChannelId, bool)`,
undoable by default (not added to `is_undoable`'s blacklist, matching
CUE/EQ-for-Record's own treatment). TUI: new keys `i` (Phase, Input
section, gated to `idx < 4`) and `n` (Stereo Split, Playback section)
— picked from the session's remaining unused letters, no stronger
mnemonic than several already-shipped keys (`x`=MS proc, `k`=link);
new `[Ø]`/`[SPLIT]` strip tags and both keys added to the header
legend. **Deliberately named `"SP"` not `"SPL"`** on the GUI button —
checked `ICON_BTN_W`/the already-shipped 2-character "EQ" button
first rather than guessing a 3-character label would fit at
`TEXT_MICRO` size. Live-verified in both UIs: a `--mock` screenshot
zoom confirms the Ø/SP glyphs render legibly and only appear on the
correct strip types (Ø absent from AS1/2 and the ADAT strips, present
only on AN1/2 and IN3/4 — matching the analog-inputs-only gate); a
real alacritty window confirms `i`/`n` correctly toggle the tags and
mirror across the Playback pair (`[SPLIT]` appeared on both PCM AN1
and PCM AN2 together, PB1's two channels). 2 new `update()`-driven
GUI tests (`phase_changed_reaches_the_input_model`,
`stereo_split_changed_mirrors_across_the_playback_pair`). 162/162
non-ignored workspace tests.

**Input Trim added to the kernel driver (closing its last upstream
follow-up) and wired into `babyface.rs`, same day.** `set_trim`'s trait
default is a silent `Ok(())` no-op — real now, targeting the driver's
new per-mic "<name> Trim Volume" controls. **Restricted to AN1-4**
(`idx < 4`), even though the GUI's own `has_trim` gate is unconditional
for every hardware input strip: PROTOCOL.md's Trim captures only ever
verified the 4 analog inputs, and — found while checking this — the
USB backend's own `set_trim` has no such guard at all. Since
`input_source(idx)` and the register math both succeed for ANY input
index (not just 0-3), calling Trim on e.g. AS1/2 through the USB
backend would silently compute the WRONG sibling's register (the "+1"
adjacency trick that correctly pairs AN1/AN2 and AN3/4 does not hold
for other source types) and corrupt an unrelated channel's crosspoint
— a real latent bug in already-shipped code, surfaced but not fixed in
that same pass. Also added attach-time readback (didn't exist before
either). New `live_hardware_trim_round_trip` test, ran with `--ignored`
against the real card, passed (including a negative dB value), hardware
confirmed restored to 0 afterward. No GUI/TUI changes needed — Trim
already had a real knob in both, now it actually reaches hardware on
the ALSA backend too instead of silently doing nothing. 162/162
non-ignored workspace tests (plus the new ignored live-hardware test,
run separately).

**That USB-backend corruption bug fixed right after, user: "tu peux
t'y attaquer."** Added the identical `idx >= 4` guard to `usb.rs::
set_trim` that `babyface.rs` already had, turning a silent wrong-
channel write into an honest `Err`. Deliberately did **not** narrow the
GUI's own `has_trim` gate to match — that's a separate, previously
made design decision (TotalMix itself shows a T button on every
hardware input, analog and digital alike; TuxMix matched that scope
for Hardware Inputs on purpose in an earlier session), not something
to unilaterally reverse just because the underlying protocol write
needed restricting. Net effect: the T button still renders everywhere
it did before, but now safely errors instead of corrupting a sibling
channel's crosspoint when clicked on a non-analog input — matches
babyface.rs's own behavior exactly, full parity between both backends.
Not live-hardware-tested (same standing limitation: the USB backend
can't open the device while the kernel driver holds it) — a one-line
bounds guard, verified by code review and the already-passing
`cargo test --workspace`. 162/162 workspace tests, unchanged (no new
test added — the guard is too trivial to warrant extracting into its
own pure function, unlike this session's other composition fixes).

**Gear-icon flyouts made independently multi-open, closing a real UX
gap vs real TotalMix.** User: "sur totalmix on peut en avoir plusieurs,
[TuxMix] les ferment pas" [sic] — real TotalMix lets you have several
channels' settings panels open simultaneously; TuxMix forced a single
global `Option<(ChannelId, FlyoutKind)>`, so opening a second gear icon
silently closed whatever was already open. `TuxMix::flyout_open` is now
a `HashSet<(ChannelId, FlyoutKind)>` — any number of Settings/EQ/Trim
panels can be open across different strips at once, matching the
reference. Two exceptions kept, both real rendering constraints rather
than a design choice, documented inline: (1) `Route` still closes any
other open `Route` first — its Stack-based overlay (`with_flyout`) only
ever positions one popover at a time; (2) opening a second Settings/EQ/
Trim panel on the SAME strip replaces the first rather than both
lingering — the inline-push render loop is an `if`/`else if` chain,
only the first match ever renders. New `open_flyout()`/
`close_route_flyout()` helpers replace the old single-slot
`set_flyout_open()`; `FlyoutKind` gained `Hash` (needed for the
`HashSet`). 2 new `update()`-driven tests covering both the cross-strip
case (the actual bug) and the two exceptions. Live-verified via the
`new()`-default-flip trick (this sandbox's own established workaround
for the click-testing limitation): a `--mock` screenshot with Input(0)'s
Settings and Input(2)'s EQ both pre-opened confirms they render
side-by-side, neither closing the other. 164/164 non-ignored workspace
tests.

**A linked stereo pair's meter now splits into two thin bars, matching
real TotalMix — closes the gap flagged the same day ("le VU meter
d'AN2 invisible quand la paire est liée").** User described the actual
reference behavior precisely: same height as the single-bar case, each
half the width, side by side ("les 2 mono font la même hauteur que le
stereo, mais 2 fois moins la largeur... mis bout à bout") — not a
detail this file could have gotten right by guessing. Previously a
linked pair's strip only ever showed its left/even channel's meter;
the right channel's own real level (captured correctly all along, just
never displayed — see the 2026-09-07 finding this fixes) was
completely invisible.

`fader::draw_meter` is now a thin dispatcher: `right: Option<(f32,
bool)>` `None` calls the renamed `draw_meter_bar` once at full width
(every existing call site, byte-for-byte the same rendering as
before); `Some` splits the rect into two half-width bars with a small
gap, one call each. New `Fader::meter2`/`meter2_available` and
`StripParams::meter2`/`meter2_available` thread this through; wired at
all 3 `mixer_view` loops (Input/Playback/Output) right where the
linked-pair combined name already gets set — `params.meter2 =
<right-channel-index's meter>` only when `linked`, mirroring the
existing per-channel-index lookups already used for the single-meter
case. Output pairs benefit too, not just Input — `output_meters()` is
already computed per individual channel (`power_sum_output_meters`),
so the right channel's own real level was already sitting there
unused, same story as Input.

Live-verified via a `--mock` screenshot (every pair linked by default
there, so every strip's meter shows the split): a zoomed crop confirms
two independently-leveled green bars sharing one ruler, same shape on
both Hardware Inputs and Software Playback. Not unit-tested — this
file has no pixel-level tests for any `draw_*` function, `draw_meter`
included before this change; visual verification matches the
established convention for canvas rendering code here. Matrix cells
and collapsed strips deliberately excluded (`None` passed explicitly,
with a one-line comment each) — no room for a second bar in either
compact view, out of scope for this pass. TUI not touched — its own
meter is a horizontal percentage bar with a single number, not a
vertical VU column, so this specific fix doesn't translate; no
equivalent gap exists there. 164/164 tests (unchanged — a rendering-
only change, nothing to newly assert against beyond what's already
covered).

**48V/PAD/Gain didn't move together on a linked pair — real bug, found
by the user asking the right question.** "Le toggle du 48V doit pas
faire les 2 in en même temps ?" — checked rather than assumed: `Volume`
and `Mute`/`Solo` already had pair-aware wrappers (`RmeDevice::
set_input_volume`/`set_input_mute`/`set_input_solo`, each checking
`input_pair_linked` and writing both channels when linked), but
`Message::Phantom`/`Pad`/`Gain` called `set_phantom`/`set_pad`/
`set_gain` directly — no pair-awareness at all, on either UI. Toggling
48V on a linked AN1/2 strip only ever touched the strip's own (left)
channel; the right channel's phantom power silently stayed wherever it
last was, even though the UI showed one unified control.

New `RmeDevice::set_input_phantom`/`set_input_pad`/`set_input_gain`
default trait methods (`tuxmix-core/src/device.rs`), same idea as the
existing `set_input_mute` but simpler — `idx` alone is enough (no
separate `pair`/`which`), since a linked pair only ever exposes one
strip so the caller never needs to disambiguate which side was
clicked. GUI's 3 `Message` handlers and TUI's 4 key handlers (`p`/`P`/
`]`+`g`/`[`+`d`) switched to call these instead of the raw per-channel
setters — both UIs shared the identical bug, fixed identically.

Verified at 3 layers: a `tuxmix-core` mock test (`test_linked_input_
pair_phantom_pad_and_gain_move_both_channels` + a split-pair
counterpart proving it does NOT mirror when unlinked) — had to
normalize mock's own demo default first (`open()`'s own comment: both
mics start with phantom on, "so the UI has something interesting to
show immediately" — a naive true→true toggle wouldn't have proven
mirroring actually fired, caught before trusting a green test); a GUI
`update()` test (`phantom_changed_mirrors_across_a_linked_input_pair`);
and a new `live_hardware_input_phantom_mirrors_across_a_linked_pair`
test, run with `--ignored` against the real card — passed, hardware
confirmed left exactly as found afterward. 167/167 non-ignored tests.

## 2026-09-07 — AUR PKGBUILD (`aur/tuxmix/PKGBUILD`) fixed and hardware-tested end to end

Prompted by "on devrait faire quoi pour le driver et tuxmix ? AUR ?
flatpak ?" — recommended AUR for both (driver: no Flatpak, it's a
kernel module; TuxMix: AUR first, Flatpak later only if there's real
non-Arch demand, given its need for direct USB/ALSA access that would
need real sandbox-permission work). User confirmed preparing (not yet
publishing — that's gated on the "genuinely ready" bar for the public
announcement, see project memory) the existing PKGBUILD.

Ran a full local `makepkg` build (via `git archive` + a fake local
source URL override, not published) rather than just reading the file
— found 3 real bugs the file had shipped with unnoticed:

- **Wrong extracted-directory name.** GitHub names an archive after
  the repo's real casing (`TuxMix-0.1.0/`, confirmed by actually
  downloading `archive/refs/heads/main.tar.gz` and checking), not the
  lowercase `pkgname` (`tuxmix-0.1.0`) the `build()`/`package()`
  functions `cd`'d into — would have failed with "no such directory"
  on the very first real build.
- **`url` pointed at a renamed GitHub account** (`iswad-lab/TuxMix`) —
  currently a 301 redirect to the real `ismail-bahloul/TuxMix`, so not
  yet broken, but relying on a redirect indefinitely isn't sound.
  Pointed at the canonical URL.
- **makepkg's default `lto` option breaks the build.** `tuxmix-usb`
  depends on `rusb` with the `vendored` feature (compiles libusb from
  C source via the `cc` crate — deliberately no runtime `libusb`
  dependency as a result). `/etc/makepkg.conf`'s default
  `OPTIONS=(... lto ...)` injects `-flto=auto` into `CFLAGS`, which
  the vendored C build picks up; the resulting LTO-bitcode static
  archive then fails to link into the (non-LTO) Rust binary with a
  wall of `undefined symbol: libusb_*` errors. Reproduced in isolation
  (`CFLAGS="-flto=auto -O2" cargo build` alone reproduces it, with no
  makepkg involved at all) before concluding this was the cause, not
  guessed from the error text. Fixed with `options=('!lto')` in the
  PKGBUILD, scoped to this package only.

Also added `systemd-libs` to `depends=` — `ldd` on the packaged
binaries showed a real `libudev.so.1` link (owned by `systemd-libs` on
Arch) that wasn't declared. Confirmed via `ldd` that neither binary
links `libusb` at all (matches the vendored/static build, so no
runtime libusb dependency is needed or was missing).

After all 3 fixes: full `makepkg` (no `--nodeps`/checksum skip needed
for the *build* step itself, those flags were only there to substitute
a local tarball for the not-yet-tagged GitHub source) completed clean,
produced a real `.pkg.tar.zst`, contents verified (`tar -tvf`) against
what `package()` installs, both binaries confirmed to actually run
(the `--mock` TUI's `Os { code: 6 }` ENXIO on a piped/non-tty
invocation was cross-checked against the plain dev build under the
identical piped invocation — same error there too, so it's crossterm's
raw-mode init needing a real tty, not a packaging regression).
`cargo test --workspace --release`: still 30/30 (core) + full suite
green, unaffected (packaging-only change, no source edits).

**Not published** — `makepkg`/AUR publish needs a real Git tag (this
repo has none yet, matching [[project_release_timeline]]'s "no tag
until the user says so"), and pushing to AUR is itself a public/
discoverable action the user wants deferred until the single
"genuinely ready" announcement moment, not treated as a side effect of
prep work. The corrected PKGBUILD is committed so it's a `git tag` +
`makepkg --printsrcinfo > .SRCINFO` + `git push aur` away whenever
that call is made.

## 2026-09-12 — `open()` refuse une carte en Class Compliant mode au lieu de faire semblant

Parti d'une question sur quatre projets RME tiers ("on devrait s'en
inspirer ?"). Le plus petit des quatre, `stistrup/rme-control-cli`,
pilote la sensibilité via `Line-IN3 Sens.` — précisément le nom que
j'avais qualifié de "fictif" en réécrivant `set_sensitivity` plus tôt
dans la session. Il ne l'était pas : il est réel **en mode Class
Compliant**, et absent de notre propre driver. Vérifié : la carte
basculée en CC mode expose bien `Line-IN3 Sens.`, `Mic-AN1 Gain`,
`Mic-AN1 48V`, et des crosspoints `Line-IN3-AN1` — la grammaire
`<Type>-<Name>-<Output>` que `CONTRIBUTING.md:47` documente toujours et
que ce backend visait avant `564986a` (28 août), commit qui l'a
réécrite pour `snd-usb-babyface-pro`.

**Ce n'était donc pas une régression de cette session** — le support CC
a été abandonné en août, délibérément et avec un message de commit
explicite. Ma première lecture (annoncée au départ comme "une vraie
régression de ma part") était fausse et a été corrigée avant de toucher
au code : ajouter un repli `Sens.` seul n'aurait rien réparé, puisque
le gain, le 48V, le PAD, les masters et les 84 crosspoints échouent
déjà tous en CC.

**Le vrai bug, lui, était confirmé sur le matériel.** `card_substring`
vaut `"Babyface Pro"` et est comparé au *nom* de carte ; or en CC la
carte s'annonce `RME Babyface Pro (<serial>)`, qui contient cette
sous-chaîne aussi bien que notre `Babyface Pro FS`. Donc `open()`
acceptait la carte CC, et comme chaque lookup de `attach_mixer_elements`
est un `if let Some(selem)` tolérant, tout remontait "sain". Mesuré sur
la vraie carte en CC mode :

| | TuxMix annonçait | matériel réel |
|---|---|---|
| `open()` | `Ok` | carte CC |
| 48V AN1 | `phantom=false` | **ON** |
| gain AN1 | `None` | 33 |
| `set_gain(0, 40)` | **`Ok(())`** | inchangé à **33** |

Donc pas seulement des écritures silencieusement perdues : un **état
affiché faux**, le 48V montré éteint alors qu'il était allumé.

Correctif au bon niveau — une garde dans `open()`, pas 45 `Err` dans
les setters : après l'ouverture du mixer, on vérifie deux sentinelles
(`BF_SOURCES[0]` pour la grammaire crosspoint, `"Mic 1"` pour les
préamplis) et on renvoie une nouvelle `Error::UnsupportedDeviceMode`
nommant les contrôles manquants. La plomberie existait déjà : `open_real`
enchaînait sur le backend USB puis affichait "No device found" — faux
ici, l'appareil *est* trouvé. Les deux UI ayant chacune leur copie
d'`open_real`, la branche a été ajoutée des deux côtés (même bug, même
correctif, comme pour le 48V/PAD/Gain plus tôt).

Vérifié dans les deux sens sur le vrai matériel, ce qui a demandé de
basculer physiquement la carte :
- **en CC mode** : `open()` renvoie `UnsupportedDeviceMode { missing:
  "AN1, Mic 1" }`, le message arrive sur stderr, et le nouveau test
  `live_hardware_class_compliant_mode_is_refused_not_silently_accepted`
  passe ;
- **de retour en propriétaire** : `open()` accepte, et les round-trips
  live sensitivity / phase / stereo-split / trim passent tous ; le test
  CC échoue alors — ce qui prouve qu'il teste bien le mode et n'est pas
  une tautologie.

**Conséquences assumées, pas cachées :** les deux tests SPDIF existants
exigeaient le CC mode (IEC958 n'existe que là) et deviennent injouables
— marqués `SUPERSEDED` avec la raison plutôt que supprimés, pour garder
la trace que SPDIF est un contrôle CC-only. Et le TUI affiche encore
"No device found" juste après le nouveau message, ce qui se contredit
légèrement ; pas touché, parce que corriger ça dégraderait le cas où il
n'y a réellement aucun appareil.

Les 314 contrôles CC sont sauvegardés dans
`docs/reference/class-compliant-controls.md` (numéro de série masqué) :
les capturer demande de sortir la carte du mode propriétaire, donc
autant ne pas avoir à le refaire. C'est la référence qui permettrait de
chiffrer un vrai support CC — question stratégique laissée ouverte
(ça vaudrait "TuxMix marche sans installer de module kernel"), pas
tranchée ici.

## 2026-09-12 (suite) — retrait des contrôles SPDIF Emphasis/Professional/Enabled

Suite directe de la garde CC ci-dessus. En voulant "réparer" les deux
tests SPDIF devenus injouables, découvert qu'ils gardaient en vie une
fonctionnalité inerte — puis, en creusant, qu'elle n'avait jamais eu
lieu d'être.

**Deux erreurs de ma part corrigées en route, les deux signalées :**
d'abord j'ai annoncé une "vraie régression" sur la sensibilité en CC
mode (faux : le support CC avait été abandonné délibérément en août par
`564986a`) ; ensuite j'ai affirmé que ces setters SPDIF n'avaient
"aucun appelant UI" — faux aussi, mon `grep` était tronqué par un
`head`. Il y avait bien **trois boutons cliquables** dans le panneau
device (`SPDIF — Enabled / Emphasis / Professional`).

Ces trois boutons ne faisaient rien sur aucun backend : ALSA injoignable
depuis la garde CC, USB renvoyant `Err("not mapped in the USB protocol
yet")`, et le handler faisant `let _ = …` donc avalant l'erreur. Comme
`settings.spdif_*` n'est alimenté qu'à l'attache en CC mode, ils ne
changeaient même pas d'état visuellement au clic.

**Ce qui a tranché la question — le matériel, pas le code.** L'objection
légitime était : "c'est une fonctionnalité de TotalMix / Fireface USB
Settings / la carte, non ?" Vérifié dans notre propre RE :
`PROTOCOL.md:1155-1163` contient la transcription du dialogue *Fireface
USB Settings* pour ce Babyface Pro précis (fournie le 2026-08-23). Ses
options SPDIF sont **Optical Out (SPDIF/ADAT)** et **SPDIF In "TMS"** —
il n'y a ni Emphasis ni Professional. Et `grep -i
"emphasis\|professional\|pro mask\|aes/ebu"` sur toute la RE ne renvoie
**rien** : jamais vu dans une seule capture Windows. Ce sont des
contrôles génériques de la classe USB Audio que `snd-usb-audio`
fabrique pour tout périphérique ayant un endpoint S/PDIF — arrivés dans
TuxMix par la surface ALSA du mode CC, jamais par RME. (Les Fireface
UCX/802/UFX, eux, ont un vrai contrôle du statut AES.)

Retiré : la ligne SPDIF du panneau device, les 3 `Message`, les 3
handlers, les 3 arms `delegate!` **dans les deux UI**, les 3
déclarations du trait, les impls dans les 3 backends, et les 2 tests.
Le helper `spdif_toggle` était en fait générique (réutilisé par la
ligne "Global") — gardé, renommé `panel_toggle`.

**Gardé volontairement :** les champs `spdif_enabled/emphasis/
professional` de `DeviceSettings`, annotés "vestigial", pour que les
scènes déjà sur disque (`auto.json`, `rentree.json`) continuent de
round-tripper à l'identique. Et bien sûr `optical_out_spdif`, le vrai
contrôle optique, qui reste dans la ligne "Global".

**Piège évité :** `usb.rs` est en CRLF, et mon premier script de retrait
y a introduit 3 CR isolés en découpant sur `\n`. Repéré via `file`,
fichier restauré par `git checkout --`, refait en traitant `\r\n` comme
séparateur. Même classe de piège que la conversion LF accidentelle de ce
fichier plus tôt dans le projet — vérifier `file` après tout script sur
`usb.rs` reste la bonne habitude.

**Non vérifié :** le rendu visuel du panneau sans la ligne. La fenêtre
GUI n'est pas apparue via `xdotool` dans ce sandbox (limitation connue),
donc pas de capture. C'est un retrait de ligne dans un `column![]` sans
logique, mais ce n'est pas confirmé à l'œil.

**Vraie piste SPDIF restante, si le sujet revient :** `SPDIF In TMS`,
seule option SPDIF réelle non implémentée. Curiosité notée dans
`PROTOCOL.md:657` — « TMS = no USB write in v1.276 », donc même le
driver RME ne semble rien envoyer quand on coche la case.

167 tests verts, build sans warning, 2 warnings `cargo doc`
préexistants inchangés.

## 2026-09-12 (suite) — vrai support Class Compliant : `babyface.rs` parle les deux grammaires

Décidé à froid après la garde du matin : plutôt que de refuser une carte
CC, la piloter. L'enjeu était le lancement — « lance l'appli » contre
« compile un module kernel », probablement un ordre de grandeur sur le
nombre de gens qui essaient vraiment.

**Ce n'était pas qu'une affaire de noms.** Le dump complet de la carte
basculée en CC (315 lignes, index et flags playback/capture inclus — ce
que `docs/reference/class-compliant-controls.md` n'avait pas) a montré
deux modèles d'adressage différents :

| | propriétaire | Class Compliant |
|---|---|---|
| crosspoints | 84 = 14 sources × 6 **paires** | 288 = 24 sources × 12 **canaux** |
| désambiguïsation | `index` = `output*14 + src` | le nom ; `index` toujours 0 |
| pan d'une source mono | 2 canaux d'**un** selem | **2 contrôles séparés** |
| mute de sortie | switch dédié | **aucun switch sur toute la carte** |

Nouveau `ControlGrammar`, choisi une fois à `open()` sur un contrôle
sentinelle (`Mic 1` contre `Mic-AN1 Gain`), et deux helpers de
nommage. `write_crosspoint`/`read_crosspoint` encapsulent les deux
modèles, `set_pan` délègue au writer au lieu de dupliquer, et les
préamplis passent par `preamp_gain_selem`/`phantom_selem`/`pad_selem`.
Le mute de sortie en CC met le master à zéro et restaure le volume
stocké — la même astuce que `usb.rs` pour le mute de tranche.

**Trois pièges que seul le matériel pouvait révéler :**
- `Line-IN3 Sens.` énumère `[-10dBV, +4dBu]`, l'**inverse** de
  `Instrument Ref Level` (`[+4dBu, -10dBV, Boost]`). Un mapping par
  index aurait donné l'exact contraire de ce que l'utilisateur demande.
  Résolu **par nom** des deux côtés, pour que l'ordre ne puisse plus
  jamais piéger.
- La sensibilité est **par canal** en CC, alors qu'elle est un
  interrupteur unique partagé en propriétaire : le miroir existant
  aurait écrasé IN4 à chaque changement sur IN3.
- La sensibilité n'était tout simplement **jamais relue** en CC —
  elle affichait le défaut du modèle (`+4dBu`) pendant que la carte
  était réellement sur `-10dBV`. Exactement l'« état inventé » que la
  garde du matin était censée éliminer, survivant dans un autre coin.

**La leçon du jour appliquée aux 18 fonctions absentes en CC** (EQ ×7,
phase, trim, split, loopback, width, dim, AN 1>2, input link, pitch, MS
proc, FX send) : elles cherchaient toutes leur contrôle avec un
`if let Some(selem)` tolérant, donc renvoyaient `Ok(())` sans rien
faire. Nouveau `require_proprietary(feature)` : elles échouent
maintenant avec un message qui nomme la fonction et dit quoi faire.

**Vérifié dans les deux sens, en basculant physiquement la carte :**
- en CC, round-trips à travers une **réouverture** (donc la valeur a
  atteint le matériel, pas seulement le modèle) sur crosspoint appairé,
  crosspoint playback, pan mono, master, gain, 48V, PAD, sensibilité —
  tous OK ; et les 8 fonctions propriétaires échouent franchement ;
- de retour en propriétaire, les **9** tests live existants passent
  (pan, mute, solo, apply_scene, clock, sensibilité, phase, split,
  trim, miroir 48V) — aucune régression — et les 3 nouveaux tests CC
  échouent, ce qui prouve qu'ils testent le mode et ne sont pas des
  tautologies.

**Lacune signalée, pas bricolée :** l'UI propose toujours EQ/Phase/Trim
en CC. Ils échouent proprement au lieu de mentir, mais l'idéal serait
de les masquer. `BabyfacePro::grammar()` est exposé exprès pour rendre
ce filtrage possible — c'est une passe UI à part entière, pas un bout à
glisser dans ce commit.

**Aussi :** le message d'`UnsupportedDeviceMode` ne dit plus « installe
le driver » (les deux modes marchent désormais) mais donne le combo de
bascule, `SELECT + DIM` à la mise sous tension — la seule façon de
changer de personnalité, le firmware lisant les boutons avant toute
énumération USB, hors de portée de l'émulation de façade.

167 tests hors-matériel verts, build sans warning.

## 2026-10-15 — passe de hiérarchie sur la sidebar

Tout avait le même poids : le chip device, undo/redo, la rangée M/S/F,
« FX show 0% » et les quatre panneaux étaient la même boîte bordée de
210px, et chaque `toggle_button(active)` se remplissait d'`ACCENT` plein
avec un halo. Résultat : « c'est allumé » (un canal réellement muté) et
« le sélecteur pointe ici » (un switch posé sur `submix`, le slot Mix
sélectionné) se dessinaient pareil. Demande utilisateur : une passe de
poids visuel. Rien n'a été déplacé, réordonné ni renommé.

Les règles vivent maintenant dans le doc de module de `sidebar.rs`
(c'est le contrat de design du fichier, donc à côté du code et pas
seulement ici) :

* le chip device reste l'ancre : le seul élément encadré en `TEXT_MD` ;
* les en-têtes de panneau portent la structure : tick accent + label en
  majuscules + filet, le vocabulaire déjà utilisé par
  `app.rs::section_header`, en `TEXT_SM`, avec le contenu du panneau
  indenté de `SPACE_LG` dessous ;
* l'`ACCENT` plein est réservé à ce qui est allumé : la paire M/S (leurs
  propres cyan/orange) et les cellules d'un groupe lié. La position d'un
  switch et le slot sélectionné passent au pill `ACCENT_DIM` sans halo
  (nouveau `theme::segment_button`, et `theme::tab_toggle` existant) ;
* les actions secondaires sont à plat : nouveau `theme::ghost_button`
  pour undo/redo, les deux « store », les « − »/« + » de panneau et
  « clear ». Il rend `Disabled` (bouton sans `on_press`, undo sur pile
  vide) à 40% d'alpha, ce que le `plain_button` bordé ne distinguait
  pas ;
* le `F` de M/S/F (squelette, pas de `on_press`) prend le même texte
  atténué à 40% que les autres contrôles inertes, au lieu de ressembler
  à un toggle vivant qui ne s'allume jamais.

Deux changements de mise en page, pas plus : les légendes de l'Options
(« routing », « meters », « show », « solo/pfl mode ») passent dans une
colonne de gauche de 76px pour que les quatre contrôles s'alignent entre
eux (avant, chaque légende mangeait une ligne entière des 210px au-dessus
de son contrôle), et le scrollable de la sidebar utilise
`theme::thin_scrollbar()` comme `app.rs::page`.

**Suivi le même jour : le contrôle de repli devient une languette, puis
un overlay.** Il vivait en haut de la colonne, puis en haut à droite ;
les deux fois il finissait soit sans rapport avec ce qu'il plie, soit
juste au-dessus du « ▾ » du chip device, donc lu comme un second caret
de menu. Il est maintenant une **languette** (`theme::tab_handle`,
18x40) sur le bord interne de la sidebar, centrée verticalement. Premier
jet : une bande de 22px lui était réservée dans la sidebar, ce qui
laissait une colonne vide sur toute la hauteur à côté du mixer.
L'utilisateur l'a relevé, la version finale est un **overlay** :
`sidebar::fold_tab(state)` est empilé par `app.rs::view` dans un `stack`
au-dessus de la rangée `row![content, sidebar]`, donc la languette peut
chevaucher la frontière au lieu d'occuper sa propre colonne. Le partage
est choisi pour ne rien couvrir : 12px côté mixer (exactement le padding
droit de `page()`) et 6px côté sidebar (exactement son padding gauche).
Repliée, le rail de 22px *est* la languette (`fold_tab` ne rend rien, la
sidebar la dessine elle-même), donc le contrôle ne bouge qu'en suivant le
bord qu'il plie.

Le point risqué d'un overlay, ce n'est pas le rendu mais l'input, donc
lu plutôt que supposé : dans `iced_widget-0.14.2/src/stack.rs`,
`Stack::update` offre l'événement aux enfants du dernier au premier et ne
s'arrête que sur un événement *capturé*. L'overlay n'étant qu'un
`row![Space, bouton, Space]` (ni `opaque`, ni `mouse_area`), les clics et
la molette continuent d'atteindre la rangée du dessous partout sauf sur
la languette. Vérifié en direct dans les deux états (replié capturé via
une inversion temporaire de la condition, comme pour la passe de repli
initiale), et au pixel sur 1920 : la languette occupe x 1378..1395, la
frontière mixer/sidebar est en x=1390, le fond `top_bar` (`#282E33`)
reprend en 1396.

Vérifié en direct sur la carte, pas seulement compilé, en 1920x1080 :
en-têtes lisibles comme structure, « solo/pfl mode » tient dans sa
colonne sans retour à la ligne, la grille Options est alignée sur les
quatre rangées, et le scrollbar est bien un scroller de 4px en `BORDER`
au bord droit de la sidebar (relevé au pixel : x 1596-1599, `#4A545C`,
contre `#282E33` pour le fond `top_bar`). `cargo test --workspace` : 175
passés, 0 échec (les 174 d'avant plus le test de resize, plus bas).
`rustfmt --check` propre sur `theme.rs`, `sidebar.rs` et
`widgets/splitter.rs` ; `app.rs` est injecté par script, jamais par
l'éditeur, parce que son format-on-save reformate tout le fichier
(152/54 lignes de churn sans rapport sur un simple edit).

**Suivi le même jour : largeur ajustable.** Il a demandé une sidebar
redimensionnable (et les quatre panneaux ouverts par défaut, donc rien à
changer de ce côté). Côté état : `TuxMix::sidebar_width` (défaut
`sidebar::DEFAULT_WIDTH`, bornes `MIN_WIDTH` 170 / `MAX_WIDTH` 420) et
`Message::SidebarResize(f32)`, un pas de drag en pixels logiques. Le
message est dans la blacklist `is_undoable` comme les autres messages de
chrome : sans ça chaque pas de souris aurait poussé un `Scene` complet sur
la pile d'undo. La largeur est de l'état de session, rien ne la persiste,
comme `sidebar_open`.

Côté geste, un widget plutôt qu'un `mouse_area` : `mouse_area` ne
rapporte aucune position de curseur (il aurait fallu une souscription
`CursorMoved` à l'échelle de la fenêtre) et demande toujours le curseur
`Pointer`. Nouveau `widgets/splitter.rs`, un `canvas::Program` comme le
fader, qui reçoit les événements souris avec leurs coordonnées, émet des
**deltas** (pas des positions absolues : pas besoin de connaître la
largeur de la fenêtre, et ça reste juste alors que la bande se déplace
sous le curseur, puisque c'est elle qu'on déplace) et demande le curseur
`ResizingHorizontally`. Il ne dessine rien au repos, une ligne de 2px au
survol, la même en accent pendant le drag. Il est placé dans la sidebar
elle-même, pas en overlay : ses 6px occupent exactement le padding gauche
de la colonne, padding qui est donc retiré au `scrollable`, donc les
rangées commencent toujours à 6px du bord et la largeur utile est
inchangée (vérifié : les rangées Options tiennent toujours sur une ligne
à 210px).

`MIN_WIDTH` 170 est un choix documenté, pas un accident : sous ~200 les
deux segments d'une rangée Options ne tiennent plus leurs libellés et
iced passe le texte sur deux lignes (une rangée plus haute, pas cassée).

Vérifié : test unitaire `sidebar_resize_clamps_and_is_not_undoable` (drag
vers la gauche = élargit, clamp aux deux bornes, rien sur la pile
d'undo), et un rendu capturé à 300px de large via un défaut temporaire
(les rangées se répartissent la largeur, la languette reste collée à la
frontière parce qu'elle lit `state.sidebar_width`). `cargo test
--workspace` : 175 passés, 0 échec. Le geste de drag lui-même n'est pas
testable ici (pas d'`ydotool`/`wtype` sur la machine, et `xdotool` est
X11 alors que la session est Wayland) : à valider à la souris.

Décisions prises le même jour sur les deux questions qui restaient
ouvertes : les quatre panneaux restent ouverts par défaut (comme la
référence) et la sidebar est redimensionnable (ci-dessus) au lieu d'être
fixe à 210px.

## 2026-10-16 — nouvelle icône : le mark en tuile monochrome

Il a dessiné une icône monochrome (tuile sombre arrondie, mark en dégradés
métalliques) et veut qu'elle devienne l'icône principale ; le reste du GUI
garde sa palette orange/cyan pour l'instant, le re-thème viendra après.
C'est un choix d'icône, pas un changement d'identité : le mark nus
(`tuxmix-logo.svg`) reste pour tout ce qui a de la place, et il a été
refait en monochrome juste après (voir le paragraphe suivant).

Le fichier de travail est un export Inkscape de 30 Ko, dont deux tiers
étaient un bloc `metadata` (manifeste C2PA de provenance, en base64), et
qui portait encore deux calques de dessin en `display:none`.
`assets/tuxmix.svg` est ce fichier nettoyé : plus de namespaces
inkscape/sodipodi/rdf/cc/dc/c2pa, plus de `namedview` ni de `metadata`, les
calques morts retirés avec les `defs` qu'ils étaient seuls à utiliser
(dégradés `body`/`bodyhi`/`belly`, filtres `sh`/`gl`), les déclarations
`style` réduites à ce qui n'était pas un no-op, et les 37 `id` que plus rien
ne référence supprimés. Un piège au passage : les `stop` des dégradés
portaient un `style` qui *contredisait* leur propre attribut (le style gagne
en cascade), donc ses valeurs ont été repliées dans l'attribut au lieu
d'être jetées avec le style.

Vérifié : le nettoyage est sans effet visuel. `magick compare -metric AE`
entre l'original et le fichier nettoyé donne 0, au même rendu 256px produit
par `inkscape --export-width` (c'est ce même export qui donne
`tuxmix-128.png`/`tuxmix-256.png`, ceux que le PKGBUILD installe et que
`icon.rs` embarque). Le fichier passe de 30 Ko à 7,2 Ko, et le test
`the_packaged_icon_decodes_as_256_rgba` continue de passer.

Deux retouches plus tard (le stop du bas passé de `#333333` à `#1d1d1d`,
puis la tuile carrément en noir plein, `bg` supprimé), le nettoyage est
devenu un outil du repo : `tools/clean-icon-svg.py`, avec toute la chaîne
dans son docstring. Chaque export passe par les mêmes contrôles : fichier
nettoyé pixel-identique à l'export (AE 0), et diff contre l'icône
précédente cerné dans une boîte pour vérifier que seule la retouche
annoncée a bougé (0,7% des pixels dans la moitié basse de la tuile pour la
première, 1018 pixels dans une boîte de 220x24 en bas de tuile pour la
seconde).

Réserve signalée, pas masquée : le mark n'est plus lisible sous 32px
(planche 16/22/24/32/48/64/128/256 et zooms pixel du 16/22/32) ; à 16-22px
il ne reste que la silhouette de la tuile et une tache claire, ce qui est le
prix de la tuile contre le crop sur la tête. KDE rastérise le SVG à la
taille demandée, donc c'est ce rendu-là qui arrive dans la barre de tâches.

Icônes locales (`~/.local/share/icons/hicolor` + le `.desktop`) mises à jour
et `plasma-plasmashell.service` redémarré pour vider le cache : l'entrée de
la barre de tâches montre bien la tuile.

**L'AUR en `0.1.0-2`, même jour.** Vérifié avant de promettre quoi que ce
soit : le PKGBUILD compile depuis l'archive du tag `v0.1.0`, et ce tag est
antérieur au mark, donc les utilisateurs AUR installaient encore l'icône
placeholder du premier release, et une montée de `pkgrel` seule n'y
changeait rien. D'où `pkgrel=2` en portant les trois fichiers d'icône dans
le dépôt AUR lui-même (ils y sont `source` à part entière, checksummés) :
c'est la définition d'un `pkgrel`, un changement d'empaquetage à binaires
identiques, et les utilisateurs l'ont au prochain `-Syu` sans attendre une
version. À faire au prochain release : retirer ces trois sources et
remettre les chemins `tuxmix-gui/assets/` dans `package()`, l'archive les
fournira. Le dossier `aur/tuxmix/` du repo principal garde la copie prête à
pousser (PKGBUILD + `.SRCINFO` + les trois fichiers).

**Suivi : « le svg bave autour » sur le bureau, et ce n'était pas le
filtre.** Symptôme réel, diagnostic à côté : Gemini accusait la filter
region de l'ombre portée et proposait de tout mettre dans le `clip-path`,
ce qui était déjà le cas, et de réduire le flou, qui n'y était pour rien.
Mesuré d'abord : Inkscape et librsvg s'arrêtent pile à la tuile
(`480x480+16+16` en 512px), donc le fichier ne bave pas chez eux. Puis le
même rendu avec **Qt 6**, le moteur avec lequel KDE rasterise ses icônes :
l'encre couvre tout le canvas. Test minimal de dix lignes pour isoler : un
groupe `clip-path` contenant un rect à dégradé, Inkscape découpe à
`60x60+20+20`, Qt peint `100x98+0+1`. **Qt ignore `clip-path` sur un
groupe.** La lumière de la tuile (le rect de vignette 1024² et l'ellipse de
sheen, tous deux plus grands que la tuile, clipsés au squircle) était donc
peinte sur tout le canvas par KDE : un voile gris autour de l'icône,
invisible dans tous les éditeurs d'icônes.

Correction : ces deux peintures prennent la **forme de la tuile** (mêmes
dégradés `userSpaceOnUse`, donc même image à l'intérieur), et le clip
disparaît. Vérifié : Qt ne peint plus que la tuile ; Inkscape bouge de 54
pixels sur 65536 en 256px (le lavis résiduel du sheen dans les coins, à
1/255). `tools/clean-icon-svg.py` applique cette normalisation à chaque
export, refuse de toucher un élément qu'il ne peut pas cerner, et rend le
résultat **via Qt** (PyQt6) en échouant si l'encre dépasse la tuile : c'est
le seul contrôle qui attrape ce bug, Inkscape ne le montre pas. AUR poussé
en `0.1.0-3` avec les fichiers corrigés.

**Le logo nu, refait en monochrome.** `tuxmix-logo.svg` était encore le
mark orange/cyan de la veille, et plus rien ne le référençait depuis que le
README affiche la tuile. Il est maintenant le **mark seul, en une encre**,
dérivé des **mêmes courbes que l'icône** pour que les deux racontent la même
chose : pas de tuile (le `viewBox` est celui du dessin, `106 240 815 525`,
donc les marges sont à celui qui le place), `fill="currentColor"` (noir dans
un `<img>`, et il suit la couleur du texte là où l'SVG est inliné), et **ni
masque ni filtre**. Le fondu des extrémités du wave est un effet de tuile :
sur un logo nu il rend les bouts gris, et sans masque le fichier ne dépend
plus du moteur de rendu (Qt ignore les masques comme il ignorait les clips).
Vérifié à l'œil sur fond clair et sur fond sombre, et le fichier placé rend
identique (AE 0) à celui qui a été regardé. En encre noire, c'est la **tuile**
qui reste l'asset à utiliser sur fond sombre.

## 2026-10-16 (suite) — mode Class Compliant : l'UI ne propose plus ce qui ne peut pas marcher

L'item que le projet documentait comme ouvert : en CC, l'UI proposait
toujours EQ, phase, trim, split, loopback, MS, AN 1>2, input link, width,
pitch et EQ-for-record. Ils échouaient proprement (le `require_proprietary`
du backend ALSA, 19 sites), mais ils étaient là : `BabyfacePro::grammar()`
était exposé *exprès* pour ce filtrage (« Lets a UI gate the... ») et rien ne
l'utilisait.

Nouveau `RmeDevice::protocol_features()` (défaut `true`, l'ALSA répond
`self.grammar != ControlGrammar::ClassCompliant`). Les deux `DeviceHandle`
(GUI et TUI) délèguent, donc chaque backend répond pour lui-même. C'est le
piège de ce genre de passe : le délégué oublié côté TUI ne se voyait pas à la
compilation, `dev.protocol_features()` tombait sur le défaut du trait
(`true`) et le gating n'aurait jamais rien fait.

Côté GUI, les contrôles concernés sont **retirés**, pas grisés : c'est ce que
font déjà les drapeaux `has_trim`/`has_phase`/`has_split`/`has_eq` pour un
canal qui n'a pas la fonction, et c'est ce que le backlog demandait (« l'idéal
serait de les masquer »). Il ne reste donc que l'engrenage ▼ dans la colonne
d'icônes des entrées (48V/PAD/sensibilité marchent en CC), le bouton LOOP
disparaît des sorties (via une petite aide `loopback_target` qui dit pourquoi,
et son test), et le panneau DEVICE perd les deux knobs (pitch/width) et les
cinq toggles en gardant clock et sample rate.

Un contrôle masqué ne peut plus porter d'explication, donc les deux endroits
où l'utilisateur cherche « à quoi je parle » la portent : la puce device de
la sidebar affiche **Class Compliant** (en ambre, comme Simulated), et le
panneau DEVICE affiche une ligne disant ce qui existe dans ce mode et ce que
les strips ont retiré. Derrière, `update` a une garde
`needs_protocol_features(&message)` (les setters de `require_proprietary`
plus `set_eq_for_record`) qui jette ces messages *avant* la capture d'undo :
une vieille combinaison de touches, un message OSC ou n'importe quel
`Message` construit à la main ne peut pas contourner un bouton caché, et la
garde placée après `is_undoable` aurait rempli la pile d'undo de scènes no-op
pendant un drag de trim.

Côté TUI, mêmes clés concernées (`y/h/Y/H`, `u/j`, `x`, `a`, `k`, `f`, `l`,
`i`, `n`, `e`) : le setter n'est appelé que si `protocol_features()`, et le
footer du mixer n'annonce plus phase/loop/split/EQ pour dire à la place « no
RME-protocol features here: class compliant mode ».

Vérifié : 178 tests, dont `protocol_features_follows_the_flag`,
`class_compliant_mode_drops_protocol_messages` (le trim ne bouge pas, l'EQ ne
s'engage pas, un mute passe toujours, et rien ne s'ajoute à la pile d'undo) et
`loopback_is_output_only_and_needs_the_protocol` ; le test live CC existant
pin désormais `!dev.protocol_features()` (il demande la carte en CC). Rendu
capturé sur la vraie carte en propriétaire (T, Ø, engrenage et EQ toujours
là, la puce dit Connected) puis en **CC simulé** (`TUXMIX_MOCK_CC=1 --mock`,
ajouté au mock pour ça) où la colonne ne garde que l'engrenage, le panneau
DEVICE affiche la ligne et la puce dit Class Compliant. Pas encore vérifié sur
une carte en CC *réel* : ça demande de basculer la carte (SELECT + DIM à
l'allumage), et c'est la seule chose qui reste.

## 2026-10-16 (suite 2) : carte basculée en CC réel, vérifié de bout en bout

Carte basculée à la main (débrancher, maintenir SELECT + DIM, rebrancher :
les VU affichent « CC » deux secondes au boot). Ensuite `lsusb` donne
`2a39:3fb0`, `snd-usb-audio` tient les interfaces 1-2:1.0 à 1.3, et le module
DKMS n'a plus rien de lié.

- **4 tests live verts**, lancés en série (`--test-threads=1`) : les trois
  `live_hardware_cc_grammar_*` (dont le pin `!dev.protocol_features()`) et
  `live_hardware_clock_source_round_trip`.
- **GUI en vrai** (sans `--mock`) : la carte s'ouvre, la puce device dit
  **Class Compliant**, les strips n'ont ni T, ni Ø, ni SP, ni EQ, ni LOOP.
  Seule la route « AN1/2 ▸ » reste, normal : le routing existe en CC.
- **TUI en vrai** : le log dit `Device backend: ALSA (kernel driver)` et
  `ALSA control grammar: ClassCompliant`, le footer du bas est bien gaté.

Un trou quand même, trouvé à cette occasion : la **barre de hints du haut**
du TUI était une chaîne codée en dur, qui annonçait même en CC `e:EQ(AN1-4)`,
`y/h:pitch`, `u/j:width`, `x:ms`, `a:an1>2`, `k:link`, `f:eqrec`, `w:spdifout`,
`c:cue(out)` et `l:loop`, toutes mortes. Corrigé par
`top_hints(protocol_features)` (la barre ne garde que `q:quit Tab:toggle`
`o:submix r:rate`), re-vérifié en live sur la carte, et épinglé par un test
(`cargo test -p tuxmix-tui` : 18/18).

Reste ouvert, hors de cette passe : `w` et `c` sont morts sur *toute*
connexion ALSA, propriétaire compris, parce que `babyface.rs` n'implémente ni
`set_optical_out_format` ni `set_cue` (défauts du trait = erreur avalée). Le
bouton C du GUI est dans le même cas, visible sur la capture CC. Deux options
plus tard : implémenter le cue côté ALSA (les crosspoints du driver noyau le
permettent) ou masquer ce que le backend ne supporte pas, ce qui demanderait
une sonde de capacité plutôt qu'un gating de grammaire.

## 2026-10-16 (suite 3) : refonte visuelle mono, alignée sur l'icône

Nouvelle identité : l'icône est une tuile noire au mark argent monochrome,
donc l'UI est faite des mêmes trois ingrédients : graphite, argent, et le
blanc du mark pour tout ce qui est « engagé » (toggles allumés, strip
sélectionné, onglet actif, ticks de section). La couleur redevient de
l'information : vert = signal/connexion, rouge = clip, ambre = attention
(solo, Simulated/Class Compliant), azur = mute. Avant, la palette était
échantillonnée sur TotalMix FX (cartes bleu-gris, accent orange, mute cyan)
et jurait avec l'icône de la barre des tâches.

| token | avant | après |
|---|---|---|
| fond | `#14171a` | `#0e0e10` |
| cartes | `#384147` | `#1a1b1e` |
| survol | empruntait une couleur à sens | `SURFACE_HI` `#26272b` |
| texte | `#e8e8ec` / `#9aa0a6` | `#f2f3f5` / `#a3a5ab` |
| accent engagé | `#d48354` | `#f2f3f5` (texte `#101012`) |
| fader | `#a8acb4` | `#c9cbd1` |
| mute / solo | `#17bfcf` / orange | `#3d9df6` / `#f0b429` |
| vert / rouge | `#4caf50` / `#f44336` | `#3dd68c` / `#e5484d` |
| coins | 4 / 8 px | 6 / 10 px |

Tout est resté tokenisé (`theme.rs`), donc les deux vues et la sidebar suivent
d'office ; seules les couleurs de type de canal étaient hors du fichier de
thème (`app.rs`, `type_tag` / `PB_TAG` / `OUT_TAG`). Elles sont adoucies (MIC
bleu acier, INST ambre, LINE gris neutre, SPDIF/ADAT violet, PB sarcelle, OUT
vert doux) : elles servent toujours de teinte de carte (10 %), assez pour
trier une rangée d'un coup d'œil, pas assez pour concurrencer le blanc
« engagé ».

Détails : survols sur une couleur dédiée au lieu d'emprunter une couleur qui
signifie autre chose ; halo de survol des strips adouci (blanc 12 %, 10 px) ;
focus des champs de saisie en blanc ; l'onglet actif (QUICK/MIXER/MATRIX)
devient la pilule blanche, même paire `ACCENT`/`ON_ACTIVE` que les toggles
allumés.

Au passage, un flag `--view quick|mixer|matrix` (avec 2 tests) pour ouvrir
directement sur la vue de travail ; c'est aussi ce qui a permis de capturer
la vue Mixer pour la vérification (pas d'injection clavier/souris dans
l'environnement de capture).

Vérifié : `cargo test --workspace` en vert, captures avant/après en Quick et
Mixer sur la vraie carte. Pas capturé : le panneau DEVICE, sous la ligne de
flottaison de la page Mixer ; il n'utilise que les mêmes primitives
tokenisées. Pas touché : le TUI (palette du terminal ; à accorder un jour si
on veut). Pas de transitions animées non plus : iced n'en a pas nativement,
il faudrait un état d'animation par widget, à voir comme passe séparée.

## 2026-10-16 (suite 4) : le mark dans l'app, et une passe de layout

Le mark (le logotype sans sa tuile) entre dans l'app à deux endroits : la
barre du haut (20 px, à côté du wordmark) et le panneau About (44 px). Un
vieux commentaire d'`about.rs` l'avait écarté pour de bon (« la feature
`image` d'iced tire 76 crates ») : vrai pour la feature complète (79
mesurés), faux depuis `image-without-codecs` (7 crates), le widget sans
décodeurs, alors que le repo décode déjà ses PNG à la main pour l'icône de
fenêtre (`icon.rs`, crate `png` déjà en dépendance). `icon::mark()` décode
une fois (`OnceLock`) et les deux emplacements partagent le même asset :
`tuxmix-mark-256.png`, rendu depuis `tuxmix-logo.svg` en blanc plat
(`rsvg-convert -w 256`), copié dans les deux dossiers assets comme le reste.

Passe de layout sur les zones qui se lisaient comme improvisées :

- **Top bar** : le chip `session` (Submix + Clock) était étiré sur
  `FillPortion(20)` dans un scrollable horizontal, ce qui peignait un grand
  pavé à peine rempli au milieu de la barre et laissait About orphelin à
  l'autre bout. Il se replie sur son contenu et forme un cluster d'outils au
  bord droit, About juste à côté.
- **Options (sidebar)** : les pilules « allumées » passent d'`ACCENT_DIM`
  (gris clair, 5 rangées qui criaient) à `SURFACE_HI` + liseré argent, et les
  rangées respirent (2 → 4 px). L'étirement des paires au bord du panneau
  était déjà bon, rien touché de ce côté.
- **Languette de pliage** : boîte 18×40 → capsule 14×52, chevron dessiné en
  canvas (`widgets/chevron.rs`) et non plus un glyphe de fonte. Deux causes
  au décalage : le padding par défaut du `Button` (5 px par côté) ne laissait
  aucune boîte de contenu dans 14 px, et les glyphes `›`/`▸` ont un côté
  d'approche qui décale l'encre d'environ 2 px du centre. Première version du
  widget invisible (points calculés depuis `bounds`, en coordonnées de
  layout, alors qu'un `Frame` de canvas a son origine au coin du widget) :
  vu sur capture, corrigé, re-mesuré (encre 3×8 px pile au centre).

Vérifié : `cargo test --workspace` (185), captures (mark dans la barre et
About, languette mesurée au pixel), binaires release reconstruits. Pas
touché : la palette du TUI.

## 2026-10-16 (suite 5) : l'état device devient vivant, la puce se range, Quick se recolle en haut

La puce était la dernière chose qui ment : une carte débranchée en pleine
session gardait son ancienne personnalité pour toujours, parce qu'un handle
mixer/USB ouvert continue de répondre après que la carte soit partie.

`RmeDevice::is_connected` (défaut `true` : un backend qui ne peut pas savoir
doit continuer à supposer le mieux plutôt que clignoter une fausse
déconnexion). **ALSA** : la carte doit encore se résoudre par nom ET son
`devnum` USB (enregistré à l'ouverture) doit encore correspondre — une carte
ré-énumérée réutilise l'index, l'id et tous les noms, seul le `devnum` bouge.
Piège attrapé en live : la première version testait le handle lui-même via une
itération du mixer, sauf que `snd_mixer` **met sa liste d'éléments en cache**
— elle répond encore sur un fd mort, la sonde disait "connecté" et la puce est
restée sur "Proprietary" pour une carte passée en CC (reproduit, puis corrigé).
**USB** : une ré-énumération doit retrouver la même `(bus, adresse)` que le
handle. **Mock** : flag + `TUXMIX_MOCK_DISCONNECT`. Le GUI sonde une fois par
seconde dans son Tick existant, affiche **Disconnected** en rouge (au-dessus
des mots de personnalité et du "Simulated" du mock), et **se reconnecte seul**
par le même chemin de backend qu'au démarrage, en ré-appliquant la scène
auto-sauvegardée comme au lancement. Les deux délégués `DeviceHandle` (GUI et
TUI) sont câblés — sans eux le défaut du trait (`true`) répondait en silence,
exactement le piège de la passe Class Compliant.

Puce : pleine largeur comme les autres rangées de la colonne, sur deux lignes
(une seule ligne fait passer "Class Compliant" à la ligne à la largeur par
défaut, vu en live), les mots deviennent **Proprietary / Class Compliant /
Simulated / Disconnected** et la flèche décorative (jamais cliquable) a
disparu. About dit les mêmes quatre mots dans sa ligne `Driving X (...)`.

Quick : le contenu est aligné en haut au lieu d'être centré verticalement, ce
qui laissait une bande morte entre la barre du haut et l'en-tête QUICK
CONTROL.

Vérifié : 189 tests (cartographie des états, modes d'échec du `devnum`, sonde
d'adresse USB, jamais de reconnexion en `--mock` explicite), débranchement /
rebranchement et bascule de mode en live sur la vraie carte, captures. Pas
touché : l'indicateur côté TUI (le délégué est en place, une ligne de footer
suffirait).

## 2026-10-17 (suite 6) : About devient un vrai modal, ouvert par le logo

Le bouton « About » du bord droit de la barre disparaît : c'est le lockup
mark + wordmark qui ouvre désormais le dialogue, comme le logo d'une app
ouvre ses informations. Il est enveloppé dans un `button` avec
`theme::ghost_button` : au repos rien ne bouge (fond transparent, le texte
garde son `ACCENT` explicite), au survol il gagne le même `SURFACE_HI` que
le reste de la barre, et le curseur main signale qu'il est cliquable.

Le panneau, lui, n'est plus un tiroir poussé après le contenu de la page
(ce qui le mettait sous la ligne de flottaison en Quick et après toutes les
tranches en Mixer). `view` empile maintenant `stack([base, about_modal])` :
un scrim noir à 55 % couvre exactement la zone cliente, un clic dessus
ferme, et la carte est centrée dans la fenêtre (`container().center_x` /
`.center_y` sur `Fill`). La carte reprend `SURFACE`, le liseré `BORDER`, le
rayon `RADIUS_MD` et une ombre portée (`theme::dialog`), largeur plafonnée à
420 px pour se lire comme un dialogue et non comme une page.

Deux `opaque` protègent les couches : le scrim avale les clics qui ne sont
pas sur la carte, la carte avale ceux qui sont dedans, sinon le clic sur
Close traverserait jusqu'au scrim et refermerait le dialogue par le
mauvais chemin. `stack` dispatche de la couche du dessus vers le bas et
s'arrête au premier événement capturé, donc l'ordre est le bon. Échap
ferme le modal avant d'annuler une édition en cours (test dédié), et
`ToggleAbout` reste non annulable.

Vérifié : 190 tests workspace (69 côté GUI, dont le nouvel ordre d'Échap),
capture du modal centré (centre carte 959,5 / 538 px contre 959,5 / 531 px
pour la zone cliente, l'écart venant de l'ombre), et un passage temporaire
du scrim en rouge opaque pour confirmer qu'il couvre bien toute la fenêtre
et rien en dehors. La première capture du modal était vide, ce qui a lancé
une fausse piste dans `stack`/`opaque` : le code réel s'est avéré correct
une fois le binaire reconstruit. Pas touché : le reste de la top bar.

## 2026-10-17 (suite 7) : la table des meters, trouvée sans source externe

Le backend ALSA ne mesurait que AN1/2 parce que le lecteur ne demandait
que deux canaux de capture. Le driver kernel expose douze canaux, mais
seule la correspondance des deux premiers était confirmée. Pour la
trancher sans source externe, on a utilisé le loopback du device : un ton
1 kHz à -30 dBFS sur PB1 (déjà routé vers toutes les sorties à -6 dB),
loopback activé sur une sortie à la fois (`amixer -c 3 cset numid=122..127
on`), et `arecord -D hw:3,0 -f S32_LE -c 12` pendant une seconde. Le
loopback injecte le bus de sortie dans les mots de record du même couple,
donc le canal chaud révèle la correspondance.

Table obtenue :

| capture | strip |
|---------|-------|
| 0/1 | AN1/2 |
| 2/3 | IN3/4 (bus PH3/4) |
| 4/5 | ADAT3/4 |
| 6/7 | ADAT5/6 |
| 8/9 | ADAT7/8 |
| 10/11 | tap de playback / FX send, pas une entrée |

AS1/2 n'apparaît nulle part : son loopback n'allume que le tap direct
10/11. Ses mots de record sont 4/5, que `babyface_capture_copy` saute
comme marqueur fixe. Sa strip reste donc en N/A ; l'exposer demanderait
un changement du driver kernel (passer à 14 canaux applicatifs, ou
sacrifier le tap FX). À noter pour `babyface-pro-linux`.

Côté code, `CaptureMeter` draine toujours les douze canaux, mais un
`INPUT_FOR_CAPTURE` les mappe vers les strips (10 des 12 entrées), et
`BabyfacePro::meters` remplit le vecteur par cette table au lieu des
quatre premiers indices. `DeviceHandle::has_input_meter` accepte
`0..=3` et `6..=11`, refuse 4/5, et garde `meters_available()` pour ne
pas mentir si le PCM n'a pas pu s'ouvrir. `TUXMIX_METER_DEBUG=1` reste
en place pour les prochaines vérifications matérielles.

Vérifié : 190 tests, capture GUI avec ADAT3-8 en tracks réels et AS1/2
en pointillés, et un ton bouclé sur ADAT3/4 qui allume bien le meter
ADAT3/4 dans le GUI. Loopbacks remis à off et scène auto non modifiée.
Reste ouvert : AS1/2 (driver), playback (PipeWire), sorties (N/A tant
que toutes les sources ne sont pas mesurées), parité TUI.

## 2026-10-17 (suite 8) : la TUI reçoit les mêmes meters

La TUI avait sa propre copie du `DeviceHandle` et n'appelait jamais
`RmeDevice::meters` sur le backend ALSA : tous les strips restaient en
`n/a`. Elle utilise maintenant `d.meters()` comme le GUI, et un
`has_input_meter` par canal (0-3 et 6-11, refus de 4/5) remplace le
booléen global pour la disponibilité des strips d'entrée. La closure de
`render_strips` acceptait déjà un booléen par strip, donc le rendu
n'avait pas besoin de changer.

Le double drain des meters de sortie, corrigé côté GUI, l'est aussi ici :
`output_meters_from` prend les niveaux déjà relevés dans le draw au lieu
de rappeler `input_meters()`/`playback_meters()`.

Vérifié : 190 tests, lancement réel sous `script` (pty 120x40), 13 `n/a`
(AS1/2 + 6 PB + 6 sorties) et 5 strips d'entrée réels, aucun panic.
Release TUI reconstruit.

## 2026-10-17 (suite 9) : les meters de playback via PipeWire

Le device n'a pas de registre de meter pour le playback, et le tap du
flux de capture (canaux 10/11) est un mixdown stéréo de tous les PB :
vérifié en jouant un ton sur PB1 puis PB2 à PB6, les deux canaux
s'allument à chaque fois, sans distinction. Impossible d'en tirer des
meters par PB.

La source correcte est le monitor du sink PipeWire, qui porte le mix de
playback avec les mêmes canaux que le device. Deux profils :
`stereo-fallback` expose un monitor 2 canaux (PB1 seulement), et
`pro-audio` un monitor 12 canaux (les six paires PB1-6). La découverte
se fait par `pactl --format=json list sources` (source dont le nom
contient « Babyface » et finit par `.monitor`, `sample_specification`
« s32le 12ch 48000Hz »), et on garde le monitor le plus large.

La capture lance `pw-record` avec `--target <sink>` et surtout
`--properties stream.capture.sink=true`. Piège attrapé en live : viser
le nom du monitor directement (`--target <sink>.monitor`) ne relie pas
le stream au monitor, PipeWire retombe silencieusement sur la source
par défaut (le micro du laptop). Le property est ce qui demande
vraiment la face monitor du sink.

Les pics sont calculés par canal, avec soustraction de la moyenne du
buffer avant la valeur absolue. Ce n'était pas nécessaire avec le vrai
monitor (moyenne nulle), mais la première version liée au micro du
laptop montrait un offset DC de 0,07 et 0,28 FS qui allumait le meter en
permanence ; garder ce DC blocker est une assurance cheap. Un watchdog
re-découvre le sink toutes les 2 s : sur un changement de profil le
sink est recréé (nom et nombre de canaux changent), l'ancien `pw-record`
reste vivant mais délié, donc il est tué et relancé. La disponibilité
suit `playback_tap_channels` : 2 = PB1 seul, 12 = les six paires, et un
tap absent laisse tout en `n/a`.

Vérifié : 195 tests workspace (74 GUI, dont 5 pour la découverte, le
parsing et les pics), ton stéréo à -20 dBFS sur PB1 (silence = aucune
barre, ton = barre jusqu'à -20), passage stéréo → Pro Audio → stéréo
avec redémarrage automatique du tap, et ton 12 canaux sur PB3 qui
n'allume que le strip AS1/2 PB. Release GUI reconstruit.

Limite à connaître : changer le profil PipeWire pendant que TuxMix
tourne casse le capture meter d'entrée ALSA (PipeWire reconfigure le
PCM sous lui), et peut faire disparaître la source d'entrée jusqu'à un
cycle de profil. Le remède simple : choisir le profil avant de lancer
TuxMix (l'app le lit au démarrage). Les meters PB, eux, s'adaptent au
vol. Le TUI reste sans meters PB pour l'instant (le tap est côté GUI).

## 2026-10-17 (suite 10) : AS1/2 enfin mesuré, côté driver aussi

Le dernier input manquant était AS1/2. Le commentaire du driver kernel
disait que les mots 4/5 du frame étaient un marqueur fixe, pas de
l'audio ; le loopback du device a montré le contraire : un ton sur PB1
avec le loopback AS1/2 actif apparaît sur les mots 4/5 (canaux de
capture 4/5 avec la map identité), et disparaît loopback off.

Map finale du driver, choisie pour ne pas casser l'existant :
`{0,1,2,3,6,7,8,9,10,11,4,5}`, soit ch0-3 = AN1-4, ch4-9 = ADAT3-8
(inchangés), ch10/11 = AS1/2 (mots 4/5). L'ancien tap playback (mots
12/13) n'est plus exposé ; le PCM reste à 12 canaux, désormais tous des
entrées. Le driver a été rebuild et installé via DKMS, et les docs
(`KERNEL-DRIVER.md`, `PROTOCOL.md`) corrigées.

Côté TuxMix, `INPUT_FOR_CAPTURE` mappe les deux derniers canaux vers les
strips 4/5, et `has_input_meter` accepte les douze entrées (GUI et TUI).
Un test unitaire vérifie que la table couvre chaque input exactement une
fois. Attention : un driver antérieur au 2026-10-17 expose encore le tap
playback sur ch10/11 ; le strip AS1/2 a alors besoin du driver mis à
jour.

Vérifié : 196 tests workspace, loopback AS1/2 qui allume le strip AS1/2
dans le GUI (et rien sans loopback), ADAT3/4 toujours sur ch4/5, AN1/2
sur ch0/1, PB1 via PipeWire en même temps. Release GUI reconstruit.

## 2026-10-17 (suite 11) : les meters de sortie, honnêtement

Les sorties étaient toutes en N/A : un booléen global
(`has_input_meters || has_playback_meters`) décidait pour toutes, sans
regarder le routage. La règle est maintenant par sortie :
`output_meter_available` parcourt les crosspoints non nuls du couple et
exige un meter réel pour chaque source routée. Toutes les entrées le
sont avec le driver à jour ; les PB dépendent du tap PipeWire (2 canaux
en stéréo, 12 en Pro Audio). Si une seule source routée n'est pas
mesurée, la sortie reste N/A au lieu d'afficher une somme partielle.

Conséquence assumée : en profil stéréo, le scène par défaut route PB2-6
à 25 %, donc les sorties restent N/A même avec un ton sur PB1. En Pro
Audio (12 canaux), elles deviennent réelles : vérifié en Quick view, la
destination PH3/4 s'allume avec le ton en Pro Audio et reste hachurée
en stéréo. La TUI utilise la même règle, mais sans tap PB : toute sortie
avec un crosspoint playback reste N/A là-bas.

Deux corrections attrapées pendant ce test :

- Le tap PB visait le sink par son nom ; quand le sink Pro Audio était
  suspendu, `pw-record` retombait silencieusement sur le sink par
  défaut (les haut-parleurs du laptop). Il découvre maintenant
  `pactl --format=json list sinks` et passe l'index du sink à
  `--target`, ce qui reste fiable même suspendu.
- Le backend USB annonçait des meters réels pour les 12 entrées alors
  que son flux ISO n'en mesure que 4 (`input_peaks()` rend quatre
  canaux). Les entrées 4-11 sont maintenant N/A, et les sorties qui les
  utilisent aussi.

Vérifié : 197 tests workspace (le test TUI des sorties mock en plus),
destination réelle en Pro Audio, N/A en stéréo, release GUI et TUI
reconstruits.

## 2026-10-17 (suite 12) : la TUI partage le tap playback

Le tap `pw_meter` vivait dans `tuxmix-gui`, donc la TUI n'avait aucun
moyen de mesurer les PB : elle affichait n/a partout et ses sorties
restaient n/a dès qu'un playback était routé. Le module déménage dans
`tuxmix-core` (`pub mod pw_meter`), la GUI l'importe depuis
`tuxmix_core::pw_meter`, et la TUI démarre le même tap une fois par run
(sauf en mock, où ses propres meters générés restent la référence).

Le draw draine le tap une fois, utilise ces niveaux pour les strips PB
et pour `output_meters_from`, et passe le nombre de canaux du tap à
`ui`. La disponibilité PB est par canal (`playback_meter_available`) et
la disponibilité des sorties TUI prend maintenant le tap en compte
(`output_meter_available(dev, tap_channels, ...)`), donc les sorties
deviennent réelles quand tous les PB routés sont couverts (12 canaux
en Pro Audio).

Vérifié : 197 tests workspace, TUI en stéréo avec PB1 à 0 % et PB2-6 en
n/a, sorties n/a ; TUI en Pro Audio avec les six PB et les six sorties
réelles à 0 %. Release GUI et TUI reconstruits.

## 2026-10-18 : le capture meter d'entrée se rouvre tout seul

Le `CaptureMeter` ne récupérait que les xruns et les états suspendus ;
toute autre erreur laissait le PCM mort jusqu'au redémarrage de l'app.
Le thread ferme maintenant le PCM, le rouvre avec un backoff (100 ms
jusqu'à 2 s), et expose `is_connected()` / `reconnects()` pour ne pas
afficher de pics périmés.

Vérifié en live en débindant/rebindant l'unité USB deux fois pendant que
le meter tournait : `None`, puis deux reconnexions (`reconnects=2`) et
retour des niveaux. En revanche, la limite documentée plus haut sur le
changement de profil PipeWire ne s'est pas reproduite avec le module
DKMS 0.1.0 : les passages stéréo → Pro Audio → `off` → stéréo ont laissé
le PCM vivant, sans aucune reconnexion. À re-tester si le symptôme
revient.

## 2026-10-20: visual consistency pass (sidebar, strips, Matrix, top bar)

User request: a UI that feels "properly pro, modern and finished". Done
view by view, with a `--mock` capture after each change.

- **VU meters** (`widgets/fader.rs`): the ruler numbers move off the
  meter into a lane of their own (`[meter 9 px][1][ruler 12 px]`, still
  `METER_RULER_W` in total). Printed on the wash they collided with the
  fill (and with the gap between a linked pair's two bars), and the wash
  had to stay translucent just so they could be read. This reverses the
  earlier "numbers on the meter, like TotalMix" call: put it back if
  that matters more. The fill now uses fixed zones (green up to -12 dB,
  amber up to -3, red above, `METER_ZONES`) instead of tinting the whole
  bar by its peak: with an opaque fill, the old rule turned a hot signal
  entirely red.
- **Strip cards**: per-type tint 0.10 -> 0.03. The color stays on the
  MIC/INST/ADAT tag; the section headers already sort the strips. The
  strip's collapse "-" and a collapsed strip's "+" take the icon-button
  style (`toggle_button`, `ICON_BTN_W` x `ICON_BTN_H`).
- **Sidebar**: the Options pairs and `all/submix` become real segmented
  controls (`theme::segment_track` + `segment_cell`); Snapshots and
  Layouts become two-column grids (`slot_grid`, `segment_button` style),
  so the column fits without scrolling at 1080p; every cell label is
  centered.
- **Top bar**: the clock button becomes a captioned "Clock" field, sized
  like the Submix pick list (`theme::field_button`, ring lit while the
  drawer is open).
- **Matrix**: `theme::matrix_cell` tiles (`RADIUS_XS` instead of 10 px,
  background toward green by gain, the selected submix's columns
  lifted), a gap after each output pair and between source groups,
  HARDWARE INPUTS / SOFTWARE PLAYBACK captions, and one bus label per
  pair in the footer instead of two.

Verified: `cargo test --workspace` green, captures of all three views.
Not touched: the TUI palette, the Device settings drawer and About (not
capturable without clicking; `xdotool` is unreliable on this session).

## 2026-10-20 (cont.): the sidebar becomes a real panel, the device drawer a popover

**Fold control.** The capsule tab that straddled the mixer/sidebar
boundary as a `stack` overlay is gone (it belonged to neither side and
read as a scrollbar fragment). The panel now has a title row, "CONTROLS"
plus a "toggle sidebar" icon button on the right (`widgets/panel_icon.rs`,
canvas-drawn, replacing `widgets/chevron.rs`; the right-hand column is
filled while the panel is open). Collapsed, the panel is a 34px rail with
the same button at the same height and the device status dot under it, so
a disconnect stays visible. The panel's inner edge is a 1px `BORDER` line:
the resize strip draws it at rest (`widgets/splitter.rs`) and thickens it
on hover/drag; the rail draws its own. `theme::tab_handle` and the
`TAB_*` constants are gone with the tab.

**Panel headers.** The whole header row is the collapse toggle
(`theme::header_button`, no fill, the chevron brightens on hover), with a
▾/▸ chevron instead of the 10px "−"/"+" at the end of the rule.

**Device settings.** No longer a full-width drawer docked at the window's
bottom-left: a 320px popover card anchored under the top bar's Clock
field (`POPOVER_TOP`), in CLOCK / OUTPUT / GLOBAL sections with a shared
caption column, the knobs captioned underneath, and the five global flags
as a two-column toggle grid. It closes on Close, the Clock field, Escape
(after the About modal, see `escape_closes_the_device_popover_after_the_modal`)
or any click outside it.

**Bug found while testing that: click-outside never worked.** Both the
popover's first draft and the existing About modal put a click catcher
*under* the card in a `stack`. `Stack::update` (iced_widget 0.14.2,
`stack.rs`) levitates the cursor for every lower layer as soon as an upper
layer reports a mouse interaction, and the card's full-window container
does, so the scrim never saw a click: About only closed via its button or
Escape. Both now use one layer, `opaque(mouse_area(container(opaque(card))))`:
the card captures its own clicks and `mouse_area` acts only on uncaptured
ones (`mouse_area.rs` returns early on `is_event_captured`). About's Close
became a ghost button, matching the popover.

**Testing.** Verified by real clicks in an isolated Xvfb display (`Xvfb :99`
plus `xdotool`, the app in `--mock`): unlike XWayland on the KDE session,
clicks land on exact pixels. Checked: fold/unfold and the rail; a header
click folds Options; popover open, stays open on an inner click, closes
outside and on Escape; About opens from the mark, stays open on an inner
click, closes outside and on Escape. Without a window manager the window
needs an explicit `xdotool windowfocus` before key events reach it.
`cargo test --workspace` green.

## 2026-10-20 (cont. 2): the sidebar's skeleton, decided against TotalMix and the driver

The sidebar still carried controls copied from a TotalMix screenshot
before anyone knew what they did. Each one was checked against RME's
Control Strip documentation (docs.rme-audio.com, "Control Strip"), this
app's `RmeDevice` trait and the kernel driver's ALSA controls
(`babyfacepro-ctl.c` in the driver repo), then made real or removed.

- **M** now follows TotalMix's Mute Master: "As soon as any Mute button
  is pressed, the Mute Master button lights up ... With this button all
  selected mutes can be switched off and on again." Lit while any channel
  is muted; a press clears those mutes (`last_cleared_mutes`), the next
  restores them. It used to mute *every* channel (a panic button TotalMix
  does not have) and stayed dark while a single channel was muted. Same
  shape as **S**, which already matched.
- **F** is real: TotalMix's temporary fader group ("A Shift-click on a
  fader adds the fader to the temporary fader group ... deleted by a
  click on the F symbol"). Here that group is the strip multi-selection
  (Ctrl/Shift-click), whose faders already move together relatively, so
  F lights while a selection exists and a press sends `ClearSelection`.
- **DIM** is new in the row. The driver exposes `Dim Switch` and the
  front-panel DIM button already toggled it through `babyface.rs`, but
  the GUI had no control for it at all. `Message::DimToggle`,
  RME-protocol only (`needs_protocol_features`), not undoable (Dim is not
  part of a `Scene`).
- **"FX show 0%"** is gone. TotalMix's FX button opens the Reverb/Echo
  window, and on the Babyface Pro those effects are computed on the host
  CPU by RME's Windows/macOS driver (the hardware only has the FX send,
  `FX Send Volume`, feeding hidden channels). Nothing computes them on
  Linux, so the row could never mean anything.
- **Options** keeps one real row, "mixer: 3 rows / 2 rows" (TotalMix's
  "2 Row": Hardware Inputs and Software Playback side by side, outputs
  underneath; `Message::SetTwoRow`). It only takes effect when both rows
  fit next to each other, otherwise the stacked layout stays. Dropped:
  "routing: submix/free" (no multi-submix editing), "meters: post fx/RMS"
  (no FX, no numeric level readout), "show: names/trim" (no channel
  renaming, no TotalMix trim mode), "solo/pfl mode" (solo stays the
  hardware's exclusive solo). `SkeletonPair`/`SkeletonPairs` and
  `Message::ToggleSkeletonPair` are deleted.
- **Mixer Layout** loses its "all/submix" row (layouts are not scoped per
  submix in this model).
- **Snapshots** gain TotalMix's "modified" cue ("As soon as the mixer
  state is changed the button starts flashing"): the selected slot shows
  an amber dot once the mix changes after a recall or store
  (`TuxMix::snapshot_dirty`, set by `changes_mix`, which is the undoable
  messages plus fader drag steps and undo/redo).
- The global row's buttons have tooltips.

Also fixed on the way: `mixer_view`'s `available_width` measured against
the whole window, ignoring the sidebar, so a strip row could run under
the sidebar without switching to its scrolling form. It now subtracts
the sidebar (open or collapsed). The 2-row decision depends on it.

Verified in Xvfb with real clicks: 2 rows lays the whole mixer out
without scrolling at 1920x1080; DIM lights; a fader move puts the dot on
Mix 1; Ctrl-clicking two strips lights F and F clears it; muting one
strip lights M and M clears it. `cargo test --workspace`: 206 passed.

## 2026-10-20 (cont. 3): GUI preferences, channel names, Quick destination picker

**Preferences persist** (`tuxmix-gui/src/prefs.rs`). The window's own
layout, as opposed to the mix (which stays in the shared auto-saved
scene), is written to `$XDG_CONFIG_HOME/tuxmix/gui.json` (else
`~/.config/tuxmix/gui.json`): view, sidebar open/width, which sidebar
panels are open, 2-row mixer, zoom, channel names, "show original
names". Every field is optional on read, a file that does not parse is
ignored, values are clamped to what the UI itself can reach
(`apply_prefs`), and writes go through a temp file + rename. A change
marks `prefs_dirty` (`changes_prefs`), flushed on the next 50 ms `Tick`
and on window close, so a sidebar drag writes once per tick at most.
`prefs_path` is set by `main` only: tests build state through `app::new`
and never touch the user's config. `--view` still overrides the saved
view. The Xvfb test script points `XDG_CONFIG_HOME` at a throwaway
directory for the same reason.

**Channel names.** Double-click a strip's name to rename it: the name
becomes a focused, pre-selected text field; Enter keeps it, an empty name
restores the hardware one, Escape cancels. The name's `mouse_area`
forwards single clicks as `StripClicked` (iced's `mouse_area` captures
every press once it has a double-click handler), so Ctrl/Shift-click
selection still works on the name and a double-click there no longer
also collapses the strip. A name is a GUI label keyed by the strip's
channel (a linked pair's left channel), never written to the device
model, so OSC addresses, scenes and the TUI keep the hardware names. It
shows on the strip (`finish_params`, applied after pair-name joining so
"Vocals" replaces "AN1/2" whole), in the Quick pickers and in the Matrix
row groups and output footer (`user_label`). The Options panel gains
TotalMix's "Show Names" as "names: custom / original".

**Quick view.** The destination could only be changed from the top bar's
Submix field. Each block is now caption, picker, strip: a Source picker
over the source strip and a Destination picker over the destination
strip (the same `SelectOutput` as the Submix field, so both stay in
sync), both strip-wide. The destination strip is named and metered like
the Mixer's output strip ("AN1/2" with both channels' meters for a linked
pair, it showed "AN1" and one bar).

Verified in Xvfb: renaming AN1/2 to "Vocal" (strip stays expanded, file
written), switching to 2 rows and folding the sidebar, then restarting
without `--view`: Mixer, 2 rows, folded sidebar and "Vocal" all come
back. Destination picker to PH3/4 moves the top bar's Submix too.
`cargo test --workspace`: 214 passed.

## 2026-10-20 (cont. 4): undo that covers every edit, and a production Matrix

**Undo/Redo, reported as not working.** The stack itself was sound
(`Undo`/`Redo` swap scenes correctly, the tests prove it); what fed it was
not:

- Fader wheel spins and every Matrix edit arrive as `VolumeChanged`,
  which `is_undoable` excluded (only a fader *press* opened a step). None
  of them could be undone.
- Knob turns (pan, gain, trim, EQ, pitch, width) pushed one step per
  movement message, so undoing one turn took dozens of presses.
- A bug of this same day: `Message::MatrixHover` landed in
  `changes_prefs` instead of the `is_undoable` exclusions, so every
  Matrix cell the pointer crossed pushed an empty step, and Undo
  "undid" hovers. Regression test: `hovering_the_matrix_is_not_an_edit`.
- No keyboard shortcuts at all.

Now a continuous control is one step per gesture (`UndoGesture`,
`undo_gesture`): messages on the same control without a pause longer
than `UNDO_COALESCE` (700 ms) share the step, letting go
(`RangeCleared`) or undo/redo ends it, and a different control starts a
new one. `VolumeChanged` is undoable again on that basis. Ctrl+Z,
Ctrl+Shift+Z and Ctrl+Y work, unless a focused text field took the key
(`event::Status::Captured`), which keeps its own undo.

**Matrix.** Rebuilt against RME's own Matrix documentation
(docs.rme-audio.com, "The Matrix"):

- Cells are a dedicated widget (`widgets/crosspoint.rs`) instead of
  hidden faders. The hidden fader took every wheel event (scrolling the
  grid rewrote crosspoints instead) and mapped the whole -inf..+6 dB
  range onto the cell's 20 px. Now: the drag is relative (a press never
  moves the value, `DRAG_TRAVEL` = 150 px sweeps the range, Shift is
  fine), Ctrl+click toggles off / 0 dB as in TotalMix, double-click
  resets, and the wheel scrolls.
- TotalMix's colors: green = 0 dB, raised grey + number = other gain,
  blue = the source is muted, red = its phase is inverted, dark well = no
  routing. Values are signed above unity ("+3.0").
- Hover crosshair: the cell's row and column labels (and bus label) light
  up, and the caption reads the cell out ("AS1 -> Out 3 (PH3/4 L):
  -14.6 dB"); with nothing hovered it lists the gestures. Hover truth
  lives in the app (`matrix_hover`), not in each cell: during a drag the
  pointer crosses other cells, and a per-cell flag went stale.
- Frozen panes, TotalMix's "floating" labels: the Out 1-12 header, the
  output masters row and the bus labels stay put while the source rows
  scroll. The source area only gets a fixed height when it does not fit
  (`responsive`): a column lays its children out in order, so a
  self-sizing scrollable took the room before the output row and pushed
  it off the panel.
- Mono sources (AN1-4) show their pan-decoded value per side, but a drag
  moves the stored gain from where it is (`Crosspoint::value` vs `shown`),
  so it does not jump.

Verified in Xvfb with real input: hover readout and crosshair; a 40 px
drag lands at -14.6 dB (not the full range); mid-drag the readout stays
on the dragged cell; Ctrl+click turns it off; Ctrl+Z twice returns to
-14.6 then 0.0, Ctrl+Shift+Z back to -14.6; at a 600 px window the wheel
scrolls the sources with the header and output rows fixed and no value
changed. `cargo test --workspace`: 226 passed.

Testing note: a `git worktree` build of an older commit that shares
`target/` overwrites `target/debug/tuxmix-gui`; rebuild before testing.

## 2026-10-20 (cont. 5): the Options switches must always do what they show

User report: the Options panel "does not work". Reproduced at a 1410 px
window. "2 rows" only applied when the input and playback blocks fit side
by side, and silently kept the stacked layout otherwise, so the switch lit
and nothing changed. It is now always honored, and the side-by-side row
scrolls sideways when it is wider than the window (`responsive_row`, like
any other over-wide strip row). "names: custom / original" had nothing to
switch until a strip was renamed; it is now inert and dimmed until then,
with a tooltip saying how to rename (`segment_cell` dims a side that has
no `on_press`). Verified in Xvfb at 1410 px: 2 rows lays out side by side
with a sideways scroll; names is dim with its hint, becomes live after a
rename, and "original" shows the hardware name again.

## 2026-10-20 (cont. 6): a click away accepts an inline edit

User report: after typing a strip name, clicking elsewhere should accept
it. It left the field open (and the typed dB field the same). iced 0.14's
`text_input` has no blur callback, but it does unfocus itself on a press
outside it, so: every left press in the window is sent as
`Message::PointerPressed` by the global listener, and while a field is
open that asks iced whether the field still has focus
(`operation::is_focused`); `FieldFocus(field, cid, false)` then commits
through the field's own `RenameCommit`/`EditCommit`. The answer carries
the strip it was asked about, so a late one cannot commit a newer edit.
The press that opens a field (the double-click's second click) reaches
the listener after the widget's own message and is skipped
(`field_opening`). Double-clicking another strip's name accepts the name
being typed first. The dB field also opens focused and selected now (it
needed an extra click before typing did anything). Escape still cancels.
Verified in Xvfb: typing, clicking inside the field and typing on keeps
it open; a click away accepts the name; a double-click on a dB value,
"-10", a click away sets the fader to -10.0 dB. `cargo test --workspace`
green.

## 2026-10-20 (cont. 7): channels held by the M/S masters stay marked

User request: once the sidebar's Mute master has switched the mutes off,
the channels it will bring back should still show, dimmed. That is what
TotalMix does too. New `theme::armed_toggle_button(active, armed, color)`
(`toggle_button` is now its `armed: false` case): armed and not active
draws the button's own color as a dimmed outline and tint instead of a
fill. A strip's M is armed when `mute_armed(state, cid)`: the master's
last press cleared it (`last_cleared_mutes`), it is not muted, and nothing
is muted at all (a new mute makes the master's next press clear that one
instead, so the old set is no longer what it would restore). The same for
S and `solo_armed`. The master buttons themselves show armed while they
hold something, and their tooltips and the strip tooltips say so.
Verified in Xvfb: muting AN1/2 and IN3/4 lights the master; pressing it
leaves both strips' M and the master as dimmed blue outlines, an
untouched strip stays neutral. `cargo test --workspace` green.

## 2026-10-20 (cont. 8): polish pass — flyout cards, slot states, discoverability

- **Strip flyouts are cards.** The settings, trim and EQ panels used the
  top bar's flat fill (no border, a shade off the page), so only their
  controls showed, floating. They now share `flyout_card` (the strip's
  own `theme::panel`), and read as the strip opened up. The route list,
  which floats over the next strips, is a raised `theme::dialog` card,
  its current bus the graphite thumb rather than the white "on" fill.
- **Snapshot and layout slots show whether they hold anything.** Empty
  slots are dimmed (`stored_snapshots`, read once at startup and kept in
  step by `SnapshotStore`; layouts already had `layouts`), each slot's
  tooltip says "Recall Mix 3" or "Empty: select it, then store", and the
  store action names its target ("store to Mix 3"), disabled with "select
  a slot to store" until a slot is picked (it looked live and did
  nothing).
- **A simulated session no longer touches the real snapshot files.**
  Found while testing the above: `--mock` stored "Mix n" into
  `~/.local/share/tuxmix/scenes/`, where the real ones live (overwriting
  them with simulated data) and recalled the real ones into the
  simulation. The mock keeps them in memory (`mock_snapshots`), as its
  auto-save never persists. (The one file this created during testing was
  checked to be new, not an overwrite, and removed.)
- **Shortcuts are listed.** The About dialog gains a Shortcuts section
  (Tab, undo/redo, zoom, F11, Esc, Ctrl/Shift-click, the double-clicks,
  Shift-drag); undo/redo tooltips show their keys.

## 2026-10-20 (cont. 9): disconnect banner, window title, minimum size

- **Disconnected banner.** While the device is gone, a full-width line
  under the top bar says so and what happens next ("... reconnects on
  its own and restores the mix when it is back"). Before, the only sign
  was the sidebar chip's small red word, while the mixer kept looking
  live. Checked with `TUXMIX_MOCK_DISCONNECT=1`.
- **Window title** names the device and its state ("TuxMix - Babyface
  Pro FS", "... (simulated)", "... (disconnected)") for the taskbar and
  window switcher, instead of a fixed "TuxMix - RME Mixer".
- **Minimum window size** 960x600: below that the top bar's tools and the
  sidebar no longer fit beside a strip row.
- A collapsed strip's M/S labels go from `TEXT_MICRO` to `TEXT_XS`, and
  the Mixer caption uses the same "·" separator as the others.

## 2026-10-20 (cont. 10): larger targets for folding the sidebar

Asked whether double-clicking the panel should fold it: not the panel
body, whose buttons (M/S, slots, groups, switches) are clicked in quick
runs and would fold it by accident. Instead, two places with nothing else
to hit: a single click anywhere on the collapsed rail opens the panel
(the whole rail, not only its 26px button), and a double-click on the
open panel's "CONTROLS" title row folds it, like a title bar. The toggle
button captures its own presses, so it never counts twice. Verified in
Xvfb: a single click on the title does nothing, a double-click folds, a
click mid-rail opens, the icon toggles exactly once in both states.

## 2026-10-20 (cont. 11): the top-right corner, regridded

User report: the Submix/Clock cluster looked dropped into the corner. It
was the bar's only boxed element (`chip`), and the bar spanned the whole
window above the sidebar, so the cluster aligned neither with the
sidebar's edge nor with its "CONTROLS" title, which sat on a second line
below it. Now the sidebar runs the window's full height and the top bar
spans the views' column only (`view`: `row![column![top, banner, view,
osc log], sidebar]`). The bar has a fixed height, `theme::TOP_BAR_H`
(48), and the sidebar's title row is sized against it, so "CONTROLS" and
the fold toggle sit on the bar's line, open or folded, and the device
chip starts where the views do. Submix and Clock are flat captioned
fields at the bar's right end, against the sidebar's edge (`chip` and
`v_divider` are gone). The device popover's anchor follows: right of it
is now the sidebar (`sidebar_px`, which `mixer_view` uses too). Verified
in Xvfb, open and folded, popover included.

## 2026-10-20 (cont. 12): finding the device settings

User report: nobody would guess the sample rate (or pitch, MS Proc, the
global flags) lives behind a top-bar field captioned "Clock". No separate
settings page (a dozen settings, already in sections), but two honest
ways in. The top-bar field now reads `⚙ 48 kHz · Internal ▾`
(`rate_label`), so the two most-checked values are always on screen and
the gear says it opens settings; a tooltip lists what is inside. And the
sidebar's device chip is a button (`theme::chip_button`, ring on hover and
while open, an honest `▾` again) opening the same popover: the device's
settings are one click from the device. Verified in Xvfb: rest, hover,
click opens the popover with both entry points lit.

## 2026-10-21: one home for the device

Follow-up to cont. 12. The device chip's `▾` read as "dropdown" while it
opened a settings panel, and the top-bar field opening the same popover
made two doors for one room. The sidebar's device card is now the one way
in: name with a gear, state, then "48 kHz · Internal" (`rate_label`),
the whole card a button with a tooltip, the popover opening level with it
just off the sidebar's edge (`POPOVER_TOP` = `TOP_BAR_H`). The top bar
keeps only Submix, which is about the view, not the device. With the
panel folded, the rail shows a gear under the status dot that opens the
same popover without unfolding. `theme::field_button` is gone. Verified
in Xvfb: card, popover beside it, a rate change to 96000 shows on the
card, the rail gear opens it folded.

## 2026-10-21 (cont.): sample rate and buffer size, from the sound server

User asked about missing settings, buffer size first. Found on the way: on
the kernel-driver backend the "Sample rate" list did nothing (the ALSA
backend's `set_sample_rate` is the trait's no-op) and the "48 kHz" shown
was the model's constant, not the card's rate. That is structural: with
the kernel driver the sound server opens the card, so PipeWire's graph
clock is what the hardware runs at, and the buffer size (the Windows ASIO
setting) is PipeWire's quantum.

`tuxmix_core::pw_clock` reads and forces them through `pw-metadata -n
settings 0` (`clock.rate`/`clock.quantum`, overrides
`clock.force-rate`/`clock.force-quantum`, `0` = none), no build
dependency, like `pw_meter`'s `pw-record`. Device settings gains an
"Audio engine · PipeWire" section: sample rate and buffer size pickers
with "Auto (PipeWire's value)" first, the resulting latency per buffer,
and a line saying it is system-wide and lasts until PipeWire restarts.
The device card reads "48 kHz · 64 smp · Internal" from the live clock,
re-read every 3 s off the UI thread (`EnginePoll`). Decided with the
user: session-only overrides, re-applied at launch from the preferences
(`engine_force_rate`/`engine_force_quantum`, `restore_engine`); a saved
"Auto" is not re-sent, so launching never lifts another tool's override.

Per backend: kernel driver -> PipeWire (above; with no PipeWire the
section says so and the card shows the clock source only, since there is
no true rate to show); USB backend -> keeps its own device sample-rate
list in the Clock section (it streams the device itself); mock -> a
simulated clock in memory, so `--mock` and the tests never touch the real
PipeWire. Verified: simulated section and card in Xvfb (128 samples ->
2.7 ms, card "48 kHz · 128 smp"); the live path with the ignored test
`pw_clock::live_read_and_neutral_write` (reads the real clock, writes back
the values already set), PipeWire left exactly as it was.

Not done, and why: input sync/lock status (ADAT/SPDIF) is not exposed by
the driver; it needs the status register decoded on the driver side first.

## 2026-10-21 (cont. 2): the latency shown is the card's

The buffer-size control set PipeWire's quantum and showed the quantum's
latency, but with this project's own WirePlumber rule
(`tools/alsa/wireplumber-rme.conf`: `api.alsa.disable-tsched = true`,
`api.alsa.period-size = 256`) the card runs fixed 256-frame hardware
periods whatever the quantum. Measured on the card while playing:
`/proc/asound/card0/pcm0p/sub0/hw_params` = period 256 / buffer 512 with
the graph at quantum 64. So the latency line now comes from the card's
own open stream (`pw_clock::card_stream`, read with the clock every 3 s):
"5.3 ms per period (256 samples at 48 kHz)", plus an amber note when the
card's period differs from the quantum, saying the buffer size does not
reach the card and why. Idle, it shows the quantum's latency and says the
card's own period shows while audio plays. The device card prefers the
card's stream too ("48 kHz · 256 smp"). Buffer sizes gain 48 and 96 (1
and 2 ms at 48 kHz, whole USB packets); nothing below 32, the driver's
default `urb_frames_min` and PipeWire's default `clock.min-quantum`
(16 needs the module loaded with `urb_frames_min=16` and drops capture
buffers, see the driver's KERNEL-DRIVER.md).

Making the card actually follow the buffer size means changing that
WirePlumber rule (it exists for an August crackle/STOP-START bug), which
needs a listening test on the hardware: not done here.

**Bug found while testing, fixed:** a buffer size picked in a `--mock`
session was saved to the preferences and forced on the real PipeWire at
the next real launch. It happened in this very test (a leftover test
config replayed "128" onto the user's PipeWire for ~15 s; reverted to the
recorded `0` at once). A simulated session now changes its simulated
clock only, never the remembered choice
(`a_simulated_session_never_changes_the_remembered_engine_choice`); the
Xvfb harness now clears its config dir on every start.

## 2026-10-21 (cont. 3): 16 and 24 samples, when the driver can run them

After real-time 10-minute soaks on the card (driver repo, KERNEL-DRIVER.md,
2026-10-21: 24 and 16 frames clean with the module loaded
`urb_frames_min=8 nurbs=16`; the default floor is 32; 8 still loses
capture buffers), the buffer-size list offers 16 and 24 only when the
driver's period floor allows them (`pw_clock::driver_period_floor`, the
module's `urb_frames_min`, read at launch into `driver_floor`). With the
stock module the list starts at 32 and the note under it says what 16
and 24 need. 8 is never offered. The mock stands for the stock driver.

## 2026-10-21 (cont. 4): the rule now lets the card follow the buffer

Objective bench of the WirePlumber timing rule (60 s of silent 12-channel
full-duplex per point at 48 kHz; xruns from `pw-top ERR`, period from
`/proc/asound/card0/pcm0{,c}/sub0/hw_params`), then a 10-minute soak:

- IRQ/polled scheduling (`api.alsa.disable-tsched = true`) with
  `api.alsa.period-size`/`period-num` removed: the card follows the graph
  quantum exactly (256->256, 64->64, 32->32 frames, 3 periods, buffer =
  3 x quantum), 0 xrun at 256/64/32, and 0 xrun over 10 min at 32
  (buffer 96 = 2.0 ms). That is the new rule.
- Timer-based scheduling (`api.alsa.disable-tsched = false`) is
  unreliable, not reproducibly broken: period 1024 / buffer 16384
  whatever the quantum, with stop/start loops that can start after tens
  of seconds. One run looped at 256/64/32 (749-1492 xruns in 8 s);
  another was clean at 256 for 60 s, then looped at 64 (16k xruns) and at
  32. A 60 s clean run proves nothing, so the August crackle is not
  fixed for tsched mode.
- "No timing props at all" is not tsched on this build: PipeWire already
  defaults `disable-tsched` to true, so it behaves like the new rule.
  Keeping the prop explicit in `tools/alsa/wireplumber-rme.conf` stops a
  future default change from silently reactivating the bug.
- The old comment claimed the period was floored at `frames_per_urb`;
  the floor is `urb_frames_min` (32), proven by the 32-frame run. Fixed
  in the rule's comments.

With `clock.quantum` at its default 64 the card now runs 64 (1.33 ms)
instead of the old pinned 256 (5.33 ms). The buffer picker reaches the
card for the first time; 32 is validated end-to-end through PipeWire.

The bench is reproducible with `tools/alsa/bench-pw-timing.sh`
(variants current/pinned/tsched; the rule is backed up and restored
byte-exact, `clock.force-quantum` is reset).

## 2026-10-21 (cont. 5): 256 by default, lower on request

The rule now also sets `node.latency = "256/48000"` on both RME nodes:
the card runs 256 (5.33 ms, TotalMix's default) unless something asks
for less, instead of PipeWire's global `clock.quantum` (1024 on a stock
PipeWire, 64 on the author's machine). Measured on the card, a fresh
open each time: a default client -> period 256 / buffer 768; a client
asking 128 -> 128; asking 64 -> 64 (the graph's driver node at quantum
64); asking 4096 -> 256. 0 xrun throughout. `clock.force-quantum`
(TuxMix's picker) still overrides it. The picker's first entry is now
plain "Auto": it used to show `clock.quantum`, which is no longer what
the card runs; the latency line shows the real period.

## 2026-10-21 (cont. 6): layout that uses the screen, and a remembered window

- **Mixer rows: auto by default.** On a 1920 px window the three stacked
  sections used half the width and pushed the outputs below the fold.
  `RowMode` replaces the `two_row` switch: `Auto` (default) takes TotalMix's
  2-row layout when inputs and playbacks fit side by side and 3 rows
  otherwise; `Three`/`Two` force it. Options shows "mixer rows: auto | 3 |
  2" (one word per cell: "3 rows"/"2 rows" wrapped in the 210 px column).
  An older preferences file keeps its choice: `two_row: true` reads as
  `Two`, `false` (just the old default) as `Auto`; `two_row` is read and no
  longer written.
- **Matrix panel hugs the grid** instead of running to the window's edge
  as an empty frame (the sideways scrollable and the output hairline had
  `Fill` widths); it still scrolls sideways in a narrow window.
- **Window size is remembered.** Kept in `window_size` from `Resized`
  (`Message::WindowSize`) and written at close only (`SaveNow`), so a drag
  does not rewrite the file 20 times a second; `main` opens the window at
  it, floored at the 960x600 minimum. Not exercised in Xvfb (no window
  manager to send the close request); covered by
  `the_window_size_is_kept_and_written_at_close`.
- The mock's simulated clock defaults to 256 samples, what the real card
  now runs with nothing forced.

## 2026-10-22: solo on linked pairs, and buttons that do nothing on the card

User report: S never lights, and the buses' settings buttons do not work.
Both checked on the real card (kernel-driver backend, in Xvfb, every
change reverted).

- **Solo on a linked pair (the real bug, both hardware backends).** A
  linked pair is soloed one channel at a time (`set_input_solo` /
  `set_playback_solo` call `set_solo` for L then R), and `set_solo` is an
  exclusive solo: soloing R cleared L's flag and zeroed L's sends. The
  strip shows L, so S never lit, and a soloed pair played one side only.
  The mock has no exclusive solo, which is why it never showed. Fixed in
  `babyface.rs` and `usb.rs`: the exclusive pass spares the soloed
  strip's stereo partner when the pair is linked. Verified on the card by
  reading the driver's crosspoint controls while soloing IN3/4: AN3 and
  AN4 sends untouched, every other source (AN1...) zeroed, all restored
  on un-solo; the strip's S lights.
- **Outputs lose their S.** Both hardware backends ignore an output solo
  (`set_solo` returns early: TotalMix has none), so it lit only in the
  mock. Output strips now show M and C; a collapsed output keeps an empty
  slot so the meters stay aligned.
- **The buses' settings work on the card** (playback and output STEREO
  split and relink, checked), but a playback had two buttons for one
  state: the strip's "SP" (stereo split) and the flyout's STEREO, since a
  playback pair's link is `!split`. "SP" is gone; STEREO has a tooltip
  saying what it does, and is inert with a reason for a playback in Class
  Compliant mode (the split is an RME-protocol register).
  `Message::StereoSplitChanged` and `StripParams::has_split`/`split` went
  with it.

**Quick view fills the height.** The two Quick strips were a fixed 1.8x,
which left the bottom half of the view empty at 1080p. They now grow to
fill the view's height (`quick_fit`), between 1.8x (the old size, which
still fits 1280x800) and 3x; measured at zoom 1 and multiplied by the
zoom, so Ctrl+zoom still grows them and the view scrolls once they no
longer fit. Checked at 1920x1080 and 1280x800.

## 2026-10-22 (cont.): the TUI catches up on readability

Looked at the TUI in a virtual terminal (`tmux`, `--mock`). A strip was one
text line that ran into its neighbor ("0dB +4dBAS1/2"), the fader was not
drawn at all (the mixer is keyboard-driven, but a level you cannot see is
a level you cannot trust), the meter was a one-line percentage gauge, the
footer printed `IN:IN:0` and every key for every section, and the top bar
listed all keys on one overflowing line.

- **Strips are blocks** (`render_strips`, `StripView`): name (cut with an
  ellipsis, never into the next cell) and type tag, a vertical fader and
  a vertical meter side by side, the level and pan, then badges that wrap
  (M blue, S amber, 48V, PAD, Ø, gain, sensitivity, SPLIT, LOOP, CUE).
  The selected strip gets a background and a `▸`. The fader and meter use
  the GUI's tapered -60..+6 dB law (`taper`), so a level sits at the same
  height in both interfaces; the meter is green to -12 dB, amber to -3,
  red above, dashed when the backend has no reading.
- **The footer shows what the focused section can do** ("Playback 0 │
  +/-:level ... m:mute s:solo ,/.:pan n:split t:stereo │ arrows:move
  Tab:matrix q:quit"), and the RME-protocol keys only when they work; the
  top bar keeps the device-wide keys.
- **No solo on outputs** here either: the key is ignored on the outputs
  section and no S badge is drawn (neither hardware backend has one).

Not done in the TUI: custom channel names and the saved window layout
(GUI-only preferences today), and the audio-engine (PipeWire) readout.

## 2026-10-22 (cont. 2): scale — a visible zoom, fit on request, a saner sidebar

Looked at the scale in a live window (960x600 at 100 %, 1280x800 at
175 %). The model stays the September one (fixed geometry, scroll, manual
zoom: section 8) and gains what was missing around it:

- **A visible zoom control** at the foot of the sidebar: `−  100%  +  Fit`
  (percentage resets to 100 %). The zoom used to be Ctrl+wheel / Ctrl+=
  only, which nothing on screen mentioned.
- **Fit, opt-in** (`zoom_fit`, off by default, remembered): the largest
  scale in 90..140 % (5 % steps: no fractional sliding, which blurs 1px
  lines) at which the whole mixer fits the window without scrolling, for the
  current row mode (`fit_scale`, pure arithmetic on the numbers `mixer_view`
  lays out with, refit after every message). Outside the range the rows
  scroll as before. Any manual zoom step turns it off. Why not the default:
  strips changing size as a window is dragged costs muscle memory, and the
  reference tools (Reaper, Ableton) keep a fixed size; the three September
  attempts all lacked a floor, a ceiling or an escape. Verified: 1920x1080
  fits at 130 % in two rows with nothing scrolling, 1500x900 at 100 %,
  1050x650 at 90 % (rows scroll).
- **Initial zoom from the monitor**, first launch only (no saved zoom):
  `window::monitor_size`, 100 % up to 1080p, 110 / 125 / 150 % from 1100 /
  1300 / 2000 logical px (the OS scale factor is already in those); the
  user's choice is remembered afterwards and never overridden.
- **The sidebar's scale stops at 125 %** (`sidebar_scale`): measured, it
  never exceeded ~30 % of the window even at 175 % zoom, so capping its
  width would have changed little; what hurt was a column of small controls
  growing as much as the strips. It also **folds itself below 1100 px** and
  reopens when the window widens, unless the user folded it
  (`auto_folded`).

**Follow-up (same day): the window can shrink.** User report: it would not
get narrower than ~960 px, though at 80 % the whole mixer fits beside the
sidebar in 970 px. The 960x600 minimum was a round number of mine, not a
measurement. Now `MIN_WINDOW` = 640x420 (checked at 640x420 and 760x500:
top bar whole, sidebar on its rail, strip rows scrolling). Fit's floor is
the manual zoom's own minimum, 75 % (was 90 %). The sidebar's auto-fold is
no longer a fixed 1100 px: `sidebar_does_not_fit` compares the window to
the widest strip row at the current zoom plus the sidebar, so at 80 % it
stays open down to ~970 px and at 130 % it folds from ~1300. Fit's steps
are rounded to 1 % (0.75 + 13 x 0.05 drifted to 1.4000001 in f32).

**Fit is now the default** (user: TotalMix 2 sizes itself to its window).
It was the first plan, then moved to opt-in over muscle-memory and blur
worries; the guard rails it has (floor, ceiling, 5 % steps, a manual zoom
turns it off, saved choice wins) answer those. `apply_prefs` defaults
`zoom_fit` to true when nothing is saved; a saved on/off is kept. Fit's
range is the manual zoom's own, 75..175 % (the ceiling was 140 %, which
left a huge window with small strips). The monitor-based starting zoom
only matters in manual mode now (fit ignores it). A bare `new()` keeps fit
off, so the tests that exercise manual zoom stay independent. Verified at
1920x1080 (130 %, everything visible) and 1100x700 (75 %, two rows,
sidebar on its rail). Someone whose preferences already hold
`zoom_fit: false` (written by the pre-default build at the first close)
keeps manual zoom; "Fit" in the zoom bar turns it on.

**Bug: fit did nothing on the author's machine.** User report: resizing
the window changed nothing. Their `~/.config/tuxmix/gui.json` held
`zoom_fit: false`, written at close by an intermediate build when "off"
was the default, then respected as a deliberate choice. The mistake was
saving a default as if it were a decision. The key is now `fit_choice`,
written only after the user pressed Fit or zoomed by hand
(`zoom_fit_chosen`); the old `zoom_fit` key is no longer read, so files
written by that build stop freezing fit off. Verified with a copy of the
real file in a temporary config dir (never the real one): the window
refits at 1500x900 (75 %) and 1700x1000 (85 %). Regression test
`a_default_is_never_saved_as_a_choice`. That file also holds
`row_mode: Three`; with three stacked rows the height is the limit, so fit
stays small on a 16:9 window (auto rows picks the two-row layout there).

**Fit steps are 1 %** (were 5 %, which jumped visibly during a drag). Measured
`fit_scale` against width at a fixed height of 1000: in Auto rows it is
flat (0.87) from 800 to 1300 px, then grows with the width once the
two-row layout fits; with rows forced to 3 it is flat from 800 px up. The
plateau is the "everything visible" rule: three stacked rows are limited by
the height, so widening the window cannot enlarge them without scrolling.
Test `a_wider_window_never_shrinks_the_fit` pins the monotonic part.

## 2026-10-22 (cont. 3): the fit-to-window mode is removed

Fit (added and made the default the same day) is gone, at the user's
call: back to the September model (fixed geometry, scroll, manual zoom,
section 8), with the zoom set from the bar at the foot of the sidebar.
What measured against it: scaling to "everything visible" is limited by
whichever of width and height is tighter, so a stretch of window widths
changes nothing (flat 0.87 from 800 to 1300 px at a height of 1000, and for
good with rows forced to 3), which reads as "resizing does nothing"; the
alternative (width-driven, scrolling vertically) gives stacked rows on a
16:9 window a permanent vertical scroll. And it had already cost one bug: a
default saved as if it were a choice (see above). Not worth a mode.

Removed: `zoom_fit`, `Message::SetZoomFit`, `fit_scale`/`refit`/`FIT_*`,
the update wrapper, the zoom bar's Fit button, the `fit_choice` preference
and its tests. A preferences file holding `zoom_fit` or `fit_choice` is
read fine (unknown keys are ignored). Kept, because none of it depends on
fit: the visible zoom bar (`−  100%  +`), the first-launch zoom from the
monitor, the sidebar's scale cap (125 %), its auto-fold sized to the real
need, and the 640x420 minimum window. One leftover: the zoom fit left in a
saved file (`ui_scale`, e.g. 76 %) is now just a manual zoom; the
percentage resets it to 100 %.

## 2026-10-23: CPU

User asked whether to cut CPU and RAM. Measured first (release build, real
GPU, one core = 100 %), on the real card with nothing playing: **25 % of a
core for a still mixer**, 235 MB RSS (112 MB PSS: 37 MB anonymous, the rest
the GPU driver's shared libraries; nothing worth chasing on the RAM side).
Timing inside the process showed our own code is negligible (building the
view 0.17 ms, handling a message 8 us) and the canvases were 4.4 ms of a
12.8 ms frame (~173 canvas draws a frame, every one re-tessellated), the
rest being iced's layout and drawing. Three causes, three fixes:

- **The 50 ms tick ran forever.** Every tick rebuilds and redraws the
  whole view, even with nothing moving. The tick is now adaptive
  (`tick_interval`): 33 ms while something is active (any user message, a
  live signal on a meter, a front-panel change noticed by
  `panel_fingerprint`, a pending resize or collapse animation), for
  `ACTIVE_FOR` (1.5 s) after the last activity, then 500 ms. The chores
  that ride on it (connection probe, auto-save, prefs flush) do not need
  more.
- **Meters redrew between ticks, at the display's refresh rate**, for as
  long as a signal moved them: 19 % of a core, 5.5 % without
  (`INTERPOLATE_METERS = false`). A meter now moves once per tick, which
  is 30 Hz while there is a signal. Meter ballistics (attack, release)
  were per tick, so a faster or slower tick would have changed how a meter
  rises and falls; `MeterAnim::step_elapsed` raises the factors to the
  elapsed/nominal ratio (test `meter_ballistics_do_not_depend_on_the_tick_rate`).
- **Static canvas drawing is cached.** A knob's whole drawing and a fader's
  ruler and rail+cap are built once per change (`canvas::Cache`, keyed on
  what they depend on), the level stays dynamic: canvas time per frame
  4.4 ms -> 2.2 ms.

Tried and dropped: capping the in-between redraws with
`canvas::Action::request_redraw_at` (33 ms): it doubled the CPU (41 %, twice)
against `request_redraw()`.

Result: still mixer 25 % -> 1.7 % (quick 1.5 %, matrix 2.9 %), meters live
(mock) 25 % -> 7.7 %. `perf`, `gdb` and `eu-stack` are all blocked here
(perf_event_paranoid 2, ptrace_scope 1), hence the in-process timers
(removed again). Not done, and the next lever if the live figure matters:
meters read from a shared store drawn without a view rebuild at all.

**CPU, second pass: wakeups and a wrong readout.** Idle wakeups per second
(all threads, real card) were 658. The biggest sources were the input
meter's capture thread, which read 256-frame periods (188 a second): now
1024 frames (47 a second; 21 ms per read, inside a 30 Hz UI frame, and a
larger period is also the safer one against the driver, which refuses an
application period below the one another client holds the clock with).
Now ~400, mostly the GPU driver's own presentation thread (`[vkps]`, 144 a
second, the display's refresh) and `pw-record`'s pipe; CPU 1.7 % in both
native Wayland and XWayland (the earlier measurements ran under XWayland;
the user's session is Wayland).

**Bug found while measuring: the device card's period was TuxMix's own.**
`pw_clock::card_stream` fell back to the card's capture stream when no
playback was open, and that capture stream is the input meter's: the card
showed the meter's period as the card's ("256 smp" before, which matched
by coincidence, "1024 smp" after the meter change). It now reads playback
only; with nothing playing the card line is the rate and the clock source
("48 kHz · Internal") and shows the period ("256 smp") while the card
plays (test `the_card_line_shows_the_period_only_while_the_card_plays`).

Not measured: startup time (no reliable way here), GPU load (the desktop
dominates it: 28 % without TuxMix, 11 % with, i.e. noise), the TUI.

## Background mode: tray icon, single instance, autostart (2026-10-23)

Why: the front-panel DIM button action and the restore of the saved mix after
a replug are TuxMix's job while it runs (the kernel driver only reports DIM
presses). Closing the window used to stop all of it silently.

- `tray.rs`: StatusNotifierItem icon (`ksni`), click toggles the window, menu
  has Show / Quit. When no tray service answers, `tray_active` stays false and
  closing quits as before, so a hidden window never has no way back.
- Tray menu (right click): Show/Hide window (label follows the window),
  Dim (check mark follows the card, front panel included), Recall mix 1-8,
  Quit. Left click toggles the window. The state is pushed from `Tick`
  through `tray::set_status`, which only touches D-Bus on a change.
- Closing with a tray hides the window (`keep_in_tray`, default on, saved
  only when the user opts out). Quit from the tray menu saves and exits.
- Single instance per session through `$XDG_RUNTIME_DIR/tuxmix.sock`
  (`tuxmix-mock.sock` for `--mock`); a second launch asks the first to show
  its window. `TUXMIX_MULTIPLE_INSTANCES=1` bypasses it.
- `--minimized` starts hidden (only with a tray). The device popover's TUXMIX
  section toggles keep-in-tray and the XDG autostart entry
  (`~/.config/autostart/tuxmix.desktop`, `Exec=... --minimized`).
- Not verified on a live tray: Xvfb has no StatusNotifierWatcher; GNOME needs
  an AppIndicator extension.

## Sidebar: double-click toggles it both ways (2026-10-23)

A double-click on any empty part of the open panel folds it (controls capture
their own presses); a double-click anywhere on the folded rail opens it. The
tab button still toggles with a single click. Before, folding needed the title
row and unfolding was a single click, which read as two different gestures.

## Hiding in the tray = closing the window (2026-10-23)

`window::set_mode(Hidden)` does nothing on Wayland (winit cannot hide a
window there), so the close button left the window on screen. The app now
runs as an `iced::daemon`: the process outlives its windows, hiding closes the
window (`state.window_id = None`) and showing opens a new one at the last
size. `--minimized` simply does not open one at launch. Without a tray the
close button still saves and quits.

## TuxMix settings, separate from the device's (2026-10-23)

The tray / autostart toggles lived at the foot of the device popover, which is
the card's (clock, rate, pitch...). The app's own behaviour now has its own
popover ("TuxMix settings"), opened with Ctrl+, or the tray menu's Settings
(a gear at the foot of the sidebar was tried and removed: two gears next to
each other read as one setting); the two popovers exclude each other and share
`popover()`. Esc closes it.

## Tray icon artwork (2026-10-23)

The tile (`tuxmix.svg`) reduced to 22 px is a grey smear on a dark panel.
`assets/tuxmix-tray.svg` is the mark as a thick white line with a soft dark
edge (stroked copy of `tuxmix-logo.svg`, square viewBox), rasterized to
16/22/32/48 px with `rsvg-convert -w N -h N`. These StatusNotifierItem pixmaps
are the fallback for other desktops and standalone builds without the SVG.

On KDE Plasma, the tray uses `tuxmix-tray-symbolic` when installed under
`icons/hicolor/scalable/status/` in an XDG data directory. It uses the original
paths with `ColorScheme-Text` so Plasma can match the panel foreground on both
light and dark themes. The symbolic mark keeps its width and adds 8% in height.
The waves sit under a 0.1 scale, so each path gets its own stroke width to
add about 20% in visual weight at tray sizes. Keep the two copies in
`assets/` and `tuxmix-gui/assets/` in sync.

## Quick view opens the strips' panels (2026-10-23)

The Quick strips draw the same gear / EQ / T / route buttons as the Mixer's,
but only the Mixer rendered what they open: pressing one toggled state that
nothing displayed. `quick_with_panel` now puts the open panel beside its
block. The panel is drawn at the Quick strips' own scale (the popovers take the
scale as a parameter) and fills the strip's height: a stack whose base layer,
the strip, sets the size (a `Fill` panel in a row would take all the room the
page offers). The picker sits over the strip only. `flyout_card` is now
full-height, so Mixer panels match their strip too.

Quick panels could not be closed again (2026-10-23): the canvas widgets
(knob, fader, crosspoint, splitter, EQ plot) answered `Interaction::Idle`
when not hovered. A `stack` treats any answer other than `None` as "this layer
is interactive here" and hides the cursor from the layers below, so the
panel's layer (over the whole block) made the strip's gear unclickable. They
now answer `None`; the pointer looks the same.

## Build profiles (2026-10-23)

`cargo run` (dev profile) compiled iced, wgpu and the text layout without
optimization, which makes every click rebuild and lay out the view slowly
(the interface is retained-mode and rebuilt per interaction). Dev now
optimizes dependencies (`opt-level = 3`) and our crates lightly (`1`); release
adds thin LTO. Not measurable under Xvfb (software GPU emulation dominates
the CPU time, identical for every build): judge on the real desktop.

## Failures are shown (2026-10-23)

A refused device write (`let _ = device.set_*` used to swallow it) now goes
through `fail()`: logged, and shown for 5 s as a small card at the foot of the
window ("Could not apply input phantom: ..."). Repeats of the same text only
refresh the timer; the card takes no clicks.

Measured in a release build (mock, 15 clicks in the Mixer): building the view
takes about 0.2 ms and `update` a few microseconds, so the app's own code is
not what makes a click feel slow; unoptimized dependencies were (see Build
profiles).

## Tray flow verified against a fake watcher (2026-10-23)

Under Xvfb with a private D-Bus session and a tiny StatusNotifierWatcher
(python-dbus) the real backend registers its item, a WM_DELETE_WINDOW close
leaves the process alive with no window, and a second launch brings the
window back. A close the app did not ask for (`window::Event::Closed`) is now
handled too: hidden with a tray, quit without one. Still not tried on a real
Plasma/GNOME panel.

## Ordre de capture natif du device (2026-10-23)

Le driver v7 (issue babyface-pro-linux#26) expose la capture dans l'ordre du
device, une map identité : ch0-3 = AN1-4, ch4/5 = AS1/2, ch6-11 = ADAT3-8.
AS1/2 est la première paire optique (ADAT 1/2 en réception ADAT, S/PDIF en
réception S/PDIF), d'où le nom des suivantes. `INPUT_FOR_CAPTURE` devient donc
l'identité ; il reste explicite pour qu'un futur réordonnancement du driver ne
touche qu'un endroit. Les strips d'entrée étaient déjà dans cet ordre, seuls
les meters changent de colonne. Un driver antérieur au 2026-10-23 expose
encore AS1/2 en 10/11 et ADAT3-8 en 4-9 : TuxMix suppose désormais l'ordre
courant.

## 2026-10-23 : correction côté oscmix, et interop OSC

Martin (huddx01), qui maintient le fork courant d'oscmix v2.x, a corrigé la
comparaison du §6 : oscmix v2.x a l'opération headless/SSH, une UI web
(serveur HTTP/SSE + build statique dans le navigateur) pour 802, UCX, UCX II,
UFX, UFX II, UFX III et UFX+, du debug/inspection et un enregistreur/relecteur
OSC. Les §6.1, §6.2 et §4 sont corrigés ci-dessus : le différenciateur de
TuxMix est le mixer en terminal et le backend natif Babyface, pas « personne
d'autre n'a de web UI ».

Il propose aussi d'aligner le bridge OSC de TuxMix sur le `oscApi.h` partagé
par les backends oscmix (dialecte TotalMix + extensions), pour que les UIs et
outils oscmix existants puissent piloter TuxMix, et inversement. Le bridge
actuel est volontairement minimal (v1, `/input|playback|output/...`, utilisé
par la GUI) ; la piste est un adaptateur de dialecte devant les mêmes actions,
en commençant par volumes, mute/solo, pan et routing. En attente du header,
des sémantiques de valeur et du sous-ensemble dont l'UI oscmix a réellement
besoin.

## No interface: a screen that waits for it (2026-10-29)

Started without a card (and without `--mock`), the GUI used to fall back to
the simulation with nothing but an `eprintln!` and the sidebar's "Simulated"
to say so: a mixer that looks live and drives nothing. It also stayed there,
since the mock always answers "connected" and the reconnect probe only runs
on a disconnect: plugging the card in did nothing until a restart.

Now `TuxMix::no_device` covers that case. `Waiting` replaces the whole window
with a card: "No interface found", what to check (USB and power, kernel
driver or udev rule, another program holding it), and, when the card is
there in a mode the ALSA backend cannot drive, the probe's own message
(`DeviceHandle::probe_real`, quiet so it can run every second). The Tick
probes for the card once a second and `adopt_device` switches to it on the
spot: auto-saved mix, PipeWire playback meters, snapshot files, audio engine,
as `new` sets them up for real hardware. While waiting the Tick stops after
the probe, so the screen stays at the idle rate.

"Try the demo" opens the simulation as `Demo`, under an amber banner and with
"Demo" in the sidebar chip, the title and About; "Leave the demo" goes back
to the screen. The card still switches in when plugged. `--mock` is
unchanged: "Simulated", no screen, no probe.

The TUI has no screen to draw before it goes full screen, so it prints the
same message once (again only when the probe's answer changes) and waits.

The card sits over the mixer itself, under a scrim (`BG_DEEP` at 88 %),
rather than on an empty window: the user sees what opens once the card is
there, and the card lifting off it is the transition. Dark enough that the
mixer reads as a shape and not as values, which are the simulation's and not
the user's mix. iced 0.14 has no backdrop blur, only shadow and compositor
window blur, so a blur would need a custom shader; the scrim does the job.
The chip behind says "Waiting".

Verified in Xvfb with no card: the screen, the demo and its banner, back to
the screen, and the window titles; a 3 s TUI run printed the message once.
Not verified: the switch when the card is plugged in (no card here).

## 2026-12-11: the strips follow the window, the zoom is the interface size

User asked whether TuxMix could size itself to the window as TotalMix FX
does. Looked at TotalMix FX 2.10 in the VM, offline (Options, Offline-Device
Setup, a simulated Babyface Pro: the card stayed on Linux): the mixer area's
scale follows the window's height continuously, the three rows always in
view, with no floor or cap seen; a narrower window does not scale anything,
the row gets a scrollbar and page buttons; the right panel keeps its size;
Window, Set Scale to (100/135/200/270 %) resizes the window and scales the
right panel too.

This is not the October fit mode (2026-10-22, removed). That one took the
tighter of width and height, so a long stretch of widths changed nothing
("resizing does nothing"). This one follows the height only, as TotalMix,
and a wider row scrolls sideways. The user tried it and kept it
("ergonomique"), and asked for no floor and no cap either.

- Mixer: `mixer_fit_scale` solves the rows' height (`a * scale + b`, the
  numbers `mixer_fader_extra` adds up) for the page's inner height, from
  the `responsive` size on every layout pass, so a drag rescales frame by
  frame (the throttled `window_width` is no longer used there). No steps:
  one pixel of height moves the scale by about 0.1 %. Auto rows takes the
  layout that gives the larger strips: two rows as large as both height and
  width allow (`width_fit_scale`), or three. The scale is threaded through
  the strip, panel and popover helpers instead of `ui_scale`.
- Matrix: `matrix::fit_scale` is the plain fit, no longer floored by the
  zoom nor capped.
- Quick: `quick_fit` fills the view in height and width (the two strips,
  an open panel, the gaps), no longer multiplied by the zoom.
- The zoom (Ctrl +/-, the sidebar's bar, Settings) is the interface size:
  sidebar, top bar, panels and menus. Labels say so ("Interface size",
  "Larger interface"). The sidebar follows it up to 175 % (its 125 % cap
  dated from when the zoom also drove the strips). The sidebar's auto-fold
  takes the widest row at scale 1, its size at 100 % before.

Verified in Xvfb with `--mock`: Mixer at 1280x800 (two rows, nothing
scrolls, where main scrolled at 125 %), 1280x450 (rows still fit, about
0.35), 1400x2300 (about 1.6, rows scroll sideways), 175 % interface
(sidebar and top bar grow, strips unchanged); Matrix and Quick at 1280x800,
Quick at 900x1200 (width-bound). Not verified: how smooth a real window
drag feels (Xvfb has no compositor and canvases do not draw there).

**Follow-up (same day): the interface size is a setting, in fixed steps.**
User: the manual scale still felt odd. It sat at the foot of the sidebar
like a mixer zoom, yet the strips did not move; worse, a larger interface
grows the top bar and the sidebar, leaving the strips less room, so they
shrank. It is a setting chosen once per screen, as TotalMix's Window, Set
Scale to. Now: `theme::INTERFACE_SIZES` = 100/125/150/175 %, a segmented
choice in Settings (`Message::SetInterfaceSize`), Ctrl+= / Ctrl+- step
through them (`interface_size_step`), Ctrl+0 is 100 %. Removed: the
sidebar's zoom bar, `Message::WheelZoom` and Ctrl+wheel (over the strips it
promised a mixer zoom it no longer gives), `ZOOM_STEP`, `zoom`,
`SCALE_MIN`. A saved free zoom (75 %, 110 %...) lands on the nearest size
(`nearest_interface_size`); the first-launch size from the monitor is 100 %
up to 1300 px, 125 % to 2000, 150 % above. Verified in Xvfb: the sidebar
without its zoom bar. Not verified there: the Settings window (it did not
open under Xvfb, by click or by Ctrl+,).

**Follow-up (same day): the empty band under the outputs.** User showed an
empty band below the last row. Three causes, measured: `ROW_SLACK` kept 8 px
per row for a horizontal scrollbar, but `theme::thin_scrollbar` has no
spacing, so iced floats it over the strips and it takes no height (rows
measured as tall scrolling or not): the 16-24 px went to the bottom. The
card was modelled as `331 * scale`; measured at 63, 91, 118 and 165 % it is
`324 * scale + 7` (borders and pixel-rounded text do not scale), so the
model was right at 100 % and 15 px too tall per row at 165 %. And the fit's
2 px margin was taken back by the faders' stretch, so removing the slack
alone made 82 % overflow by about 3 px and show a page scrollbar. Now:
`STRIP_CARD_H` 324 + `STRIP_CARD_FIXED` 7, no `ROW_SLACK`, a margin of 2 px
per row kept out of the stretch. Checked in Xvfb at 800x700 to 800x1900,
1280x800, 1400x1000, 1100x1500 and 1900x1050: no page scrollbar, and the
same gap under the last row everywhere (the page's bottom padding plus the
margin, about 12-14 px), where it grew with the scale before.

**Follow-up (same day): the submix hint is gone.** The "Submix: X · Tab for
Matrix" line under Hardware Inputs repeated the top bar's Submix field, and
the shortcut is listed in Settings; its height now goes to the strips
(`SUBMIX_HINT_H` and the playback column's blank spacer removed, the fit
counts one gap less). Checked in Xvfb at 1280x800, 800x1000, 1900x1050: no
page scrollbar.

**Follow-up (same day): picking a scale sizes the strips, a button fits
them again.** User, from TotalMix: "Set Scale to" changes the strips' scale
too and turns the automatic scale off; a square button at the corner of
the mixer turns it back on. Seen in this morning's VM captures: after "Set
Scale to" 135 % then 100 %, the mixer has a vertical scrollbar and the
square sits at its foot; in the automatic captures that corner has no
square (not checked further: the VM was in use by the user at the time,
with the card, and was not touched). Now `TuxMix::strips_fit` (default on):
`ZoomIn`/`ZoomOut`/`ZoomReset`/`SetInterfaceSize` set the scale and turn it
off (`set_scale`); `Message::SetStripsFit` turns it back on, from the
`fit_button` drawn at the page's bottom right only while it is off
(`widgets::fit_icon`, four corner brackets) or from the "Fit the strips to
the window" switch in Settings. Off: the Mixer is the September model
(`ui_scale`, faders stretched, rows and page scroll; Auto rows by the
width), the Matrix grid takes `ui_scale` and scrolls, the Quick strips are
1.8 x the scale. The sidebar's auto-fold uses the rows at `ui_scale` when
off. The preference `strips_fit` is written only once the user chose
(`strips_fit_chosen`), the lesson of 2026-10-22. Verified in Xvfb: manual
at 125 % (page scrolls, button in the corner), a click on the button fits
the strips and saves `strips_fit: true`. Not verified: the Settings window
(does not open under Xvfb).

**Follow-up (same day): Ctrl+wheel is back, as Ctrl+= / Ctrl+-.** Removed
earlier because it promised a mixer zoom it no longer gave; with "picking a
scale sizes the strips" it does again. It steps `INTERFACE_SIZES` in both
modes, so from the fit it picks a scale like Ctrl+= (one rule for every
scale gesture; the corner button brings the fit back). `Message::WheelZoom`
carries notches (touchpad pixels / `WHEEL_PX_PER_NOTCH` = 50) added up in
`wheel_zoom_acc`, one step per whole notch, so a touchpad does not race
through the four sizes. Faders and knobs already ignore Ctrl+scroll; a
page scrollable under the pointer still scrolls too. Tested by
`ctrl_wheel_steps_the_scale_and_a_plain_wheel_does_not`; not tried for real:
Xvfb without a window manager does not give the app the keyboard, so it
never sees Ctrl.

**Follow-up (same day): the scale is free again, on a 5 % grid.** User:
four sizes were too coarse for a manual scale, it needs more range and
precision. Now `theme::SCALE_MIN`..`SCALE_MAX` = 50..250 %; Ctrl+wheel
steps `SCALE_FINE_STEP` (5 %) a notch, Ctrl+= / Ctrl+- `SCALE_STEP`
(10 %), and `INTERFACE_SIZES` are only the quick picks in Settings, which
also shows the current value. Every scale goes through `snap_scale` (grid
+ range; it divides by 20 steps per unit instead of multiplying by 0.05,
which gave 1.0500001 and broke preset equality). A saved scale keeps its
value instead of landing on a preset; `nearest_interface_size` and
`interface_size_step` are gone. The wheel accumulator drops its remainder
when the turn changes direction. The sidebar still follows the scale up to
`SCALE_MAX`. Tested by `the_scale_steps_by_ten_percent_within_its_range`,
the Ctrl+wheel test, `a_saved_scale_lands_on_the_grid_within_the_range`.

**Follow-up (same day): no window minimum, no sidebar auto-fold.** User:
the sidebar should not fold itself, and the window should shrink without
limit in both directions, as TotalMix. `min_size: None` in
`window_settings`; `MIN_WINDOW` (now 200x150) only floors a saved size
when reopening, so a broken `window_size` cannot open an unfindable
window. Removed: `auto_folded`, `sidebar_does_not_fit`, `unit_row_widths`,
`unit_strip_width`, and their two tests (replaced by
`a_narrow_window_leaves_the_sidebar_as_it_is`). Checked in Xvfb at
250x160, 420x300, 500x400, 700x260 (Quick and Mixer): no panic, strips
scale with the height and rows scroll sideways. Known: below ~550 px wide
the top bar's submix picker and gear overlap the tabs, and the open
sidebar takes most of a narrow window (the user folds it by hand).

**Follow-up (same day): the page scrollbar has its own lane.** User: at a
chosen scale the page's vertical scrollbar ran over the Control Room's
buttons (`thin_scrollbar` floats when it has no spacing). `page_scroll`
now gives it a spacing (`PAGE_SCROLLBAR_SPACING`), which in iced 0.14
embeds it: the content is padded by bar + spacing only while the page
overflows. `mixer_body` takes that lane (`PAGE_SCROLLBAR_LANE`, 8 px) off
the rows' width when `strips_fit` is off, so the lane does not push a
just-fitting row into a sideways scroll. Seen in Xvfb at 150 %, 1280x800.

Testing note: the GUI is single-instance per session (`tray::claim`), so a
test launch beside the user's own `--mock` window only asks theirs to show
itself; use `TUXMIX_MULTIPLE_INSTANCES=1`, and stop the test process by its
pid, never by name.

## 2026-12-20: the Mixer's vertical scrollbar, in a rail over the fit button

User report: at a chosen scale the page's scrollbar (4 px, no track, white
under the pointer) did not match the rails under the rows, and the fit
button sat on top of its foot. Now `mixer_view` puts a column at the right,
`RAIL_H` wide: the scrollbar in a `theme::row_rail`, drawn by the same
`widgets::row_scroll` as the rows', over the fit button, as TotalMix FX has
them after "Set Scale to" (see 2026-12-11). The column stays when the rows
fit, for the button alone. iced reports a scroll position but not that the
content stopped overflowing, so a `sensor` around the rows gives their
height (`Message::PageContent`). The Matrix and Quick keep the button in
their corner. Checked in Xvfb at 716x847, scale 100 %: wheel, drag, click
in the track, click on the button; and 716x1190, where it all fits.
