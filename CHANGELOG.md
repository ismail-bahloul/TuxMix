# Changelog

## 0.5.7 (2027-01-01)

### Fixed
- Babyface Pro over USB, without the kernel driver: the first start now uses
  safe levels. Your computer's sound plays on every output, mics and inputs are
  off, analog outputs are at -20 dB (#253).
- Before, TuxMix showed 0 dB everywhere, saved it, and sent it at the next
  start, mics included.
- If you still have that 0 dB mix and never touched it, it is replaced at
  startup. If you changed a fader, your mix is kept, so check your mic levels.

## 0.5.6 (2027-01-01)

### Fixed
- Over USB, without the kernel driver, TuxMix no longer switches 48 V by itself
  when a snapshot or a scene is recalled, on undo, at startup or after a replug.
  It could come on if it was on when the mix was saved (#250).
- Same fix for recall and undo on the UCX, the UCX II and the 802, not checked
  on a unit.

## 0.5.5 (2026-12-30)

### Changed
- The Babyface Pro's own levels come through the kernel driver where it has the
  new "Level Meter Peak" and "Level Meter RMS" controls, so they need no USB
  access, and several programs can read them at once. With an older driver they
  are read over USB, as before (by davfre, #247).
- No PipeWire stream is opened at startup for playback levels that the unit
  gives itself.

## 0.5.4 (2026-12-30)

### Added
- Combined RMS bars and peak markers, K-20/K-14/K-12 scales, optional
  +3 dB RMS calibration, adjustable peak hold, and resettable peak/RMS
  maxima in the GUI, in a new "Meters" page of the Settings window. The
  Options panel keeps its peak/rms switch. See the guide's
  [meter display section](docs/guide.md#meter-display) (by davfre, #241).

### Changed
- TuxMix describes itself as a mixer for RME audio interfaces, no longer as a
  TotalMix replacement, and the README says that it is not affiliated with RME.
- GUI: "store" of the snapshots and of the mixer layouts asks for the slot: click
  it, then the slot to write. A slot is no longer recalled over the mix before
  it can be written (reported by noodohs in #240).
- GUI: the snapshot in use is lit again at the next launch, with the dot that
  tells the mix has changed since (#240).

### Fixed
- Recalling a snapshot or a scene, and undo, set the gain, the pad and the
  reference level of the inputs again with the kernel driver. They showed for a
  moment and went back to what the unit had. 48 V is left as it is.
- The gain knob of the unit works once TuxMix knows which input SELECT is on.
  The unit does not say, and the kernel driver puts the gain back while it does
  not know, so the knob did nothing, as after plugging the unit in. The GUI now
  asks which input is flashing when the knob is turned (reported by noodohs in
  babyface-pro-linux#126).

## 0.5.3 (2026-12-29)

### Fixed
- With the GUI and the TUI open together, a mute or a solo made in one no longer
  loses the levels of the muted strips. The other could take the silence for
  faders pulled down and save it (kernel driver, reported by QutritLogic in
  #231).
- A strip left muted or a solo left on is shown as such after a restart, with
  its level, with the kernel driver. It came back as an unmuted strip with its
  fader down.
- A snapshot saved with a solo on silences the other strips when it is recalled,
  with the kernel driver. They stayed audible while the solo showed.

## 0.5.2 (2026-12-28)

### Fixed
- The "Link" of AN1/2 shows what the card has at startup. It always read as on
  with the kernel driver, in the GUI and the TUI (#231).
- The sample rate is the card's own with the kernel driver. It stayed at
  48 kHz in the TUI's header, in the curve of the GUI's EQ, in the debug info
  and in TotalMix Remote (#231).
- TUI: the output meters are the unit's own, as in the GUI, so mute and solo
  show on them. Where TuxMix computes them, a muted source or one that a solo
  silences no longer counts, in the GUI either (#231).
- TUI: `,` and `.` pan a linked input pair as one, and `v` sets both inputs of
  a linked AN3/4. They changed the left one alone (#231).
- TUI: `r` is listed only where TuxMix sets the sample rate. The matrix reads
  0.0 at unity, not -0.0, and names the ADAT outputs in full (#231).
- The help of TotalMix Remote says that the firewall must let its port through
  in TCP as well as UDP (#231).

## 0.5.1 (2026-12-28)

### Added
- Fireface UCX II (experimental): the routes and stereo links of the inputs are
  read from the unit, so what was set outside TuxMix shows with its level and
  pan, and mute, solo and undo act on it. TuxMix writes them back too. The
  playbacks still show as off until they are set. A snapshot saved with 0.5.0
  holds the routes it did not see as off: save it again before recalling it.
  Checked by relative23 on a UCX II (changes on ADAT 7/8 only), who also found
  the format. Solo and undo were not tried on a unit.

### Fixed
- `--backend cc` says why it did not open a unit: none on USB, one it does not
  know (with its USB ID), one in its normal mode, no MIDI port, or a port that
  another program uses, such as Openface Mixer's background service. It only
  said that no device was found (#222).
- TUI: an RME unit that TuxMix cannot drive is named, as in the GUI.
- USB backend: the volume and mute of the ADAT outputs no longer write into the
  front panel's gain display registers.
- Fireface UCX II (experimental): a phase inverted in another program is no
  longer undone by the next fader move. The unit needs the inversion in the
  mixer levels too, which 0.5.0 had removed by mistake (measured by relative23
  on a UCX II, who checked the fix on an input; the phase of an output was not
  tried).

## 0.5.0 (2026-12-24)

### Added
- An experimental unit says so when it opens, in the GUI and the TUI, and asks
  to turn the monitors down first.
- TUI: `?` lists every key, `D` dims the Main output and `M` puts it in mono.
- Fireface 802 in class-compliant mode (experimental, not the 802 FS): the
  mixer, output volumes, mute, solo, phase, the gain of AN1-8, 48 V and Hi-Z
  on AN9-12, the output reference levels and the meters. Not tested on a unit
  yet: turn your monitors down first. Routes set outside TuxMix show as off,
  and stay as they are until you move their fader. `--backend cc` forces it.
- Fireface UCX II (experimental): the reference levels of the analog inputs
  and outputs and the Hi-Z switch of AN3/4, in the channel settings and in the
  TUI (`v`, `z`). Undo, snapshots and scenes leave the output levels alone, so
  that none of them makes the speakers louder. relative23 checked the readings
  on a unit; changing them is not tested yet.
- Fireface UCX II (experimental): the EQ and the low cut of every input and
  output, high pass and low pass types included. They show what the unit
  reports. relative23 checked the readings on a unit, and changes on ADAT 7/8.
- Fireface UCX (the first one), experimental: with realbogart's
  [snd-fireface-ucx](https://github.com/realbogart/fireface-ucx-linux)
  driver loaded, TuxMix drives the mixer, output levels, balances and mutes,
  stereo links, gains, 48 V, Hi-Z, the reference levels, the EQ and the low
  cut, and shows the meters. Opening it changes nothing on the unit. Playback
  routing set before the driver was loaded is unknown and shows as off, and
  stays as it is until you move its fader. Never tried on a unit yet: turn
  your monitors down first, and tell us what does not match. `--backend ucx`
  forces it, `--backend ucx-ro` only shows the unit.

### Changed
- TUI: it fits an 80 by 24 terminal, with every strip in view and nothing cut
  off. A section with more strips than fit follows the cursor, and the Matrix
  view scrolls up and down too.
- GUI: the device card in the sidebar is one button. The settings icon had its
  own hover area for the same action.
- The WirePlumber rule for the card moved to the kernel driver, whose package
  installs it, and names the ports after the card's channels. A copy made from
  `tools/alsa/wireplumber-rme.conf` still wins over it: remove
  `~/.config/wireplumber/wireplumber.conf.d/51-rme.conf` once the driver is
  updated.

### Fixed
- TUI: in the Matrix view, the keys of a strip still acted on the last selected
  one, out of sight, 48 V included. They do nothing there now.
- TUI: 44.1 kHz was shown as 44 kHz.
- TUI: leaving `--mock` with `q` saved the simulated mix over the real one.
  The next start with the card refused it, and lost the channel names and the
  stereo links (kernel driver) or the whole mix (USB backend).
- Fireface UCX II (experimental): the phase of an input was inverted twice,
  which cancels out, and its mute left its mixer levels up. Mute, solo, undo
  and scenes no longer switch off routes set outside TuxMix, which show as
  off. Found by reading oscmix, and the routes reported by relative23 too. Not
  tested on a unit yet.
- Fireface UCX II (experimental): moving the fader or the pan of a linked
  input pair put both inputs on the right side only. Linking two inputs also
  places them left and right now, and scenes keep the links. Found by
  relative23 with a simulated unit, not tested on a real one yet.
- TUI: moving the fader of a linked AS1/2 or ADAT input pair put its balance
  hard right and turned its left side off.
- The width of a strip was left out of undo, snapshots and scenes: undo after
  a width change undid the edit before it. A snapshot saved by an older
  version does not hold the widths and leaves them as they are.

## 0.4.1 (2026-12-23)

### Added
- GUI: when the reverb and echo cannot run because the card is not on
  PipeWire's Pro Audio profile, the reverb panel says so and a button
  switches the profile.
- Phase left and right on every strip: AS1/2 and ADAT inputs, playbacks and
  outputs. Phase over OSC reaches the playbacks and the outputs too.
- Trim (T) on the AS1/2 and ADAT inputs and on the playbacks, and "no trim"
  on an output whose mix must ignore the trims.
- MS processing on every stereo strip, and Width on linked AN1/2 and AN3/4.
- "talkback" on an output makes it a talkback destination, besides the Phones.
- EQ for Record works with the kernel driver.
- TUI: `i` and `I` invert the left and right phase of any strip, `b` and `B`
  move the trim, `x` is the strip's MS processing, or "no trim" on an output.

Phase, trim, "no trim", MS and Width on the new strips need kernel driver
0.2.13. With an older one, or with the USB backend, they stay greyed out. Their
sound is checked on playbacks and outputs; on the AS1/2 and ADAT inputs only
the values sent to the card are.

### Changed
- The global "MS Proc" switch only shows with a kernel driver older than
  0.2.13: it muted AN2 in two mixes, and each strip now has its own.
- GUI: the tray icon follows the light or dark colours of the KDE panel, with
  a slightly thicker line. Other desktops keep the white icon.
- GUI: the app icon has an anthracite tile and is easier to read at small sizes.

### Fixed
- The trim of a linked AN1/2 or AN3/4 strip moved the left input only.
- A snapshot, a scene and undo brought the phase and the trim back on screen
  but not on the card (kernel driver).
- USB backend: the phase switch of AN1 to AN4 only inverted the left side of
  the mixes. The kernel driver has the same fix in 0.2.13.

## 0.4.0 (2026-12-22)

The three views, the effects and the Control Room have been redrawn, closer to
TotalMix FX.

### Added
- GUI: Settings > General can keep the levels and mutes of Main, Main B and
  assigned Phones when recalling a snapshot, including over OSC and TotalMix
  Remote. Routing still changes. The option is off by default.
- Core: MIDI SysEx support for class-compliant Fireface interfaces.
  The cc-probe example listens by default. Use --request to ask for levels
  and, on a UCX II, a register dump.
- Experimental Fireface UCX II support in class-compliant mode. Select it
  with --backend cc. The mixer can read channel settings and meters and
  write routing, but cannot read existing crosspoints. They start off in
  the display. relative23 confirmed gain and volume readings and a volume
  change on ADAT 7/8 on a UCX II, and found why the unit showed as
  disconnected. Other writes still need hardware testing.

### Changed
- GUI: the Mixer's scrollbars have thinner thumbs with the same click and
  drag areas.
- GUI: FX faders use a dark grip with a white level marker that turns grey at minimum.
- GUI: volume faders have a taller, ribbed grip with a dark centre mark.
  A thin grey line beneath the grip shows the level and brightens on
  selected strips.
- GUI: faders and meters share a revised dB scale with intermediate ticks
  and coloured marks at +3 and -3 dB. The scale extends to -80 dB.
  Matrix gain drags follow the same curve.
- GUI: meters are slim bars with the scale figures overlaid on them, a
  peak-hold tick and a stereo pair drawn as two bars. Green gives way to
  amber above -6 dBFS; the red mark is kept for clipping.
- GUI: a strip's bus selector spans the full width of its footer, and the
  gain readout drops the "dB" suffix. Mute lights cyan and Solo amber,
  the pan knob shows its position as a silver arc, and the settings and
  EQ buttons share one flat style.
- GUI: strips are narrower and closer together, and the peak readout shows
  tenths of a dB under Mute and Solo. Collapsed strips are narrower too and
  keep CUE on the outputs.
- GUI: the settings panel of a strip follows the channel's type, as in
  TotalMix FX. Controls TuxMix cannot drive are greyed out. Phase invert and
  loopback are now only in this panel.
- GUI: the EQ panel is more compact, with its presets above the curve and a
  knob for the low cut's slope.
- GUI: the name of the selected submix's output strip is highlighted.
- GUI: the output pair picked as Phones is shown as Phones 1 beside Main in
  the Control Room, and cannot be hidden.
- GUI: strips no longer print MIC, INST, PB or OUT after their name.
- GUI: the T button shows on every input and playback strip, greyed out
  where trim is not available. Only AN 1 to 4 have it.
- GUI: FX sends and returns are set in tenths of a dB instead of whole dB,
  and sent that way over OSC.
- GUI: the reference level of a linked instrument pair (AN 3/4) is set on both
  inputs at once.
- GUI: the side panel is narrower by default.
- GUI: faders that move together in a fader group have a coloured cap, one
  colour per group. The group's button in the side panel has the same one.
- GUI: the reverb and echo knobs look like the EQ's, and their volume is a
  shorter fader with a grey rail. Their switch and type list sit in
  lighter bands at the top of the card. The effects and the Control Room's
  buttons are a little wider.
- GUI: the Control Room's buttons are sorted in four blocks, as in TotalMix
  FX. "assign" opens the choice of Main Out, Main Out B, Phones 1 and Cue in
  their place. Store shows the level it holds for Recall.
- Matrix: gains other than 0 dB are green figures on a faint green cell, as in
  TotalMix FX, instead of grey. A dot beside a row's name shows its signal,
  in place of the name turning green. Main and Phones 1 are named as in the
  Mixer, and FX Return and Outputs light up under the pointer like other rows.
- Quick: larger strips, without the title or the source strip's bus selector,
  which the Destination list already covers. The destination is no longer
  highlighted, as it is always the selected submix, and is named Main or
  Phones 1 as in the Mixer.
- GUI: a renamed output has its own name in the Submix field and the bus
  selectors too.
- GUI: the Settings window is taller, and shows its General page whole.

### Fixed
- Kernel driver: the FX send of a linked AN 1/2 or AN 3/4 pair is set on both
  channels. Only the left one reached the reverb and the echo. With driver
  0.2.12 or newer the pair also goes in as stereo, left and right, as in
  TotalMix FX; with an older one it stays mono.
  The echo keeps the two sides apart; TuxMix's reverb mixes its input to
  mono, so its tail stays centred.
- GUI: a volume fader moves over its whole range. Its cap stopped near -63 dB
  and just below +6 dB while the level still changed.
- GUI: the wheel on an FX fader counts every notch when turned fast.
- GUI: dragging an FX fader in a scrolled Mixer no longer sends it straight
  to the top.
- GUI: Copy debug info no longer reports a loaded driver as missing when it
  has no version number. The report includes the PipeWire profile, capture
  and playback channels and the status of the host effects.

## 0.3.25 (2026-12-20)

### Added
- OSC, RME dialect: stereo links, Dim, Main Mono, CUE, undo and redo, both
  ways. A change made over OSC can now be undone, in the app too.
- OSC, RME dialect: strip names, EQ and low cut, both ways. Band types are
  bell and shelf, as in TotalMix FX; a band that is off shows as a flat bell.
- OSC, RME dialect: recall a snapshot, store into the active one, and see
  which one is active and whether the mix has changed since.
  `/device/uid` is no longer sent: the oscmix web mixer took TuxMix for
  oscmix because of it, and kept snapshots of its own.
- OSC, RME dialect: reverb and echo, FX sends and returns, and Mute FX, both
  ways. TotalMix FX has reverb types and settings that TuxMix does not:
  those do nothing.

### Changed
- GUI: at a scale you picked, the Mixer's vertical scrollbar looks like the
  ones under the rows and stops above the fit button, as in TotalMix FX.
  The button no longer covers the strips.

### Fixed
- GUI: a reverb or echo knob no longer adds empty undo steps. Turning one
  pushed the mix changes made before out of the undo history.
- Kernel driver: an input or output pair split into two mono strips stays
  split when TuxMix restarts or the card is replugged. It came back as a
  stereo pair (AN 3/4 for example).
- Kernel driver: undo, redo and snapshots put back a playback pair's
  stereo or mono state. It flipped back right after.
- OSC, RME dialect: a linked input pair sent the pan of its left channel
  instead of the pair's, and the right submix of a split output pair was
  never sent.
- OSC: a snapshot recalled in the app, or a reset mix, is sent to the
  clients. They kept showing the levels from before.
- GUI: a stereo strip you renamed shows that name as it is in the Channel
  Layout, the menus and the messages. It had the right channel's number
  added ("Vocals/2").

## 0.3.24 (2026-12-20)

### Changed
- GUI: the reverb and the echo are in the Mixer, as in TotalMix FX: one
  column at the right of the strips, by the Control Room. An FX button in
  the sidebar, under M / S / F / dim, shows or hides it; a hidden effect
  keeps running.
- GUI: each row of the Mixer has a rail under it, as in TotalMix FX, with
  the row's name and its scrollbar. Every row scrolls on its own, the
  inputs and the playbacks too when they share a row, while the effects
  and the Control Room stay in place at the right.

### Fixed
- Kernel driver: a replug no longer loses the mix. The card came back with
  the levels of the last shutdown, and what was changed since (faders, EQ,
  routing) was lost. While TuxMix runs, in the window or in the tray, it
  now puts every setting back as it was. 48 V is the exception: it is never
  switched on by itself, TuxMix says so when it was on (that part is not
  tried on a card yet).

## 0.3.23 (2026-12-20)

### Added
- EQ and low cut on every channel of the Babyface Pro: AS 1/2, the ADAT
  inputs and all the outputs, on top of AN 1-4. A linked pair shares one
  EQ. Needs kernel driver 0.2.11; with an older one, AN 1-4 stay the only
  channels with an EQ. The sound of the AS 1/2 and ADAT input EQs is not
  checked yet: that takes an optical source.
- The unit runs 21 mono EQs at 44.1/48 kHz, 10 at 88.2/96 kHz and 5 at
  176.4/192 kHz, a stereo channel taking two. When there is no room left,
  the EQ stays off and TuxMix says why.

### Fixed
- `tuxmix-usb`: the low cut's frequency was wrong above 48 kHz.
- Direct USB backend: changing the sample rate froze the capture and the
  meters that come from it, the unit sent the same 256 frames again and
  again. A new audio session now starts at the new rate.
- ALSA plugin: setting the sample rate could block for many seconds.

## 0.3.22 (2026-12-16)

### Added
- TotalMix Remote: the client's snapshot buttons work. Storing saves the
  mix in that Mix slot, recalling loads it, and the client lights the
  active slot.

### Fixed
- In Class Compliant mode, TuxMix no longer says that routing levels
  "no longer reach the unit" on a kernel where that bug is fixed: an odd
  level, as `alsamixer` can write, is harmless there. The kernel fix is
  in mainline and queued for the 7.3, 6.18 and 6.12 stable kernels. Not
  checked on a unit.

### Changed
- In Class Compliant mode, the first boot on a kernel with that fix can
  bring outputs up nearly silent (about -96 dB): `alsactl` restores the 1
  that the old kernel reported for every output master nobody had set.
  Set those masters again once; the new levels are then saved.

## 0.3.21 (2026-12-13)

### Changed
- Matrix closer to TotalMix's: clicking an output's header or its bus
  label picks that submix; double-click turns a crosspoint off and back to
  the gain it had (it used to reset it); the grid no longer shrinks to
  unreadable text in a small window, it scrolls instead.
- Matrix: a row's channel name turns green while the channel has signal.
- Matrix: an FX Return row, as in TotalMix, sets each output's return of
  the reverb and echo (the Mixer's "return FX" knob).
- Matrix redrawn: the columns widen to fill the window's width, larger
  text, each group's name spans its rows, every other group sits on a
  faint band, and the output labels on a strip.
- Slimmer top bar (34 px instead of 48): the logo without the name, which
  is in the window's title, and smaller tabs. The Matrix lost its title
  line, so the grid gets the room.
- M opens the Mixer and X the Matrix, as in TotalMix.
- Matrix edits no longer move the faders selected in the Mixer, which the
  Matrix does not show. Fader groups still follow, as in TotalMix.

## 0.3.20 (2026-12-12)

### Changed
- Far less CPU. The unit's hardware meters were read back to back, some
  24,000 USB reads a second, about a quarter of a core all the time: the
  unit keeps each peak until it is read, so they are now read 100 times a
  second, with the same readings (measured on a Babyface Pro FS). The
  playback stream is no longer captured for meters the unit already gives.
  Hidden in the tray, TuxMix stops reading and animating the meters
  altogether and only keeps the front panel, the connection and the
  auto-save going (a TotalMix Remote or OSC client still gets meters).
  With the card and the window open: about 31 % of a core before, 1 %
  after.

## 0.3.19 (2026-12-11)

### Changed
- GUI: the strips follow the window, as in TotalMix FX. In the Mixer the
  rows always fit the window's height and resizing scales them smoothly; a
  row wider than the window still scrolls sideways, and Auto picks 2 or 3
  rows, whichever gives the larger strips. The Matrix and Quick views fill
  their window too.
- GUI: the zoom is now a scale, as TotalMix FX's "Set Scale to", from 50
  to 250 %: quick picks in Settings (100, 125, 150, 175 %), Ctrl+wheel in
  5 % steps, Ctrl + and Ctrl - in 10 % steps. It sizes the sidebar, the top
  bar and the panels, and picking one makes the strips take it too instead
  of following the window. A button at the corner of the page, or "Fit
  the strips to the window" in Settings, makes them follow the window
  again. The zoom bar at the foot of the sidebar is gone.
- GUI: the window has no minimum size any more, as in TotalMix FX. The
  top bar fits a narrow window (it drops the wordmark and the "SUBMIX"
  label, pulls its spacing in, and at the very least scrolls sideways),
  and the sidebar no longer folds itself: it stays as you left it.
- GUI: the page's scrollbar takes its own lane while the page scrolls,
  instead of running over the Control Room's buttons.
- GUI: smaller things: the Mixer no longer shows "Submix: ... · Tab for
  Matrix" under Hardware Inputs (it repeated the top bar); the Mixer
  Layout panel's "channels" is a "channel layout" button, and buttons
  lose their "..."; the device settings sign rests in the same grey as
  the buttons beside it.

### Fixed
- GUI: a window hidden in the tray no longer opens by itself when the
  screen blanks or locks on GNOME (#158). GNOME goes into its lock screen
  mode on every blank, even with automatic lock off, and that mode turns
  its tray extension off and back on; TuxMix took that for a tray gone for
  good. A tray that never appears still shows the window at the start.

## 0.3.18 (2026-12-10)

### Added
- GUI: the Mixer comes back as it was left. The Mixer Layout last picked
  stays lit across launches, and folded strips stay folded (hidden
  strips already did).
- GUI: a gear in the top bar opens the TuxMix settings, which were only
  reachable from the tray menu or Ctrl+, (#151).
- GUI: the OSC control surface can be turned on in Settings (it needed
  `--osc`), and Settings has a Troubleshooting section with "Copy debug
  info" (versions, card, backend, desktop, ready to paste in a bug
  report) and "Open config folder".

### Changed
- GUI: Settings is a window of its own instead of a popover, with three
  pages: General (window, zoom, startup, CPU, troubleshooting), Remote
  control (TotalMix Remote and OSC) and Shortcuts. Each setting is a
  switch with a line on what it does.
- GUI: About is shorter: buttons for the source code, reporting a problem
  and the shortcuts, which moved to Settings.
- GUI: Reset Mix left the top bar for the Snapshots panel of the sidebar
  ("reset mix..."). It opens a dialog that groups the entries and says
  what each one does; the notice after each one has an Undo button. The
  folded sidebar has a button for it too.
- GUI: one set of rules across the app (written down in
  `docs/ui-rules.md`): one style for every action button, no readable text
  under 10 px, the same header for every window and popover (a title and
  a close cross whose tooltip names Esc), and OSC LOG no longer styled
  like the view tabs.
- GUI: the device card and the folded sidebar show a sliders sign for the
  device's settings (its knobs move while the panel is open), so it is
  not mistaken for the gear of the app's settings. The Global switches of
  the device popover (MS Proc, AN 1>2, Input Link, EQ for Record, optical
  out) are slide switches, like the other settings.
- GUI: shorter tooltips, and slightly larger, brighter small text in the
  sidebar (empty snapshot slots, group captions).

### Fixed
- A tray that comes up after TuxMix at login (a GNOME extension that loads
  late) now gets the icon: TuxMix waits for it instead of deciding there is
  none. Started with `--minimized`, it stays hidden for up to 20 s while
  waiting, and shows the window if no tray appears; closing hides it once
  the tray is there (#151).

## 0.3.17 (2026-12-09)

### Changed
- Debug logs (`RUST_LOG=debug`) now show every value written to the
  card: on the kernel driver or in class-compliant mode, the control,
  its channel, the old and new raw value and, for a level, the dB; on
  the USB backend, each request as usbmon shows it. A write that changes
  nothing shows at trace only, so a fader drag stays readable.

### Fixed
- The AS1/2 and ADAT input pairs with the kernel driver or the USB
  backend: a fader move on a linked pair turned its left side off in
  that submix, linking a pair turned it off in every submix, and the pan
  knob went the wrong way (L50 came out as R50). The knob is the pair's
  balance again, as for a playback pair.
- GUI: Ext. Input on an AS1/2 or ADAT pair no longer turns its left side
  off in the Main. The pair plays both sides, centred.
- Unlinking an AS1/2 or ADAT pair gives each side the level it really
  sends, its balance included, and linking it again keeps both sides as
  a level and a balance. Nothing is written to the unit either way.

## 0.3.16 (2026-12-09)

### Fixed
- GUI: a slow drag gets a fader past 0 dB again. The detent at the
  reference mark pulled back every move smaller than itself, so a fader
  only left 0 dB when the mouse was already moving fast (#113).
- Joining a playback pair that was split keeps the level of each side,
  as in TotalMix: the louder side becomes the level and the other one
  the balance. Before, the next fader move set both sides to the same
  level. Nothing is written to the unit on the join.
- Splitting a playback pair gives each side the level it really sends,
  its balance included. Before, a split side's fader was still scaled
  by the pair's old balance: after a balance of L50, the right fader set
  to -4.4 dB sent -10.5 dB. Nothing is written to the unit on the split.

## 0.3.15 (2026-12-05)

### Added
- GUI: Talkback reaches the Phones, as in TotalMix. With a Phones pair
  assigned, the talkback input plays there at 0 dB, centred, and the
  Phones' own sources are cut by the talkback dim like the Main. Off puts
  both mixes back.
- GUI: the pan knob of a hardware output is its balance, as in TotalMix.
  The unit has no balance register: like TotalMix FX (usbmon), TuxMix
  lowers the far side's master, linearly (R50 halves the left side), and
  the fader moves both sides and keeps the balance. A split output pair
  has none, and keeps the knob dimmed.
- GUI: meters "pre fx / post fx" in the Options panel, as TotalMix's
  "post FX": the unit's input meters show the level after the EQ. Needs
  kernel driver 0.2.8 (its new "Meter Post FX Switch"); the row only
  shows with it. Kept across launches.
- GUI: meters "level: peak / rms" in the Options panel, as TotalMix's
  "RMS": the meter bars and the numbers over them show the RMS levels the
  unit measures (a sine reads 3 dB under its peak), and OVR still lights on
  the peaks. Shown when the unit's own meters are read. Kept across
  launches.

### Changed
- GUI: Talkback needs a talkback input (device panel, Control Room), as in
  TotalMix: without one the button is greyed out.

### Fixed
- Core: with the kernel driver, the mono inputs (AN1 to AN4) sat 3 dB too
  low in every mix, at any pan: a centred input at 0 dB went out at 0x1000
  per side where TotalMix FX writes 0x16a0. They now get TotalMix's levels,
  and a mix made with an older TuxMix reads back 3 dB lower than it showed.

## 0.3.14 (2026-12-05)

### Added
- GUI: the Control Room picks which output the Main is, as TotalMix's
  "assign > Main Out" (a list over Dim). On another output than PH3/4,
  TuxMix does Dim, Recall and CUE itself with the writes TotalMix FX makes
  there: Dim and Recall set that output's level, CUE copies the cued
  submix onto the Main and puts the Main's own back. Mono stays on PH3/4
  only (greyed elsewhere). Picking the Main writes nothing to the unit, as
  in TotalMix; it is kept across launches, and TotalMix Remote clients see
  the new Main.
- GUI: Mute FX in the Control Room, as in TotalMix: the Main's FX return
  goes off and comes back to its level. The return knob, moved meanwhile,
  sets the level it comes back to.
- GUI: Ext. Input and Talkback in the Control Room, as in TotalMix. Ext.
  Input puts an input pair (picked in the device panel, Control Room) on
  the Main at its own gain and cuts everything else; Talkback dims every
  source into the Main (-20 dB by default) and mutes its FX return. Off,
  or a CUE, puts the Main's mix back as it was.
- GUI: with kernel driver 0.2.7 (its new "Main Out" control), the unit's
  own Dim, Mono and CUE follow the Main to any output: TuxMix points the
  driver at the Main picked in the Control Room, and Mono is no longer
  greyed out there. Older drivers keep TuxMix doing Dim and CUE itself.
- GUI: Main Out B, Speaker B, Phones and "Cue to" in the Control Room, as
  in TotalMix. Main Out B (device panel) carries the Main's mix and FX
  return and stays muted; the new "speaker B" button mutes the Main and
  plays B at the Main's level, Dim included, then gives B its own level
  back. With "Cue to" set to Phones, a CUE plays on the Phones pair and
  leaves the Main alone.

### Changed
- GUI: the Channel Layout lists the Control Room's Main with the outputs,
  as TotalMix does, so it can take a colour too. Its hide box stays off:
  the Main always shows.

## 0.3.13 (2026-12-04)

### Added
- GUI: "Keep the CPUs awake while the card plays" (TuxMix settings,
  off by default). While the card streams, TuxMix holds a CPU latency
  request (`/dev/cpu_dma_latency`, 10 µs), which keeps the cores out of
  deep idle and cuts dropouts at small buffers, at the cost of power. The
  udev rule now grants the seated user that device.
- The WirePlumber rules advertise the nine rates the card runs instead of
  a 32-192 kHz range, so applications only offer real rates.
- TotalMix Remote: RME's TotalMix Remote app can drive TuxMix over the
  network (TuxMix settings, off by default; port 7009, TCP and UDP). The
  client sees the unit as TotalMix FX shows it ("Babyface Pro (1)"), with
  its faders, pans, mutes, solos, stereo links, preamp switches, output
  faders, Dim, Mono and meters; what it changes goes through the same path
  as a click in TuxMix. Checked with TotalMix Remote 1.43 for Windows
  against a Babyface Pro FS: the layout, the Main output, the rate, the
  meters, a playback fader, and from the client mute, solo, stereo link,
  phase, PAD, 48V, Dim, Mono and preamp gain, each reaching the card; a
  gain changed on the card by another mixer shows up in the client. EQ,
  dynamics, snapshots and channel names are not served yet. A firewall must let the client reach port 7009, and a
  client that cannot resolve the computer's name may never connect: give
  it the address in its hosts file.
- GUI: strips can be hidden from the Mixer, like TotalMix's Channel
  Layout. "channels" in the Mixer Layout panel, or a right-click on a
  strip, opens a list of every strip with a shown/hidden switch and a
  "show all". As TotalMix's "Hide Channel in Mixer/Matrix", a hidden
  channel leaves the Mixer and the Matrix; the Quick view keeps every
  channel, and the Control Room's Main cannot be hidden. Hidden strips
  are kept across launches and stored in the Mixer Layout slots with the
  collapsed ones; a slot stored by an older version still loads.
- GUI: right-click on a strip opens its menu where you clicked, as in
  TotalMix. Inputs and playback: clear the strip's mix (out of every
  submix), copy it, paste it on another input or playback strip, and paste
  an input's EQ and low cut on another input. Outputs: clear the submix,
  copy it, paste it on another output, or mirror it there (the output
  then follows that submix until "Remove mirror"; kept across launches).
- GUI: strips can carry a colour, picked in the same Channel Layout
  dialog. As in TotalMix it tints the whole strip and its name (a collapsed
  strip shows a dot over its top). The dialog is a table like TotalMix's:
  channel, hide box, colour.
  Five tags (violet, magenta, rose, sand, slate) that stay clear of every
  hue the mixer already gives a meaning; kept across launches.

### Fixed
- A linked stereo pair moved by another mixer (alsamixer, QasMixer, the
  front panel) now updates its fader when only the right side changed.
  The re-read tested each side on its own and skipped the left strip,
  which is the one the fader shows (#113).
- Class compliant mode: a level that reads back as 1 (a crosspoint the
  kernel bug has stranded, or a `Main-Out` nothing wrote since the module
  loaded) shows as off instead of -90.3 dB (#115).
- GUI: a notice or an opened panel no longer scrolls the mixer back to
  the top.

## 0.3.12 (2026-12-01)

### Changed
- GUI: the volume and FX faders share one rail width, and rails and
  meters have rounded ends instead of square ones.
- GUI: each hue has one meaning, the one TotalMix FX gives it: white for
  anything that is on, cyan for mute (it was an azure close to the
  playback blue), amber for solo, red/green/blue for EQ bands 1/2/3. The
  effects' orange is gone: FX faders, the Send FX knob and the reverb/echo
  switches are white/silver like everything else. Lit buttons no longer
  glow.
- GUI: the FX fader takes the strip fader's cap; as in TotalMix it is the
  only fader that fills its rail. Every knob arc outside the EQ is silver.
- GUI: type tags (MIC, INST, ADAT, PB, OUT...) are one neutral color and
  strip cards are no longer tinted per type. LOOP keeps its amber.
- GUI: a preamp strip shows a mic (lit while 48V is on) or guitar icon and
  its gain in dB beside the pan knob, as TotalMix does; clicking it opens
  the settings panel.
- GUI: knobs print their unit under the value ("35" over "ms"); the EQ
  prints frequencies as "1.00k".
- GUI: an opened settings/EQ/trim panel is joined to its strip, a step
  darker, and the strip's button becomes a tab into it.
- GUI: EQ, low cut, reverb and echo on/off are slide switches. A lit button
  is its color as outline and label over a tinted fill, as in TotalMix,
  instead of a solid block. Panel labels are lowercase (stereo, gain, pad,
  send FX).
- GUI: the EQ heads its columns with the band numbers in their colors, and
  each band's type button shows the response shape (bell, low shelf, high
  shelf, flat when off) instead of a word.
- GUI: snapshot and layout slots show an LED before the name (lit for the
  slot in use, dim for a stored one), as in TotalMix, instead of a box.
- GUI: the Matrix's source group captions carry the tick in their role
  color (inputs red, playback blue) that the mixer's section titles have.
- GUI: a green signal LED at the foot of every meter lights while any
  signal arrives (above -90 dBFS), so a source too quiet for the -60 dB
  scale still shows it is there.
- GUI: output strips label their cue button "CUE", as TotalMix does,
  instead of "C"; M, S and CUE share one size and baseline. The Control
  Room's buttons sit in a darker column, Store set apart by a rule.
- GUI: knob values are a size larger (10 px instead of 8), the units
  under them 8 px. Idle buttons use one grey everywhere (the strips had a
  steel blue-grey of their own), and the groups' "clear" has the same box
  as "edit" beside it.
- TUI: a meter whose level is too low to fill a cell shows a green sliver
  at its foot while any signal arrives (above -90 dBFS), like the GUI's
  signal LED.

### Fixed
- USB backend: splitting a playback pair or joining it again writes
  nothing to the unit, as TotalMix FX does (babyface-pro-linux #76). It
  wrote 0 dB for the pair's left channel and silence for its right one
  into AN1/2, and joining wrote back a level the right channel never had.
  Checked on a Babyface Pro FS with usbmon: PB1/2 at 0x0800 into AN1/2,
  split and join now send nothing. A pair whose width is not +1.00 still
  has its width written out on a split and back on a join (not measured
  on TotalMix).
- GUI: a collapsed strip's meter now lines up with the strips beside it
  (same 0 and -60 lines) and its card is as tall as theirs; both were 12 px
  off since the peak readout was added above the full strip's meter. Its
  vertical name is the size of the other strips' names, and its M/S are one
  joined pill like the full strip's.
- `tuxmix-usb`: the band EQ words (`protocol::eq_band_storage`) now use
  TotalMix FX's alpha, sin(w0 / (2 Q)) instead of sin(w0) / (2 Q), for the
  bell and both shelves (point 9 of issue #20), and the high shelf's `a1`
  has the sign of the RBJ cookbook. The old high shelf was far off: asked
  for +12 dB at 1 kHz, it cut the bottom by 41 dB and raised the top by
  up to 29 dB. Measured on a Babyface Pro FS (AN1/AN2's own noise, post-EQ
  capture): the new words give the predicted response within 0.5 dB RMS.
  The alpha follows the kernel driver, whose notes record the comparison
  with TotalMix FX; the unit applies either formula as computed.
- Class-compliant mode: the GUI no longer shows the CUE button on output
  strips, and the TUI no longer lists `c:cue`. CUE and the optical output
  format need RME's protocol, so their messages and keys (`c`, `w`) are
  now dropped in this mode, like the EQ and trim ones.

## 0.3.11 (2026-11-30)

### Added
- IN3 and IN4 each take their own reference level, as in TotalMix FX with
  the pair split (issue #20). The unit has a +4dBu bit and a Boost bit
  for each input; the USB backend used to set both inputs together. The
  ALSA backend does the same once the kernel driver's `Instrument Ref
  Level` has one value per input (kernel driver 0.2.6); with an older
  driver the two inputs still share one setting. Checked on a Babyface
  Pro FS: setting IN3 to +4dBu leaves IN4 at -10dBV.

### Fixed
- The USB backend no longer cycles the two high bits of `wIndex` in mixer
  writes. They are the two lowest bits of the unit's 18-bit gain, not a
  transaction counter (issue #20), so the same fader setting could land up
  to 3/4 of a step apart depending on the write's turn: about 0.4 dB around
  -60 dB, several dB near the bottom of the fader. Measured on a Babyface
  Pro FS through the AS1/2 loopback. They are now always 0.
- The USB backend's AN1/2 link and AN 1>2 writes no longer turn the
  instrument inputs' Boost off. The `0x21` write that follows them carries
  the Boost (issue #20); it was always `0x0000`, which clears it. The
  kernel driver already did this.
- A pitch change on the USB backend no longer resets the clock source to
  Internal, the optical output to ADAT and EQ for Record to on. The
  settings word sent after the pitch was a fixed `0x0001`; it is now the
  current one, as the kernel driver sends (issue #20).
- The USB backend now runs at the sample rate it is asked for. It only set
  the alt-setting, which picks the speed (x1, x2, x4) but not the clock,
  and the session init leaves the 48 kHz family: 32, 44.1, 64, 88.2, 128
  and 176.4 kHz ran at 48, 96 or 192 kHz instead. It now writes the rate
  family and the settings word too, like RME's driver and the kernel
  driver, and 64/88.2 kHz use alt 2 and 128 kHz alt 3 (issue #20).
  Measured on a Babyface Pro FS with the new `ratecheck` example: all nine
  rates within 0.1 %.
- In Class Compliant mode, levels are read and written on the kernel's
  scale: 0 dB is 32768, half of the controls' range, and the top (65536)
  is +6 dB. TuxMix took the top for 0 dB, so every level showed 6 dB low
  and its 0 dB was really +6 dB (issue #104). Faders now reach +6 dB in
  this mode as in the proprietary one. TuxMix also writes only even
  values: the kernel stores bit 0 of a level over bit 9 of the control's
  register, so an odd value sends every later write on that crosspoint
  to another register until the module is reloaded. Checked on a
  Babyface Pro FS in CC mode (raw values read back after each write).
- In Class Compliant mode, the GUI warns when routing levels no longer
  reach the unit because of that kernel bug (they read back odd), and
  says how to clear them; the TUI says it on exit.

### Changed
- The thin FX fader in a strip (send, or an output's FX return) moves only
  by dragging, from where it is. A plain click used to throw it to the
  clicked spot, and it is thin enough that a click meant for something
  else could cut an effect's return without anyone noticing. Double-click
  still turns it off and the wheel still nudges it. When the mixer
  shortens the faders it no longer gets shorter than 32 px (at 100 %);
  the icons under it close up instead.

## 0.3.10 (2026-11-27)

### Added
- Reverb and echo, TotalMix FX's FX panel, in the sidebar. With kernel
  driver 0.2.5 and the Pro Audio profile, TuxMix computes them on the host
  as TotalMix does (see `host_fx`), turns the driver's `Host FX Switch` on
  while one is on, and restarts the effect a moment after a knob settles.
  The settings are saved with the window's preferences. Each source's FX
  send and each output's FX return set how much goes in and comes back.
  Checked on a Babyface Pro FS: TuxMix started with the reverb on turned
  the switch on, ran the filter, and PH3/4 played the reverb tail. On quit
  it stops both. The filter also dies with TuxMix if TuxMix is killed.
  Picking a reverb type loads its own pre delay, room scale, cuts, smooth
  and width, so the knobs move to the type like a preset; the volume stays.
- `tuxmix_core::host_fx`: the reverb and echo of the Babyface Pro FS, which
  TotalMix FX computes on the host. TotalMix-like settings (reverb type,
  pre delay, room scale, low and high cut, smooth, width, volume; echo type,
  delay or BPM, feedback, high cut, width, volume) give four impulse
  responses, one per input and output side, for a PipeWire filter-chain of
  convolvers between the FX bus (capture channels 13/14 of kernel driver
  0.2.5) and the FX return (playback 13/14). The reverb types are modelled,
  not RME's sound. `cargo run -p tuxmix-core --example host-fx-files` writes
  the files to try by hand.
- `host_fx::Runner` runs the effect: it writes the response and the config
  to `$XDG_RUNTIME_DIR/tuxmix`, starts `pipewire -c` on them, and restarts it
  when the settings change. A filter left by a TuxMix that crashed is
  stopped first, so two never add up. `RmeDevice::set_host_fx` drives the
  driver's `Host FX Switch`, and `pw_meter::fx_nodes` finds the card's
  14-channel nodes. `cargo run -p tuxmix-core --example host-fx-run -- reverb
  10` tries it on the card. Measured on a Babyface Pro FS: the reverb tail
  falls about 45 dB in a second, and the default echo repeats every 0.6 s,
  14 dB down each time. The effect also follows the volume of the card's
  PipeWire sink, so keep that at 100 % for TotalMix's levels.
- CUE with the kernel driver, through its new `Cue` control (driver 0.2.5).
- Pan on the stereo strips (playbacks, AS and ADAT pairs) with the kernel
  driver, as TotalMix FX's balance: only the far side drops, linearly, so
  R50 puts the left side at half and leaves the right one. Measured with
  usbmon against TotalMix FX. A stereo strip reads its level and balance
  back from both sides.

### Changed
- The Mixer fits a slightly lower window without scrolling: the faders
  shorten, down to 80 % of their size, when that is enough for every row
  to show. When it is not, they keep their size and the page scrolls as
  before. The thin FX fader beside them shortens too, so every card in a
  row stays as tall as its neighbours. Checked at 818x846 (75 %), where
  the outputs used to fall below the fold, and at 1700x820.
- The sidebar follows the zoom down to 85 % instead of stopping at 100 %,
  so it keeps the strips' proportions when zooming out.
- The FX panel is compact, closer to TotalMix FX: smaller knobs, three to
  a row, and each effect's volume on a fader beside them. Each effect now
  takes two rows instead of three, and the whole sidebar fits on a 1080p
  screen. The on/off buttons carry a light that turns orange when on.
- Mixer strips are narrower, 88 px instead of 96 at 100 %, closer to
  TotalMix's density: the fader track went from 26 to 22 px. Inputs and
  playbacks now sit side by side from about 1500 px wide. A strip's type
  tag is left out when its name already starts with it ("ADAT3/4" no
  longer reads "ADAT3/4 ADAT").

### Fixed
- The PipeWire meters take the 14-channel devices of kernel driver 0.2.5
  (channels 13/14 are its FX bus). They gave up on anything past 12, so with
  that driver they showed nothing.
- CUE on the proprietary USB backend now does what TotalMix FX does: Main
  (PH3/4) plays the cued output's submix, and gets its own back on release.
  It used to put one playback pair at 0 dB on AN1/2 and mute the others
  there.
- The balance of a stereo strip on the USB backend went the wrong way and
  ignored its sign: R50 and L50 both lowered the right side. Moving the fader
  now keeps it, and so does a scene.
- Width on the proprietary USB backend is now per stereo source, as with
  kernel driver 0.2.4, and written as TotalMix FX does: each output side
  takes `(1 + w) / 2` of its level from the source's own channel and
  `(1 - w) / 2` from the other one. The old global knob wrote fixed levels
  into AN1 and AN2 on AN1/2, over the ones set there, and recalling a scene
  did it again. A scene's saved global width is no longer applied. Checked
  with usbmon on a Babyface Pro FS.
- On the proprietary USB backend a solo no longer puts the soloed strip at
  0 dB on AN1/2 (-6 dB for a linked analog input), and switching CUE off no
  longer puts every playback there: both wrote a fixed value over the
  fader. Soloing a strip that an earlier solo had silenced brings it back on
  all outputs, not only AN1/2.
- On the same backend, a strip keeps its pan when it comes back from a mute
  or a solo, moving the fader of a muted strip no longer unmutes it, and a
  scene's mutes, solos and analog pans are written to the unit. CUE is not
  recalled with a scene.

## 0.3.9 (2026-11-25)

### Added
- A Width knob in the settings panel of every stereo strip (playbacks, AS
  and ADAT inputs), as in TotalMix FX: +1.00 is plain stereo, 0 is mono and
  -1.00 swaps the sides; double-click resets it. It drives the
  `<source> Width` controls of kernel driver 0.2.4. That driver has no global
  `Width` any more, so the device panel's knob only shows where it still does
  something; it used to move without writing anything. In the TUI, `u` and
  `j` move the selected strip's width.
- The Babyface Pro FS's hardware meters: the unit streams 40 peaks and RMS
  levels on bulk IN 0x85 (interface 1, left alone by the kernel driver).
  `tuxmix_core::babyface_meters` decodes them (inputs, playback, outputs,
  FX bus), with the scales and slot map checked on a unit, and
  `tools/probes/babyface-meters.c` prints them. `tuxmix_usb::HwMeters`
  reads the stream on a thread, and the kernel-driver backend now meters
  the twelve inputs from it when the `usb` feature is built and the unit's
  interface 1 can be claimed, falling back to PipeWire or the capture PCM
  otherwise (`TUXMIX_NO_HW_METERS=1` forces the fallback). The playback and output
  meters read the unit's own levels too, in place of the sink monitor and
  the host-side power sum (`RmeDevice::playback_levels`/`output_levels`).
- Device profiles describe what each input can do (preamp gain range, 48V,
  pad, Hi-Z, AutoSet, reference levels, EQ), the unit's USB IDs, its
  control protocol and whether a backend drives it. The strips and the
  simulation read these instead of guessing from the channel type.
- Simulation profiles for the Fireface UCX, UCX II, 802, UFX, UFX II,
  UFX III and UFX+, generated from oscmix's channel tables:
  `TUXMIX_MOCK_MODEL=ucx2 tuxmix --mock` shows a UCX II. None of these
  units is driven yet, and none of the tables was checked on a unit.
- The no-device screen names more RME units (Fireface UC in every mode,
  Babyface classic, UCX and UCX II in both modes, Digiface USB, ADI-2) and
  says which project or driver supports each one meanwhile.
- `tuxmix_core::latter`: the word format, mixer coefficient, meter packet
  and write-safety rules of RME's "latter" protocol (Fireface UCX, 802,
  UFX family, UCX II), tested against values measured on a UCX by other
  projects. It sends nothing yet: the groundwork for a backend.
- `tuxmix_core::ucx_hwdep`: the Fireface UCX's DSP through the hwdep node
  of realbogart's `snd-fireface-ucx` driver (register table, meters,
  status, guarded writes), and `cargo run -p tuxmix-core --example
  ucx-probe`, a read-only check for UCX owners. No mixer backend uses it
  yet.

### Fixed
- Starting the GUI or the TUI no longer writes the auto-saved mix over the
  card's. With the kernel driver the saved mix must not be re-applied, since
  the card already reports its levels. But the first auto-save, three seconds
  in, took the file from the last session for a write by the other UI and
  applied it. The TUI also applied it at startup. A mix changed since then
  (by `alsactl`, the front panel or a driver update) went back to the old one.
- With the proprietary USB backend, a stereo source (the playbacks and the
  AS and ADAT inputs) is now written on TotalMix FX's stereo scale, `0x2000`
  at 0 dB and `0x4000` at +6 dB, instead of the mono one. The mono scale put
  it 3 dB low and stopped its fader at +3 dB. The four analog inputs keep
  their mono scale and pan law. Scenes store levels, not raw values, so a
  stereo source in a scene saved before this sounds 3 dB louder on this
  backend than it did, which is TotalMix's own level. Found in the captures
  of #20.
- A Mixer row that scrolls sideways with a Control Room (any unit whose
  outputs outgrow the window) laid the Control Room card out at infinite
  height: its horizontal scrollbar was drawn off screen, and the software
  renderer (tiny-skia) panicked building the quad. The card now keeps its
  natural height in such a row.
- The proprietary USB backend names the instrument inputs IN3 and IN4, as
  the kernel-driver backend and TotalMix do, instead of AN3 and AN4.
- A fader just below 0 dB reads "0.0 dB" instead of "-0.0 dB".

## 0.3.8 (2026-11-13)

### Added
- A Presets menu in the EQ panel of an analog input, with TotalMix FX's
  fourteen factory presets (Modern Bass Treble, Telephone, Live Vocal Mic,
  Notch and the rest) and its Reset (flat bands at 50 Hz, 1 kHz and 10 kHz,
  12 dB/oct low cut). A preset sets the three bands and the low cut's
  frequency and slope, and leaves the EQ and low-cut switches as they were,
  as TotalMix does. The band types were read off TotalMix FX on a Babyface
  Pro.
- A mono button in the Control Room card, as in TotalMix FX: it sums the
  stereo sources into the Main pair. TotalMix writes the Main crosspoints of
  a playback pair at half level on both sides, which the kernel driver's new
  `Main Mono Switch` does; it needs a driver that has it. The 0.3.7 notes
  said Mono writes nothing over USB, which was wrong.
- A Dim knob in the device panel's Output section sets how much Dim takes
  off, from -65 to 0 dB (-20 by default), like "Main Out Dim" in TotalMix
  FX's Mixer Settings; double-click resets it. It drives the kernel driver's
  new `Dim Level`, so it needs a driver that has it.
- A "Send FX" knob in the settings panel of every input and playback strip
  and a "Return FX" knob in that of every output pair, as in TotalMix FX
  (-65 to 0 dB; double-click turns it off). They drive the kernel driver's
  new `<source> FX Send` and `<output> FX Return` controls, so they only
  show with a driver that has them. TotalMix's scales were measured with
  usbmon: a send has 0 dB at 0x1000, a return at 0x4000.
- A numeric peak readout over each meter, as TotalMix prints it: the
  loudest level of the last two seconds in whole dBFS, "OVR" once the
  channel has clipped and "UFL" for silence. A linked pair shows one value
  per channel; a strip without a real meter leaves the row blank so the
  faders stay level.
- With no supported device, the waiting screen names an RME unit it finds on
  the USB bus (Fireface UC, UCX or any other under RME's vendor ID) and says
  it is not supported yet, instead of only asking to check the cable. A
  Babyface Pro in class-compliant mode is told how to switch back.

### Changed
- A strip is closer to TotalMix FX: M and S are one joined pill, the Ø, gear
  and EQ icons are bare glyphs until switched on, the idle labels of M, S, T,
  Ø, gear and EQ take TotalMix's steel grey-blue, the dB readout is larger
  and brighter, the route sits in a full-width dark field with a drop-down
  arrow, the fader's rail is a dark slot, and the cap no longer touches the
  readout below it. The peak readouts are larger, the left channel's at the
  strip's left edge and a linked pair's right channel's at its right edge.
- Every strip has a thin FX fader at the top of its right column, as in
  TotalMix FX: the send into the effects on inputs and playback, the return
  from them on outputs. It drives the same level as the knob in the strip's
  settings panel, which now has its caption on two lines beside an orange
  knob and fits the panel's width.
- Role colours, after TotalMix FX: the tick in front of a mixer row's title
  is red for the hardware inputs, blue for the software playback and green
  for the hardware outputs. The theme stays dark.
- The knobs draw their sweep as a ring around the face: a track for the
  whole turn and the value on top of it (from the centre for pan, gain and
  width, from the start for frequency and Q), as TotalMix does. A bare dark
  disc was hard to tell from the card, and the tick now sits inside the
  face.
- An input strip whose output pair has Loop on is tagged LOOP instead of its
  type: its meter shows that output, not the input (#23).

### Fixed
- The simulated device (`--mock`) capped a fader at 0 dB; it now goes up to
  +6 dB like both real backends.
- With the proprietary USB backend, closing it while the audio streams were
  running crashed (a segfault in `libusb_cancel_transfer`): the device handle
  was closed before the streams that use it. The streams are now stopped
  first.
- EQ for Record was inverted on the libusb backend: the toggle set bit 6 of
  the settings word when ticked, and the unit takes that bit as "EQ for
  Record off". It is now on by default, as in RME's settings dialog, and
  clearing it writes bit 6 (`0x0041`), checked against RME's driver and
  TotalMix FX. Scenes saved before this keep the unit's default instead of
  reading their old value back, since it meant the opposite.
- A mono input's pan follows TotalMix FX's constant-power law instead of a
  linear one: centred, each side sits 3 dB down (0x16a0 at 0 dB, measured on
  the real TotalMix), and a hard pan gives the whole level to one side. A
  centred source used to come out 3 dB louder than in TotalMix. The Matrix
  view and the output meters use the same split.
- With the proprietary USB backend, the pan of the analog inputs (AN1, AN2,
  Instr 3/4) now reaches the unit: it used to be ignored. Both crosspoints of
  the pair are written on TotalMix FX's constant-power law (centred 0x16a0 per
  side at 0 dB), and moving the fader or the phase switch keeps the pan.

- Starting the USB streams could free transfers that were still in flight when
  one of them failed to allocate or submit (an unplug during start, a rate
  change), so their completions wrote into freed memory. The streams are now
  cancelled and drained before anything is freed, and a poisoned lock in the
  audio ring is recovered instead of panicking inside the libusb callback
  (#69, thanks to Vyeche).
- With the proprietary USB backend, a channel or submix the unit does not have
  (from OSC or a hand-edited scene) panicked; it now returns an invalid
  channel error (#70, thanks to Vyeche).

## 0.3.7 (2026-11-09)

### Added
- A Control Room section against the mixer's right edge, by the sidebar, as
  in TotalMix FX on this unit: PH3/4 becomes Main, beside a card of Dim and
  Recall, with Store apart at the bottom. Recall is host-side, as in
  TotalMix, and lasts until the app closes. Mono, Ext. Input, Mute FX and
  Talkback are left out (Mono does write over USB: see Unreleased).

### Changed
- Every source file now carries an `SPDX-License-Identifier` and the
  copyright line, so attribution survives a fork or a vendored copy.
- `tools/alsa` is GPL-3.0-or-later rather than MIT: the plugin it builds links
  `tuxmix-sys` (GPL-3.0), so the binary it installs was already a GPL-3.0
  work. The rest of the tools stay MIT.
- [`TRADEMARK.md`](TRADEMARK.md) states the naming policy that applies to
  forks.
- The Mixer's faders grow to fill the window's height, as in TotalMix FX,
  instead of leaving the bottom of a tall window empty. They stop at twice
  their base length, and keep their base length (the page scrolls) when the
  rows do not fit.
- The T, Ø, settings and EQ buttons beside each fader are larger
  (18 x 20 px at 100 %, from 15 x 14), with larger labels.

## 0.3.6 (2026-11-05)

### Added
- Reset Mix, a menu beside the view tabs with the entries of TotalMix's
  Options > Reset Mix that this device can honour: straight playback, clear
  all submixes, clear channel effects (EQ and low cut off, the band settings
  kept), set output volumes (all at 0 dB), reset channel names, set all
  channels mono or stereo, set inputs mono and outputs stereo, and total
  reset. Each entry is one undo step.

### Fixed
- Undoing an EQ change or recalling a snapshot on the ALSA backend updated
  the EQ on screen but not on the card.
- An EQ band that had never been set read 0 Hz from the driver, so switching
  it on left the curve flat. It now starts at 1 kHz, Q 0.7, on the card too.
- The Submix field slid under the sidebar in a narrow window. Below about
  1000 px at 100 % zoom, the bar now drops the wordmark and the Submix label.
- `--version` started the GUI; both apps now print their version.

## 0.3.5 (2026-10-29)

### Added
- Release packages: each GitHub release gets a prebuilt binary tarball
  (the new `tuxmix-bin` AUR package), a `.deb` and an `.rpm`.
- A udev rule (`tools/udev/70-tuxmix.rules`), installed by every package,
  that lets the logged-in user open the card for the USB backend.

### Changed
- `tuxmix-gui` and `tuxmix-tui` are now GPL-3.0-only, what their binaries
  already were as a whole since they link `tuxmix-usb` and `tuxmix-sys`.
  `COPYING` holds the GPL-3.0 text and every package installs it;
  `tuxmix-core`, the tools and the docs stay MIT.

## 0.3.4 (2026-10-29)

### Changed
- Without an interface, the GUI no longer opens the simulation: it shows
  what is missing and what to check, waits for the card and opens it as
  soon as it is plugged in. The simulation is still there as a demo from
  that screen, under a banner, and `--mock` is unchanged. The TUI prints
  the same message and waits.

### Fixed
- Launching the GUI before plugging the card in left it in the simulation
  until a restart.
- A linked input pair showed as one strip but sent its two channels as
  mono into every submix, and its pan moved only the left channel. A
  linked pair now puts its left channel hard left and its right channel
  hard right, and its pan moves both together. The AN1/2 microphones are
  no longer linked by default, so a single microphone stays centred
  (#23).
- The ALSA backend now re-reads the card every two seconds, and once a
  second after opening. The driver does not notify host-side writes, so
  udev's `alsactl restore` could land after TuxMix's initial read and
  leave the faders showing the factory defaults while the unit held the
  restored levels, so a monitor fader read as off while the unit still
  passed signal (#23).
- The USB backend's crosspoint map had AN1/2 and PH3/4 swapped and every
  pair after it shifted, so a mix into one output landed in the next
  pair's submix. The map is now `0x34 * pair + 0x1A * side + source`,
  matching the kernel driver's fix and the captures in #31.
- The output meters showed a left-only source on the right output too:
  they summed each source's level into the whole output pair. They now
  follow its side, from the pan for the analog inputs and from the
  channel for the stereo sources and the playback channels (#23).

## 0.3.3 (2026-10-26)

### Added
- `--osc-dialect rme` makes the OSC bridge speak RME's documented
  TotalMix address space: 0-based indices, dB faders, pan in -1.0..+1.0,
  `/mix/{in|pb}/<source>/<submix>/{fader,faderlin,balpan,solo}`,
  per-channel `mute`, `/output/<n>/volume`, `/status/*`, and the `/send*`
  dump requests. `oscmix` is kept as an alias, since oscmix speaks the
  same dialect. The default dialect is unchanged.
- Meter peaks go out as `/level/{in|pb|out}/<n>` in dB, only when they
  move, with `/set/level/peak|rms|fx` selecting what each message carries.
- The RME dialect covers the per-channel preamp controls: `/input/<n>/gain`,
  `/48v`, `/pad` and `/phase`, plus `/output/<n>/loopback`, in both
  directions and in the full snapshot.

### Fixed
- A full-state snapshot no longer loses its tail: the outbound queue held
  100 messages and `try_send` silently dropped the rest, which hid every
  output channel on refresh.
- A preamp gain changed on the unit now reaches the UI: the ALSA backend
  re-reads the four gains on a 250 ms poll, not only on an ALSA event.
- Opening TuxMix no longer re-applies the auto-saved snapshot over the ALSA
  backend: the unit is the source of truth for levels and gains, so only
  the channel names are restored. A crosspoint at the 50% position now
  reads as 0 dB instead of being rewritten to -6 dB.
- Input meters no longer open the card's capture PCM directly: they read
  PipeWire's own source when it is running, so the capture node stays in
  the graph and the card no longer reports the meter's 1024-frame period.
  A system without PipeWire keeps the direct capture as a fallback.

## 0.3.2 (2026-10-23)

### Fixed
- `tuxmix` and `tuxmix-tui` print their usage for `-h`/`--help` instead
  of trying to open a device.
- With no device, the simulation fallback no longer applies the real auto
  scene (which failed with `SceneModelMismatch`), and the message now says
  that the simulation is starting.

## 0.3.1 (2026-10-23)

### Fixed
- Input meters follow the kernel driver 0.2.0's capture order (AN1-4,
  AS1/2, ADAT3-8; AS1/2 is now on capture 4/5).

## 0.3.0 (2026-10-23)

### Added
- Background mode: tray icon (StatusNotifierItem) with Hide/Show, Dim,
  Recall mix 1-8, Settings and Quit; closing the window keeps the app
  running when a tray exists; one instance per session; `--minimized`;
  autostart toggle; Ctrl+, opens TuxMix settings.
- Device settings: PipeWire sample rate and buffer size (16 to 2048
  samples, the low ones when the driver allows), with a one-line latency
  readout from the card's own stream.
- Quick view opens the strips' settings, EQ, trim and route panels, drawn at
  the strips' scale.
- Refused device writes are shown for a few seconds instead of swallowed.
- Zoom control, adaptive window scaling, resizable and double-click
  collapsible sidebar, undo/redo, snapshots and layouts, custom channel
  names.

### Changed
- The GUI runs as an iced daemon so that hiding in the tray closes the window
  (hiding is a no-op on Wayland).
- Dev builds optimize dependencies, release builds use thin LTO: clicks were
  laggy under `cargo run`.
- Idle CPU: adaptive tick, cached canvas layers, 1024-frame input metering.

### Fixed
- Strip panels could not be closed again in stacked layouts (canvas widgets
  answered `Idle` instead of `None` to the pointer).
- Linked-pair solo cleared its partner on the hardware backends.
- Undo recorded empty steps on Matrix hover.
