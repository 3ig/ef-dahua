# PTZ

Status: specified from public sources. Detection was tried with the project's own
client on both devices, and moving **works on device A** with the JSON calls. Which
speed argument it needs is still open.
No PTZ command occurs in the capture.
Written by analysis sessions only; see [CLEANROOM.md](../CLEANROOM.md).

Scope: detecting PTZ, move, zoom, focus, presets. Tours only by name.

The calls are JSON messages in 0xF6 frames on the control session
([dvrip-37777.md](dvrip-37777.md), [dhip-rpc.md](dhip-rpc.md)). As with every
call, `params` must always be present, null when empty (device B).

## Sources

| Id | Source |
|---|---|
| HA | Dahua HTTP API specification, revision 2.12, 2017-03-15, sections 4.10.4 to 4.10.9. https://support.amcrest.com/hc/en-us/article_attachments/360012029291 |
| HB | Dahua HTTP API for IPC, version 1.40, section 7.2. https://wiki.dno-it.ru/wp-content/uploads/2023/06/dahua_http_api_for_ipcsd-v1.40.pdf |
| IV | `ItsNotGoodName/ipcmanview`, MIT. https://github.com/ItsNotGoodName/ipcmanview (`pkg/dahuarpc`): JSON calls over the web port |
| DR | `ItsNotGoodName/dahua-rpc`, permissive licence. https://github.com/ItsNotGoodName/dahua-rpc: JSON calls over the web port |
| HC | `mkbyme/ha-dahua-controller`, MIT. https://github.com/mkbyme/ha-dahua-controller (commit `6bb794d`; `dahua_rpc.py`): JSON calls to cameras |
| PD | `OpenIPC/python-dhip`, MIT. https://github.com/OpenIPC/python-dhip (commit `5a0e7d3`; `dahua/client.py`): JSON calls to cameras |
| OH | `wojciehm/open-dahua-h5a`, MIT. https://github.com/wojciehm/open-dahua-h5a (commit `d82f45f`): JSON calls **over port 37777, in 0xF6 frames**, to two camera models |
| HX | `H3xano/dahua-rpc-api`, MIT. https://github.com/H3xano/dahua-rpc-api (commit `7e521b2`; `modules/04-ptz-lens.md`): list of web interface calls, partly marked incomplete |
| BN | `techkrzysiek/BetterNVR`, GPL-3.0, read for facts only. https://github.com/techkrzysiek/BetterNVR (commit `beaa358`): recorders over port 37777 |
| DB | `RCooLeR/DahuaBridge`, no licence, read for facts only. https://github.com/RCooLeR/DahuaBridge (commit `8c406d8`): recorders over HTTP |
| ZM | ZoneMinder pull request 6764. https://github.com/ZoneMinder/zoneminder/pull/6764 |
| IMP | Result observed by the project's own client and reported by the implementation session. Not checked by the analysis session |
| CAP | Capture: device A (current NVR), device B (old DVR) |

HA and HB describe the HTTP form (`ptz.cgi`). It has the same operation names and
arguments as the JSON form. `[public]` HA, HB, IV, DR

## Facts

### Channel number

- **0-based in the JSON calls.** `[public]` DR, BN, HC, PD
- In the HTTP form the documents contradict themselves: HB says 0 to n−1; HA says
  1 to n in one place and uses 0 in its examples. `[public]` HA, HB Do not carry HTTP
  numbers over to the JSON calls.

### Does the channel have PTZ?

Use read-only calls only. Probing with a real command moves the camera.
`[public]` ZM

| Step | `method` | `object` | `params` | Reply | Tag |
|---|---|---|---|---|---|
| 1 | `ptz.factory.instance` | absent | `channel`: 0-based | `result`: object number | `[public]` DR, BN, HC, OH |
| 2 | `ptz.getCurrentProtocolCaps` | from step 1 | null | `params.caps`, below | `[public]` BN, DR |
| 3 | `ptz.destroy` | from step 1 | null | | `[public]` BN |

Show controls only if step 1 gives a number above 0, step 2 succeeds, the matching
member of `caps` is true, **and `ptz.getStatus` succeeds with a `params.status`
object**. If any step fails, hide PTZ. `[public]` BN, HC for the first three; the
last one was added after the device results below. `[capture]` IMP

| `caps` member | Controls | Tag |
|---|---|---|
| `Pan` | left, right | `[public]` HA, BN |
| `Tile` (spelled so, meaning tilt); BN also accepts `Tilt` | up, down | `[public]` HA, BN |
| `Pan` and tilt together | diagonals | `[public]` DB |
| `Zoom` | zoom | `[public]` HA, BN |
| `Focus`, `Iris` | focus, aperture | `[public]` HA |
| `Preset`, `Tour`, `Pattern`, `Aux` | presets and so on; not in HA, seen by DB. Missing does not prove that presets are unsupported | `[public]` DB |
| `PanSpeedMin`, `PanSpeedMax`, `TileSpeedMin`, `TileSpeedMax` | speed limits | `[public]` HA, HB |
| `PresetMin`, `PresetMax` | allowed preset numbers, e.g. 1 to 80 or 1 to 300 | `[public]` HA, HB, DB |
| `Interval` | 200 in the examples; not explained | `[public]` HA, HB |

- The old example in HB has the ranges but no `Pan`, `Tile` or `Zoom` member.
  `[public]` HB A device replying like that would lose its controls under the rule
  above. Neither owned device replies like that. Then offer a manual "show PTZ" setting
  instead of guessing.
- `caps` can describe the recorder's configured protocol instead of the camera, so
  a fixed camera may still report PTZ (inference). The vendor's phone app shows
  zoom on every PTZ camera, even without a zoom lens. `[public]` BN
- For a channel without PTZ, a recorder answered the HTTP form with an error.
  `[public]` DB For devices A and B see below.

Not usable as proof:

- `HasPtz` in `magicBox.getProductDefinition` is true on **both** devices. It
  belongs to the recorder, not to a channel. `[capture]`

#### Results on the devices

| | Device A | Device B |
|---|---|---|
| Steps 1 and 2 | answered for every channel | answered |
| `caps` | `Pan`, `Tile`, `Zoom` true only on the PTZ channel | true on all four channels |
| `ptz.getStatus` | succeeds only on the PTZ channel, with `AbsPosition`, `Postion`, `ZoomValue` and others; elsewhere error 268632065 | `result` null, or error 268632064 |
| Conclusion | `caps` and status agree | **`caps` cannot be trusted** |

`[capture]` IMP Whether device B has any PTZ camera at all is not recorded here, so a
false "no PTZ" there is possible; keep a manual "show PTZ" setting.

Extra hint on device A: `LogicDeviceManager.getVideoChannelsInfo` with
`params` `type` = `Input` answers `params.info.Input` with an object that has the
member `PTZ`, an array of numbers; it had one entry. `[capture]` The numbers are the channels whose camera has
PTZ, **counted from 0**: 1 stood for the second camera. `[capture]` IMP Device B's reply has no such member. `[capture]`

### The object number

- All clients that use the object form send the number from
  `ptz.factory.instance` in the top-level field `object`, as for `mediaFileFind`.
  `[public]` IV, DR, HC, OH, BN
- PD sends no object, only `channel` inside `params`. `[public]` PD, HX HC uses this
  as a fallback when the factory call fails. `[public]` HC
- Recommended, and accepted according to HC and OH: send **both**, `object` at the
  top level and `channel` in `params`. `[public]` HC, OH
- Keep one object per channel while the controls are visible, then destroy it.
- IV and DR add a top-level `seq` to `start` and `stop`. HC, PD and OH leave it out.
  `[public]` Leave it out.

### Move, zoom and focus

`ptz.start` begins the movement and `ptz.stop` ends it. `[public]` HA, IV, DR, OH

| `params` member | Value |
|---|---|
| `channel` | 0-based |
| `code` | text from the table |
| `arg1`, `arg2`, `arg3`, `arg4` | numbers; 0 if unused. PD and OH leave `arg4` out |

| `code` | Meaning | `arg1` | `arg2` | Tag |
|---|---|---|---|---|
| `Up`, `Down` | tilt | 0 | speed 1 to 8 | `[public]` HA, HB |
| `Left`, `Right` | pan | 0 | speed 1 to 8 | `[public]` HA, HB |
| `LeftUp`, `RightUp`, `LeftDown`, `RightDown` | diagonal | vertical speed 1 to 8 | horizontal speed 1 to 8 | `[public]` HA, HB |
| `ZoomTele` | zoom in | 0 | HA: 0; HB: "multiple"; PD sends 1 | `[public]` |
| `ZoomWide` | zoom out | 0 | same | `[public]` |
| `FocusNear`, `FocusFar` | focus nearer, farther | 0 | same | `[public]` |
| `IrisLarge`, `IrisSmall` | open, close the aperture | 0 | same | `[public]` |

`arg3` and `arg4` are 0 for all of these. `[public]` HA, HB

- **Speed position is disputed for the four straight directions.** The vendor
  documents and PD use `arg2`; HX shows the speed in `arg1`. OH's client sends the
  speed in both, for all directions. `[public]` See the next
  point for a way that works without knowing the answer.
- **Device A's camera moves** with `ptz.start` and `ptz.stop`, sent with `object` and
  `channel`. The client tries the speed in `arg2`, then in `arg1` and `arg2`, then in
  `arg1`, until `ptz.getStatus` shows a new position, and keeps every movement
  going for at least 300 ms. Which form worked is not known. `[capture]` IMP
- An earlier try with `arg2` only and no minimum time did not move the camera, without
  a noticed error. `[capture]` IMP The cause was either the argument or a movement that
  was too short. Keep the minimum time in any case.
- A camera already at the end of an axis shows no new position with any form, so an
  unchanged position there does not prove that a form is wrong (inference).
- Speed 4 is the default of PD and OH, and 5 of BN. `[public]` Although `caps` may
  give limits up to 255, the documented argument range is 1 to 8. `[public]` HA, HB
  DB limits the speed to the range in `caps`. `[public]` DB Use the smaller range.
- For zoom, focus and aperture use `arg2` = 1.
- **Stop:** same `code` as the start. DR, PD and HX repeat the start's arguments; OH
  sends zeros. `[public]` Repeat them.
- Hold to move: one `start` on press, one `stop` on release. PD and OH send
  `start` once and wait. `[public]` PD, OH BN repeats its command, though a different
  one (last section), every 150 ms. `[public]` BN
- Send the stop also when the pointer leaves the button, the window loses focus or
  the view closes. Whether a device stops by itself when the connection drops is
  unknown, so a lost stop may leave the camera moving to its limit.
- Do not queue moves: wait for the reply to `start` before the `stop`, and send no
  second `start` before it.
- `result` false can be harmless, for example at the end of an axis. `[public]` PD
- DR also lists `ptz.moveContinuously` with `ptz.stopMove`, and
  `ptz.focusContinuously` with `ptz.stopFocus`. `[public]` DR Not every firmware has
  them. `[public]` PD Not needed.

### Presets

List: `ptz.getPresets`, with the object and `params` null or `channel`. The reply
has `params.presets`, an array. `[public]` IV, DR, PD, OH

| Entry member | Meaning | Tag |
|---|---|---|
| `Index` | preset number, normally from 1 | `[public]` HA, IV, OH |
| `Name` | text | `[public]` HA, IV, OH |
| `Type` | optional; DR hides entries with 2, reason not given | `[public]` DR |
| `Position` | optional, numbers | `[public]` OH |

- `presets` can be null: treat it as empty. `[public]` PD Device A sends null.
  `[capture]` IMP
- Error 268632064 (service not found, see [dhip-rpc.md](dhip-rpc.md)) means that the camera has no presets.
  `[public]` OH
- HX names the call `ptz.getPresetList`. `[public]` HX No client uses it.

Go to a preset, two forms:

| `method` | `params` | Tag |
|---|---|---|
| `ptz.start` | `code` = `GotoPreset`, `arg1` 0, `arg2` = preset number, `arg3` 0 | `[public]` HA, HB, PD, HC |
| `ptz.gotoPreset` | `index` = preset number; DR adds `speed` | `[public]` DR, HX, OH |

Use the first; it is the documented one. Try the second if the first gives
`result` false or an error. No `stop` follows. OH, in contrast, puts the number in
`arg1` of the first form, but only as its fallback. `[public]` OH

Saving and deleting change the device: `SetPreset` and `ClearPreset` with the
number in `arg2` (`[public]` HA, PD), or `ptz.setPreset` with `index` and `name`
and `ptz.removePreset` with `index` (`[public]` DR, OH). Only the second form sets
a name. Not needed for v1.

### State

`ptz.getStatus` returns `params.status`, among others `MoveStatus` and `ZoomStatus`
(for example `Idle`), `PresetID` and a position. Its member names differ between
sources, even in spelling (`Postion`). `[public]` HA, IV Do not depend on it.
`ptz.isMoving` answers either in `params.moving` (DR) or in `result` itself (PD).
`[public]`

### Operations not to send

- `Reset` as a code restores the PTZ default settings. `[public]` HA
- `ptz.restartPtz` recalibrates; the camera may stay silent meanwhile. `[public]` HC, OH

Further documented codes: tours (`StartTour`, `StopTour`, `AddTour`, `DelTour`,
`ClearTour`), patterns, `AutoPanOn`, `AutoPanOff`, `AutoScanOn`, `AutoScanOff`,
`AuxOn`, `AuxOff`, on-screen menu keys, and absolute positioning (`PositionABS`).
`[public]` HA Tour arguments differ between HA and HB.

### Binary alternative

BN moves cameras without JSON, using one control frame of type 0x12 without data.
Its author names two NVR models as tested. `[public]` BN

| Header byte | Value |
|---|---|
| 0 | 0x12 |
| 8 | 0 = move, 1 = stop |
| 9 | channel, 0-based |
| 10 | action: 0 up, 1 down, 2 left, 3 right, 4 zoom in, 5 zoom out, 0x20 left up, 0x21 right up, 0x22 left down, 0x23 right down |
| 11 | straight: 0; diagonal: speed; 0 on stop |
| 12 | speed (BN: 5); 0 on stop |
| others | 0 |

`[public]` BN

BN repeats the move frame every 150 ms while the button is held, then sends one
stop. `[public]` BN It uses the JSON calls only to detect PTZ. It was not
needed on device A `[capture]` IMP and is only a fallback for a recorder whose camera
does not move with the JSON calls. Do not try other
values: BN warns that a wrong binary field once rebooted a recorder. `[public]` BN

## Open questions

- Position of the speed for straight moves: `arg2`, `arg1` or both. Device A moves,
  but the form that did it is not known.
- The shortest movement that a camera carries out.
- Whether an account needs a separate right for PTZ, and how its lack shows.
- The meaning of `arg2` for zoom and focus.
- What the camera does when the connection drops during a move.

### Tests that would close these

On device A's PTZ channel, with the user watching:

1. Note which speed form the client settles on, and the complete replies to `start`
   and `stop`.
2. `arg2` only, held for 1 s, at speed 2 and at speed 7. If it moves, and at
   different speeds, `arg2` is right and the earlier failure was the short movement.
3. If not, the same with both arguments, then with `arg1` only.
4. Zoom, focus and a preset, if not yet tried.
