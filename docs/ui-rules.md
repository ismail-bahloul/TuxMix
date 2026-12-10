# GUI rules

The rules every screen of the GUI follows, so that a new control looks like
the ones beside it. The tokens and styles live in
`tuxmix-gui/src/theme.rs`.

## 1. Letter case

| Where | Case | Examples |
|---|---|---|
| Navigation and section titles | CAPS | QUICK, SETTINGS, HARDWARE INPUTS, CLOCK |
| Compact mixer controls (sidebar, strips, strip panels) | lower case | mute, gain, low cut, reset mix... |
| Windows and popovers (titles, rows, buttons) | Sentence case | Clock source, Copy debug info, Close |

Product and protocol names keep their own spelling (EQ, CUE, MS Proc,
AN 1>2, TotalMix Remote, OSC).

## 2. One button style per role

| Role | Style | Examples |
|---|---|---|
| Mixer toggle, lit while on | `toggle_button` and its joined variants | M, S, dim, 48V, group links |
| Setting that stays | slide switch (`theme::switch`) | preferences, the device's Global switches, EQ on |
| Action, done once | `action_button` | clear, reset mix..., Copy debug info, Undo |
| Secondary or utility | `ghost_button` | Close, undo / redo, store |
| One choice among several | `segment_cell` inside a `segment_track` | auto / 3 / 2, peak / rms, TuxMix / RME |
| Navigation between views | `tab_toggle` | QUICK, MIXER, MATRIX |

Only the view tabs use `tab_toggle`: a button that opens a window (SETTINGS)
or a drawer (OSC LOG) is a tool, not a view.

## 3. Text sizes

Five sizes: `TEXT_XS` 10, `TEXT_SM` 11, `TEXT_MD` 13, `TEXT_LG` 16,
`TEXT_XL` 22 (at 100 % zoom). Text someone reads is never smaller than
`TEXT_XS`. `TEXT_MICRO` (8) is for marks inside graphics only: meter and
fader scales, units inside a knob, the EQ plot's axes, the Matrix grid's
cell labels. No size is computed by hand (`TEXT_MD * 1.2`): add a token.

## 4. Overlays

| Kind | Looks | For | Examples |
|---|---|---|---|
| Window | centered, dims the app (`settings::modal`) | something done once, with focus | Settings, About, Reset Mix |
| Popover | beside what opened it, no dimming | live settings of the card or a strip | Device, Channel layout |
| Strip panel | attached to its strip | one channel's details | EQ, settings, trim, routing |

Windows and popovers have the same header: the title at `TEXT_LG` and a
Close `ghost_button` (`settings::dialog_header` builds it for windows). Escape and a click
outside close them. What belongs to the card opens from the card (the
device card in the sidebar); what belongs to TuxMix opens from SETTINGS.

## 5. Colour

Monochrome with a white accent. Hues keep TotalMix's meanings and nothing
else: mute cyan, solo amber, the EQ bands' colours, the role colours of
inputs, playback and outputs, and the meters' green, amber and red. The
amber of "Simulated" on the device card is the one other use: it warns
that no real card is driven.
