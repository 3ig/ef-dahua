# Recording search and playback

Status: search and playback are specified and work on both devices, according to
tests by the implementation session (2026-12-21). Device A's part comes from one
capture of the vendor application; device B's from those tests and public clients.
End of file and pause come from public clients only. Event marks come from public
sources; the first results from both devices are in that section.
Written by analysis sessions only; see [CLEANROOM.md](../CLEANROOM.md).

Scope: finding recordings by time, opening playback and download streams, seek and speed.

The control session, frame types, text command format and media connections are
in [dvrip-37777.md](dvrip-37777.md); JSON messages in [dhip-rpc.md](dhip-rpc.md);
the media frames in [media-dhav.md](media-dhav.md).

## Sources

| Id | Source |
|---|---|
| HA | Dahua HTTP API specification, revision 2.12, 2017-03-15, sections 4.1.2 and 4.11.5 to 4.11.7. https://support.amcrest.com/hc/en-us/article_attachments/360012029291 |
| IV | `ItsNotGoodName/ipcmanview`, MIT. https://github.com/ItsNotGoodName/ipcmanview (`pkg/dahuarpc`): the same JSON calls over the device's web port |
| DR | `ItsNotGoodName/dahua-rpc`, permissive licence. https://github.com/ItsNotGoodName/dahua-rpc (`lib/rpc/MediaFileFind.ts`) |
| IL | `dailybarid/imou-linux`, MIT. https://github.com/dailybarid/imou-linux (`imou_sd.py`, `docs/PROTOCOL.md`): the same JSON calls over port 37777 on one Imou camera |
| OD | `Tijn0/OpenDahua`, MIT. https://github.com/Tijn0/OpenDahua: the same search over the HTTP API |
| SG | Dahua NetSDK Programming Guide V3.4.7 (2016), third-party copy, read only in part. https://pdfcoffee.com/dahua-camera-netsdk-programming-guide-pdf-free.html Describes the SDK's interface, not the network messages |
| BN | `techkrzysiek/BetterNVR`, GPL-3.0, read for facts only. https://github.com/techkrzysiek/BetterNVR (commit `beaa358`; `proto/Dvrip.kt`, `proto/DahuaClient.kt`, `player/PlaybackController.kt`): recordings over port 37777 with local times. Its author names two NVR models and one camera as tested |
| GS | `expertisesolutions/gst-dmsssrc`, LGPL 2 or later. https://github.com/expertisesolutions/gst-dmsssrc (`src/gstdmsssrc.c`, opening comment only): a sample search and playback exchange from 2018, with local times |
| IMP | Result reported by the project's implementation session from a test on an owned device. Not checked by the analysis session |
| HB | Dahua HTTP API for IPC, version 1.40, sections 10.1 and 12. https://wiki.dno-it.ru/wp-content/uploads/2023/06/dahua_http_api_for_ipcsd-v1.40.pdf |
| DB | `RCooLeR/DahuaBridge`, no licence, read for facts only. https://github.com/RCooLeR/DahuaBridge (commit `8c406d8`; `bridge/internal/dahua/nvr`): event search on recorders with JSON calls over the web port. Its tests use made-up replies |
| NC | `pulkitmundra/nvr-command-center`, MIT. https://github.com/pulkitmundra/nvr-command-center (commit `05e8581`; `src/nvr_api.rs`): recordings and events over HTTP. Its tests use made-up replies |
| HD | `dimitrijeremy/home-dashboard`, no licence, read for facts only. https://github.com/dimitrijeremy/home-dashboard (`DESIGN_DOCS.md`, section 12.5): search reply noted from a DHI-NVR4108HS |
| RD | `rroller/dahua`, MIT. https://github.com/rroller/dahua (`AGENTS.md`): notes from tests on several devices |
| CAP | Capture: device A (current NVR firmware), device B (old DVR firmware) |
| LIB | Message texts contained in the vendor application's network library, read as text without disassembly. They give the names and order of lines, not their meaning or whether a device accepts them |

## Facts

### Which time format a device accepts

- Device A's reply to `magicBox.getProductDefinition` (params `name`: null)
  contains an object `UnifiedUTC` with true/false members, among them
  `SupportRealUtc`, `SupportlUtcFind`, `SupportlUtcPlay` and
  `SupportlUtcDownLoad` (spelled with that extra `l`), all true. The vendor
  application then used the UTC fields below for search and playback. `[capture]`
- Device B answered the same call successfully, without a `UnifiedUTC` object.
  `[capture]`
- Two sets of names exist, one with UTC and one with device local time:

| Use | UTC form | Local form |
|---|---|---|
| JSON search condition and results | `StartTimeRealUTC`, `EndTimeRealUTC`, text `YYYY-MM-DDThh:mm:ssZ` `[capture]` | `StartTime`, `EndTime`, text `YYYY-MM-DD hh:mm:ss` `[public]` IV, IL, HA |
| Playback command | `StartTimeRealUTC`, `EndTimeRealUTC` `[capture]` | `StartTime`, `EndTime`, same number format `[public]` BN, GS; `[static]` LIB |

Rule: use the UTC form when `SupportlUtcFind` and `SupportlUtcPlay` are true, and
the local form otherwise. This is an inference, but it fits both devices: B, which
lacks the object, works with the local form. `[capture]` IMP

### Days with recordings

One binary request per channel and month, on the control connection. No JSON
call was used for it. `[capture]` (device A)

Request, frame type 0xA5, no data:

| Header byte | Value | Tag |
|---|---|---|
| 0 | 0xA5 | `[capture]` |
| 4 to 7 | 0 (data length) | `[capture]` |
| 8 | channel, 1-based | `[capture]` |
| 9 to 10 | year, u16 little-endian | `[capture]` |
| 11 | month, 1 to 12 | `[capture]` |
| 20 | 1, meaning unknown | `[capture]` |
| others | 0 | `[capture]` |

Reply, frame type 0xB6, 96 bytes of data:

- One byte per day, first byte = day 1; 1 means the day has recordings and 0 that
  it has none. The last byte set was the current day. `[capture]`
- Bytes 32 to 95 were zero; meaning unknown. `[capture]`
- The reply does not repeat the channel or month (header bytes 8 onward are
  zero), so send one request at a time and match by order. `[capture]`
- These are presumably days in device local time; not proven.
- BN sends the same request, and reports that some channels answer with an empty
  body. `[public]` BN It also works on device B. `[capture]` IMP

If the request goes unanswered or the body is empty, search the whole month with `mediaFileFind` and
derive the days from the results.

### Searching recordings

JSON messages on the control session. The finder's number is the `result` of the
first call. It goes in a top-level field `object` of every later request, beside
`id`, `method`, `params` and `session`. `[capture]` (device A)

| Step | `method` | `object` | `params` | Successful reply | Tag |
|---|---|---|---|---|---|
| 1 | `mediaFileFind.factory.create` | absent | null | `result`: finder number | `[capture]` |
| 2 | `mediaFileFind.findFile` | yes | `condition`: object, below | `result`: true | `[capture]` |
| 3 | `mediaFileFind.findNextFile` | yes | `count`: 32; `object` and `this`: the finder number again | `result`: true; `params.found`: number; `params.infos`: array | `[capture]` |
| 4 | `mediaFileFind.close` | yes | `this`: finder number | `result`: true | `[capture]` |
| 5 | `mediaFileFind.destroy` | yes | null | `result`: true | `[capture]` |

- **Always send the `params` member**, as null when there is nothing to pass.
  Device B does not reply without it. `[capture]` IMP
- Finder numbers exceeded 2^31; use at least u32. `[capture]`
- The repeated numbers inside `params` are probably redundant: public clients
  send only `count` in step 3 and nothing (BN: null) in step 4. `[public]` IV, DR, BN
- One finder was used per channel and per search. Steps 4 and 5, and step 1 of
  the next search, were sent without waiting for each other's replies.
  `[capture]`
- BN and GS use the same `object` form. `[public]` BN, GS
- IL instead puts the number in `params` as `token`, for one camera.
  `[public]` IL. Use the `object` form.
- `mediaFileFind.listMethod` on device A lists, besides these, `getCount`,
  `setQueryResultOptions`, `getCountVaried` and `getCountVariedByTask`.
  `[capture]` `getCount` (params null) returns `params.count`; `setQueryResultOptions`
  takes `options` with an `offset`. `[public]` DR

Condition:

| Field | Type | Value | Tag |
|---|---|---|---|
| `Channel` | number | 0-based | `[capture]` |
| start and end | text | names and format from the first section | `[capture]`, `[public]` IV |
| `Types` | array of text | `dav` for video. `jpg` and `mp4` also exist | `[capture]`; `[public]` HA |
| `Flags` | array of text | `*` for all. Values: `Timing`, `Manual`, `Marker`, `Event`, `Mosaic`, `Cutout` | `[capture]`; `[public]` HA |
| `VideoStream` | text, optional | `Main`, `Extra1` to `Extra3`; left out means all streams | `[capture]`; `[public]` HA |
| `Events` | array of text, optional | `AlarmLocal`, `VideoMotion`, `VideoLoss`, `VideoBlind`, ... | `[public]` HA |
| `Dirs`, `Order` | optional | storage directories; `Ascent` or `Descent` | `[public]` HA, IV |

`*` is not in the public descriptions. If an older device rejects it, leave
`Flags` out, as BN does (`[public]` BN), or list the values. The HTTP form of this call numbers channels from
1, the JSON form from 0. `[public]` HA, `[capture]`

Paging:

- A request for 32 returned `found` 32 and 32 entries; the next returned the
  remaining 6 or 7, and the application then stopped. So the end is
  `found` < `count`. `[capture]`
- When the total is an exact multiple of `count`, expect one more reply with
  `found` 0 and `infos` empty, null or missing. `[public]` HA, IV
- The documented maximum for `count` is 100. `[public]` HA. IV uses 64.
- A search without any result can fail already in step 2, with `result` false
  or an error. IV treats error code 285409284 as "no data"; OD and HA describe
  an error reply over HTTP. Treat it as an empty list. `[public]` IV, OD, HA

Result entry on device A:

| Field | Type | Meaning | Tag |
|---|---|---|---|
| `Channel` | number | 0-based | `[capture]` |
| `StartTimeRealUTC`, `EndTimeRealUTC` | text | limits of the whole file, even when the search range is shorter | `[capture]` |
| `Type` | text | `dav` | `[capture]` |
| `VideoStream` | text | `Main` or `Extra1` | `[capture]` |
| `Flags` | array | `Timing` for scheduled recording; the only value seen. See "Event marks" | `[capture]` |
| `Length` | number | file size in bytes | `[capture]`, `[public]` HA |
| `CutLength` | number | size of the part inside the search range (it matched the time share of the range); equals `Length` for whole files | `[capture]` |
| `Disk`, `Partition`, `Cluster` | number | storage position, used for playback below | `[capture]` |
| `FilePath` | text | path on the recorder; the file name contains the local start and end time | `[capture]` |
| `UTCOffset` | number | 7200 on the newest file (still being recorded), 0 on older files. Unreliable; do not use | `[capture]` |

- Results were ordered by stream (all `Main`, then `Extra1`), then by time.
  Sort them yourself. `[capture]` An `Order` in the condition may be ignored, and one
  recorder returned pages shorter than `count` although more files followed.
  `[public]` RD Reading on until an empty page is therefore the safer end test.
- Files were one hour long at most and split at full hours. Successive files may
  be one or a few seconds apart. `[capture]`
- With local time the entry has `StartTime` and `EndTime`, and may have
  `Duration` in seconds, `Events`, `Repeat`, `PicIndex`, `WorkDir`. `[public]` IV
- For a day view the application searched each channel once, from local midnight
  to 23:59:59 local, converted to UTC. `[capture]`

Before each playback the application ran a second search, for one channel with
`VideoStream` `Main`, from the chosen time to the end of the file containing it,
and took the storage position from that result. `[capture]` This step looks
unnecessary when the day list already has the entry (inference).

### Event marks

Three different things must be kept apart: why a **file** was recorded (`Flags`,
`Events`), detections of a person or vehicle (separate finder), and the device's
event log.

#### Results on the devices

Seen by the project's own client over three days of recordings. `[capture]` IMP

| | Device A | Device B |
|---|---|---|
| `Flags` | only `Timing` | only `Event` |
| `Events` | absent | `VideoMotion` |
| Detection finder | accepted, count 0 | error 268894210: not available |
| Event log, `VideoMotion` | no entries | accepted, but empty |

- Device B records on motion. Its files **are** the motion periods, so no other
  search is needed there: draw each file as motion.
- Device A gave no event times by any of the three ways. A count of 0 does not tell
  whether nothing was detected, detection is switched off, or the search form (local
  time, `SmdType` values) is wrong for this device. Check with a period in which
  the vendor application shows a person or vehicle.
- An empty log does not prove that nothing moved: device B recorded on motion and
  its log is empty all the same. The log is therefore no reliable source on either.

#### `Flags` and `Events` of a file

- `Flags` tells the kind of recording: `Timing` scheduled, `Event` triggered by an
  event, `Manual`, `Marker` marked by a user; also `Mosaic` and `Cutout`.
  `[public]` HA, HB
- `Events` tells which event triggered it: `VideoMotion`, `AlarmLocal`, `VideoLoss`,
  `VideoBlind` and names beginning with `Traffic`. `[public]` HA, HB
- Both are lists and can hold several values. One recorder returned `Timing`
  together with `UnMarked`, a value not in the documents. `[public]` HD So test
  whether a value is contained, and ignore unknown ones.
- Newer event names expected in `Events`: `SmartMotionHuman`,
  `SmartMotionVehicle`, `CrossLineDetection`, `CrossRegionDetection`. BN and NC look
  for them there. `[public]` BN, NC No reply from a real device with such a value was
  found, so this is only what those clients expect.
- BN classifies in this order, first match wins: an `Events` value beginning with
  `SmartMotion` or `Cross`, or containing `Detection` = smart; beginning with
  `Alarm` = alarm; `VideoMotion` in `Events`, or `Event` in `Flags` = motion;
  `Manual` in `Flags` = manual; anything else = continuous. `[public]` BN
- Device A: all 156 entries seen had `Flags` with only `Timing`, and no `Events`
  member. `[capture]` Device B: see the table above.
- File names contain a letter in square brackets after the times. It was `R` in all
  156 `Timing` entries. `[capture]` NC takes `M` for motion. `[public]` NC Use it only as a
  hint.

**An entry describes the whole file.** For a file recorded by event, its start and
end are the event's period, including pre- and post-recording (inference). A
scheduled file of an hour says nothing about events inside it, so use one of the
following searches.

Filtering: `Flags` with `Event`, or `Events` with `VideoMotion`, in the condition of
`findFile` limits the result to such files. `[public]` HA, HB, NC, DB The documents also
spell the members `Flag` and `Event` in places. `[public]` HB Whether a recorder that
records continuously then returns event periods or nothing is unknown.

#### Persons and vehicles: the detection finder

Calls on the control session. No object; the search is identified by a token.
`[public]` BN (port 37777), DB

| Step | `method` | `params` | Reply |
|---|---|---|---|
| 1 | `SmdDataFinder.startFind` | `Condition`: object, below | `params.Token`, `params.Count` (total) |
| 2 | `SmdDataFinder.doFind` | `Token`, `Offset` (entries already read), `Count` (at most 100) | `params.SmdInfo`: array |
| 3 | `SmdDataFinder.stopFind` | `Token` | |

`[public]` BN; steps 1 and 2 also DB

| `Condition` member | Value | Tag |
|---|---|---|
| `Channels` | array of 0-based channel numbers | `[public]` BN, DB |
| `StartTime`, `EndTime` | local time, `YYYY-MM-DD hh:mm:ss` | `[public]` BN, DB |
| `SmdType` | array: `smdTypeHuman`, `smdTypeVehicle`, `smdTypeHumanAndVehicle` (BN), `smdTypeAnimal` (DB) | `[public]` |
| `Order` | `ascOrder` or `descOrder` | `[public]` BN, DB |

| `SmdInfo` member | Meaning | Tag |
|---|---|---|
| `Channel` | 0-based | `[public]` DB |
| `StartTime`, `EndTime` | period of the detection, local time | `[public]` BN, DB |
| `Type` | one of the `SmdType` texts | `[public]` BN, DB |

- Increase `Offset` by the number of entries received, not by the number asked for:
  pages can be shorter. Stop at `Count` or at an empty page. `[public]` DB, BN
- `Token` 0 or `Count` 0 means no result. `[public]` DB
- An error text containing `Authority` means that the account lacks the right.
  `[public]` BN
- The end can be missing or not after the start; then assume a short duration. BN
  uses 1 s and DB 60 s. `[public]` BN, DB
- This gives the times inside scheduled recordings directly: show the periods on
  the timeline and start playback at `StartTime`.
- It only returns what was detected at the time, so smart motion detection must
  have been switched on for the channel (inference).
- Device A reports `SupportedSMD` true in `magicBox.getProductDefinition` and has
  smart motion settings. `[capture]` It also uses UTC names for its other searches;
  whether this finder has such a form is unknown. Try the local form first and
  compare a result with a known event.
- Device B reports neither `[capture]` and answers with error 268894210. `[capture]` IMP
  Hide the feature on that error.

#### Line crossing and region entry

DB searches these with `mediaFileFind`: in the condition, `Channel` as an array,
`StartTime`, `EndTime`, `Events` with the event name, and `DB`, an object with a
member `IVS` that has `Order` = `Descent`, `Events` (array) and `Rule` (text) with
the event name, and `ObjectType` = `Vehicle`, `Human`. Event names:
`CrossLineDetection`, `CrossRegionDetection`, `LeftDetection`, `MoveDetection`. It
then reads pages as usual. `[public]` DB A single source; low priority.

#### Plain motion: the event log

For motion without person or vehicle DB searches the event log of recorders. It gave
nothing on devices A and B, see the table above. `[public]` DB

| Step | `method` | `params` | Reply |
|---|---|---|---|
| 1 | `log.startFind` | `condition`: `Types`, `StartTime`, `EndTime` (local time), `Order` = `Descent`, `Translate` = true | `params.token`; 0 = nothing found |
| 2 | `log.getCount` | `token` | `params.count` |
| 3 | `log.doSeekFind` | `token`, `offset`, `count` | `params.found`, `params.items` |

- `Types` for motion: `Event.VideoMotion.Start` and `Event.VideoMotion.Stop`. DB
  also adds `Event.VideoMotion.Pulse`. `[public]` DB
- Entries have `Time` (local), optionally `UTCTime`, `Code` (for example
  `VideoMotion`), `Type`, `Detail`, and `Channel` or `Channels`. `[public]` DB
  Whether this channel number starts at 0 or 1 is unclear: DB accepts both for the
  first channel. `[public]` DB Check it on a channel other than the first.
- A log entry is a moment, not a period: pair each start with the next stop of the
  same channel (inference). DB does not pair; it shows a window around the entry.
  `[public]` DB
- The HTTP form is documented: `startFind` with times and `Type` = `Event`, `doFind`
  with `token` and at most 100 entries, `stopFind` with `token`. `[public]` HA Closing
  the JSON search with `log.stopFind` and `token` is an inference from it.
- The method prefix is `log` in DB; another list spells it `Log`. `[public]`
- Recorders log motion only if set to do so, and overwrite old entries, so the
  marks can be incomplete (inference).

Other ways:

- `FileFindHelper` with `startMotionFind` searches recordings for motion within
  picture regions; documented for HTTP only. `[public]` HA
- While connected, a client can collect live events (`eventManager.attach`). Device
  B sends `VideoMotion` with `Start` and `Stop`. `[capture]` This does not cover the past.
- HB describes a flag for alarm, motion and video loss inside the media frames, in an
  older packet format. `[public]` HB Nothing like it was seen in the captured frames.
  `[capture]`

#### Recommended

1. Colour files by `Flags` and `Events`. No further requests are needed.
2. Device with `SupportedSMD`: add person and vehicle periods from the finder.
3. Motion within scheduled files: no working way is known on device A. Offer the
   event log only if it returns entries.

### Starting playback

1. Open a media connection as in [dvrip-37777.md](dvrip-37777.md) (`AddObject`,
   new connection, `AckSubChannel`). `[capture]`
2. On the control connection send the text command `GetParameterNames` with
   parameter name `Dahua.Device.Network.PlayBack.General`. `[capture]`
3. Then `Dahua.Device.Network.PlayBack.CtlSpeed`, sent without waiting. `[capture]`
4. Both are answered `FaultCode:OK` on the control connection; media arrives on
   the media connection, about 0.1 s after the reply. `[capture]`

The application also sent a `PlayBack.Stop` just before `General`; it was
answered `FaultCode:Error`. Leave it out. `[capture]`

Lines of `General`, in this order:

| Line | Value sent to device A | Meaning | Tag |
|---|---|---|---|
| `TransactionID` | counter | repeated in the reply | `[capture]` |
| `Method` | `GetParameterNames` | | `[capture]` |
| `ParameterName` | `Dahua.Device.Network.PlayBack.General` | | `[capture]` |
| `channel` | **1-based** | unlike live view and JSON search | `[capture]` |
| `ConnectionID` | from `AddObject` | | `[capture]` |
| `StartTimeRealUTC` | `year&month&day&hour&minute&second` | wanted start; decimal, no zero padding, UTC | `[capture]` |
| `EndTimeRealUTC` | same format | end of the file in both cases seen | `[capture]` |
| `DriveNo` | 3 | from the search result: `Disk` | `[capture]`, see note |
| `ClusterNo` | equal to `Cluster` | from the search result | `[capture]` |
| `Hint` | 3 | from the search result: `Partition` | `[capture]`, see note |
| `Type` | 0 | unknown; probably 0 = all record types | `[capture]` |
| `IFrames` | 0 | probably 1 = key frames only | `[capture]` |
| `IsTime` | 1 | probably 1 = position given by time | `[capture]` |
| `OffLength` | 0 | unknown | `[capture]` |
| `Direction` | 0 | probably 0 = forward | `[capture]` |
| `RecordStream` | 0 | 0 went with a `Main` recording; other values unknown | `[capture]` |
| `cipher`, `salt` | present | see "Encryption lines" | `[capture]` |

- Note: `Disk` and `Partition` were both 3 in the capture. The sample in GS has
  different values, `Disk` 9 and `Partition` 1, and its command has `DriveNo:9`
  and `Hint:1`, which settles the pairing. BN does the same, and sends `Hint:1`
  when `Partition` is missing or 0. `[public]` GS, BN
- Which lines a device requires is unknown. Send all of them in this order,
  followed by the empty line. (With `cipher` and `salt` the application left the
  empty line out.)
- The local-time variant replaces the two time lines by `StartTime` and
  `EndTime`; every other line and the order are the same. `[public]` BN, `[static]` LIB

Lines of `CtlSpeed`: `TransactionID:0`, `Method`, `ParameterName`, `channel`
(1-based), `ConnectionID`, `speed:1`, `speedMode:0`, `position:0`, empty line.
`[capture]`

Lines of `Stop`: `TransactionID`, `Method`, `ParameterName`, `channel` (1-based),
`ConnectionID`, empty line. Answered `FaultCode:OK`. Then `DeleteObject`, as for
live view. `[capture]`

#### More than one file, and the end

- **A 0xBB frame with data length 0 marks the end of the requested range.**
  `[public]` BN It was not seen in the capture, where playback was always stopped
  early. Keep a timeout as a second criterion.
- One request covers one file: the range ends at the end of the file at the
  latest, and the next file gets a new request. `[capture]`, `[public]` BN, GS
  Whether a range may span files is unknown.
- BN waits until the previous playback is fully torn down before starting the
  next, because a late `Stop` could end the new one. `[public]` BN

### Changing position, pausing and speed

What the capture shows for a jump to another time: `Stop`, `DeleteObject`, a new
search, then `AddObject` with a **new** media connection and a new `General`. All
of it took about 0.7 s until the first media, over P2P. `[capture]` This is the
recommended way to seek. BN seeks in the same way. `[public]` BN

BN also pauses in this way: it stops playback, remembers the time of the last frame
shown, and resumes with a new request from that time. `[public]` BN This is the
recommended pause.

Reusing the media connection (`Stop`, then `General` with the same
`ConnectionID`) was not seen.

Other messages exist in the vendor library. All use `Method:GetParameterNames`,
`TransactionID:0`, the name prefix `Dahua.Device.Network.PlayBack.`, first the
lines `channel` and `ConnectionID`, and an empty line at the end. `[static]` LIB

| Name | Further lines, in order | Meaning | Tag |
|---|---|---|---|
| `Pause` | `Pause` | probably 1 pauses and 0 resumes | `[static]` LIB, meaning inferred |
| `Offset` | `OffsetType`, `Length`, `StreamMode` | seek within the running playback. Values unknown | `[static]` LIB |
| `CtlSpeed` | `speed`, `speedMode`, `position` | `speed` is a whole multiple of normal speed; the other two 0 | 1: `[capture]`; 2, 4, 8: `[capture]` IMP, `[public]` BN |

- At SDK level a seek is given in seconds from the start time of the playback
  request. Whether `Length` carries that number is unknown. `[public]` SG
- Both devices list the text `PlayBackSpeedControl:1:SpeedUp` in their capability
  reply (type 0xB4, header byte 8 = 26), as well as `SearchRecord:1:V3` and
  `DefaultQuery:1:DQuery`. `[capture]`

Speed:

- BN sends `CtlSpeed` right after `General` when the speed is above 1. It uses up
  to 8 and states that 4 was verified to give four times real time. `[public]` BN
- Speeds 2, 4 and 8 play well on **both** devices, confirmed by the user.
  `[capture]` IMP
- A different speed is set with a new playback request from the current time,
  not in the running one. `[public]` BN Whether `CtlSpeed` works in mid-stream is
  unknown.
- At speed 1 some recorders send slightly slower than real time (0.91 and 0.97
  reported), so the picture stalls. BN therefore asks for twice the playing speed
  and holds the surplus back. `[public]` BN The capture agrees: 11.4 s of video
  took 12.1 s (0.94). `[capture]`
- How fractions such as 1/2 are written is unknown. Slow motion can be done in the
  client by reading and showing the stream more slowly.

### Several channels, and saving

- Several channels play at the same time on both devices, confirmed by the user.
  `[capture]` IMP The highest possible number is unknown.
- Saving a recording from a playback stream at speed 4 works on both devices,
  confirmed by the user. `[capture]` IMP So the download command below is not needed.

### Media data

- Frames of type 0xBB. Header byte 1 is 0x11, bytes 4 to 7 the length, byte 8 is
  1 (probably the 1-based channel; only channel 1 was played), byte 9 is 0, or 1
  on the 32-byte pieces below. All other bytes are 0. `[capture]`
- Large DHAV frames are cut into 32736-byte pieces, each followed by a 32-byte
  piece; the remainder and small frames have their own lengths. The 32-byte
  pieces are ordinary data. Join the data of **all** 0xBB frames in order to get
  the DHAV stream; do not drop any. Checked over both playbacks: the result
  parsed and decoded without gaps. `[capture]`
- The first DHAV frame is a key frame (0xFD), so decoding can start at once.
  `[capture]`
- The keepalive 0xA1 also goes out on the media connection about every 10.5 s and
  is answered with 0xB1. `[capture]`
- **The device paces the data itself.** At speed 1, media arrived at playing
  speed: 11.4 s of video in 12.1 s and 2.9 s in 3.2 s, evenly spread, with no
  burst at the start. The client sent nothing on the media connection to control
  the flow. `[capture]`
- So buffer a little (about 0.5 to 1 s) before showing the first picture, and
  apply back-pressure simply by not reading. Behaviour under back-pressure was
  not tested.

### Time of a frame

- The packed date in the DHAV header ([media-dhav.md](media-dhav.md)) is **device
  local time**, in recordings as in live view: it differed from the UTC times of
  the request by exactly the recorder's offset. There is no UTC field in the
  frame header. `[capture]`
- The first frame was at the requested second or one second before it: playback
  starts at the key frame before the requested time. `[capture]`
- The 16-bit millisecond field runs freely, wraps at 65536 and is not aligned to
  the second. In one playback its alignment to the seconds moved by about half a
  second within 12 s. `[capture]`
- Method: take the packed date of the first frame as the anchor, add the running
  sum of millisecond differences (modulo 65536) for smooth timing, and re-anchor
  whenever the sum and the packed date differ by more than about 1 s (gap, new
  file, clock change).
- Convert to UTC without relying on time zone settings: subtract the requested UTC
  start from the first frame's local time and round to a quarter of an hour. That
  gives the offset for this playback, including daylight saving. If search results
  and requests are in local time (device B), show local time as it is.
- To get the offset before the first search, compare the device's current time
  with UTC. `configManager.getConfig` with name `Locales` gives only the daylight
  saving rule (`DSTEnable`, `DSTStart`, `DSTEnd`), not the zone. `[capture]`
- With local times, one hour is ambiguous when daylight saving ends.

### Encryption lines

The application added `cipher:RPAC-128` and `salt` to `General` on device A, and
the device first sent the `Inform` message described in
[dvrip-37777.md](dvrip-37777.md) on the media connection. The video was still
plain. `[capture]` In the message texts of the library the two lines are not part
of the playback command, which suggests that they are optional. `[static]` LIB
Device A plays without them. `[capture]` IMP

### Download (not needed for playback)

- `Dahua.Device.Network.PlayBack.download` takes the lines of `General` without
  `IFrames` and `Direction`. `[static]` LIB. Not seen in the capture.
- Over the web port: `GET /cgi-bin/RPC_Loadfile` followed by `FilePath`, or
  `loadfile.cgi` with channel and local times. `[public]` HA. Users report that
  some devices refuse it. `[public]` IL

### Older binary playback command

BN chooses by the protocol version, the high four bits of byte 3 of the last
login reply: above 5 it uses the text commands, otherwise the binary command
below. `[public]` BN In the capture this value was 7 on device A and 6 on device B.
`[capture]` By this rule device B takes text commands,
and it does play with them (`[capture]` IMP), so this section is only for still
older devices.

Media connection: open a new connection and send frame 0xF1 without data; the
reply is also of type 0xF1. `[public]` BN

| 0xF1 header byte | Value |
|---|---|
| 2 | high byte of the 1-based channel |
| 8 to 11 | session number from login, little-endian |
| 12 | 2 for playback (1 for live) |
| 13 | low byte of the 1-based channel |

Then, on the control connection, start with 0xC2 and stop with 0xC9, both without
data. No reply is described; media arrives as 0xBB on the new connection and ends
with an empty 0xBB. `[public]` BN

| 0xC2 header byte | Value |
|---|---|
| 2 | high byte of the 1-based channel |
| 8 | low byte of the 1-based channel |
| 9 to 10 | start year, little-endian |
| 11 to 15 | start month, day, hour, minute, second, one byte each, local time |
| 16 | `Disk`, low byte |
| 17 to 20 | `Cluster`, little-endian |
| 26 | `Disk`, high byte |
| 27 | 1 |
| 28 to 31 | end time, in the packed date format of [media-dhav.md](media-dhav.md) |

0xC9 has only the two channel bytes, at 2 and 8. Unlisted bytes are 0.
`[public]` BN

**Warning:** BN's author reports that an unverified field value in a binary packet
once rebooted a recorder. `[public]` BN Do not try values by guessing.

This command also needs `Disk` and `Cluster`. BN gets them from `mediaFileFind`,
even for devices in binary mode. `[public]` BN

### Device B

Search and playback work with the calls above, in the local-time form. All results
in this section marked IMP were obtained on 2026-12-21.

#### JSON requests

- **`params` must always be present**, null when there is nothing to pass. Without
  it device B sends no reply at all, not even an error. With null it answered
  `magicBox.getDeviceType`, `global.getCurrentTime` (reply member `time`) and
  `mediaFileFind.listMethod`, `factory.create`, `close` and `destroy`. Device A
  accepts both. `[capture]` IMP
- The vendor application sent 68 JSON requests to device B (10 of them encrypted
  `system.multiSec` wrappers), all with `params`, and every one was answered within
  0.8 s. `[capture]`
- An unknown method gets `result` false and error 268894210, not silence.
  `[capture]`

#### Search

- Condition: `Channel`, `StartTime` and `EndTime` in local time, `Types` `dav`; no
  `Flags`, no `VideoStream`. Paging with `count` 32 works. `[capture]` IMP
- Result entries have `Channel`, `Cluster`, `Disk`, `EndTime`, `Events`,
  `FilePath`, `Flags`, `Length`, `Partition`, `StartTime`, `Type` and `VideoStream`.
  Unlike device A there is no `CutLength` or `UTCOffset`. `[capture]` IMP
- Files are much shorter than on device A: 168 `Main` files for one channel in one
  day, so several pages per day are normal. `[capture]` IMP
- The month request 0xA5 works. `[capture]` IMP

#### Playback

- `General` in the local-time form with `DriveNo` = `Disk`, `ClusterNo` = `Cluster`
  and `Hint` = `Partition`, without `cipher` and `salt`, plays. Media comes in 0xBB
  frames and the first frame was at the requested second. `[capture]` IMP
- With those three values 0 the result is unreliable. In two tests over
  10-minute ranges, one got `FaultCode:OK` but no media within 8 s; the other
  played, but its first frame was 237 s after the requested start. `[capture]` IMP
  Presumably the device then starts at the next recording in the range, and the
  first test had none (inference). **Always pass the position from the search.**
- So `FaultCode:OK` does not mean that a recording was found. `[capture]` IMP
- Because files are short, chaining matters here: start the next file when the
  current one ends, and compare the first frame's time with the requested time to
  detect a jump.

#### Search without `mediaFileFind`

Not needed for either device. No public description of a binary recording search
was found. Names of internal components in the vendor library show two
implementations of the recording query, one labelled A5 and one V3 (`[static]`
LIB); the layout is unknown and must not be guessed.

## Open questions

- Binary recording search, for devices without `mediaFileFind` (none known here).
- What a device does with a storage position of 0; see "Device B".
- Whether devices A and B send the empty 0xBB frame at the end; whether a range may
  span files.
- `Pause`: whether devices accept it. `Offset`: meaning of its three values.
  `CtlSpeed`: fractions, and use in mid-stream.
- `RecordStream` value for `Extra1` recordings; `Type`, `IFrames`, `OffLength`,
  `Direction` other than the values seen.
- Bytes 32 to 95 of the month reply, and request byte 20.
- Audio in recordings: none was present in the capture.
- How many channels, and at which speed, a device plays at the same time.
- Event marks: whether device A's detection finder returns anything for a period
  with a known person or vehicle, and in local time or UTC; the channel base of the
  event log. Both can be tested with the read-only calls above.

### Capture that would close these

No longer needed for search or normal playback. Vendor application, capture
running, for **each** device; about 15 s between
steps, noting the clock time of each step:

1. Open Playback, select the device and one channel, choose main stream, pick a
   day with recordings, search.
2. Play from the middle of a file for 15 s.
3. Pause for 15 s (longer than one keepalive), then resume.
4. Click another place on the timeline inside the same hour, then in another hour.
5. Speed 1/2x.
6. Jump to about 20 s before a full hour and let it play past the hour (file
   change).
7. Jump to about 20 s before the end of the last recording, or before a gap, and
   let it run out; wait 20 s.
8. Stop. Switch to sub stream and play for 10 s.
9. Start a download of a short piece and let it finish.
10. Search with the type set to motion, then to person and to vehicle, on a day
    known to have such events.
