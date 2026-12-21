# Media container

Status: implementable as a reader. From public sources, checked against 1036
frames of live and playback video in a capture from two owned recorders
(2026-12-21): device A with H.265, device B with H.264.
Written by analysis sessions only; see [CLEANROOM.md](../CLEANROOM.md).

Scope: frame container used for live streams and recorded files; video, audio and extension headers.

## Sources

| Id | Source | Licence |
|---|---|---|
| F1 | FFmpeg demuxer, `libavformat/dhav.c`, master as of 2026-12-21. https://github.com/FFmpeg/FFmpeg/blob/master/libavformat/dhav.c | LGPL 2.1 or later |
| F2 | Commit messages for that file. https://github.com/FFmpeg/FFmpeg/commits/master/libavformat/dhav.c | LGPL 2.1 or later |
| F3 | ffmpeg-devel thread "avformat/dhav: also support ZLAV packets", Oct 2020. https://lists.ffmpeg.org/pipermail/ffmpeg-devel/2020-October/271493.html | public mailing list |
| F4 | README of `blackforestpower/cabana-camiro`. https://github.com/blackforestpower/cabana-camiro | MIT |
| F5 | README of `Crust92/Imou-LAN-Exporter`. https://github.com/Crust92/Imou-LAN-Exporter | MIT |

F1 is the only detailed public description found. The facts below describe the
format, not FFmpeg's code; an implementation must be written from this text.

## Facts

### Stream structure

- A stream is a plain concatenation of self-delimiting frames. Each frame is a
  24-byte fixed header, 0 to 255 bytes of extension records, the payload, and
  an 8-byte trailer. `[public]` F1
- There is no file-level header or index that a demuxer needs. `[public]` F1
- A file may begin with the five ASCII bytes `DAHUA`; the first frame then
  starts at or after absolute offset 0x400. The content of that prefix is not
  described publicly. `[public]` F1
- Otherwise a file begins with a frame, i.e. ASCII `DHAV` followed by a type
  byte of 0xF0, 0xF1, 0xFC or 0xFD. `[public]` F1
- Between frames there may be padding of variable length (reported as 0xFF
  bytes); frames are not aligned. A demuxer must search forward byte by byte
  for the next `DHAV` magic and ignore what lies between. `[public]` F2
- The same frame format is used on live and playback network streams, not only
  in `.dav` files. `[public]` F5, `[capture]`
- On the network the stream is cut into transport blocks without regard to frame
  boundaries: one frame can span several blocks. See
  [dvrip-37777.md](dvrip-37777.md). `[capture]`
- H.264 and H.265 payloads start with the Annex B start code `00 00 00 01`, and
  key frames begin with the parameter sets. The payloads of all video frames in
  the capture, joined in order, decoded with FFmpeg on both devices.
  `[capture]`
- A live stream can start with frames that depend on an earlier key frame
  (two, on device A). Discard video until the first 0xFD frame. `[capture]`
- All multi-byte integers are little-endian. `[public]` F1

### Fixed frame header (24 bytes)

| Offset | Size | Field | Notes | Tag |
|---|---|---|---|---|
| 0 | 4 | Magic | ASCII `DHAV` | `[public]` F1 |
| 4 | 1 | Frame type | see next table | `[public]` F1 |
| 5 | 1 | Subtype | meaning unknown | `[public]` F1 |
| 6 | 1 | Channel | 0-based video channel of the device | `[public]` F1, `[capture]` |
| 7 | 1 | Frame sub-number | meaning unknown | `[public]` F1 |
| 8 | 4 | Frame sequence number | u32 | `[public]` F1 |
| 12 | 4 | Total frame length | u32; counts from the magic through the end of the trailer; values below 24 are invalid | `[public]` F1 |
| 16 | 4 | Packed date-time | u32 bitfield, see below | `[public]` F1 |
| 20 | 2 | Millisecond timestamp | u16, wraps | `[public]` F1 |
| 22 | 1 | Extension length | total bytes of extension records that follow | `[public]` F1 |
| 23 | 1 | Header checksum | sum of bytes 0 to 22, modulo 256; held for every frame checked | `[public]` F1, `[capture]` |

Payload length = total frame length − 8 − 24 − extension length. `[public]` F1

Frame type:

| Value | Meaning | Tag |
|---|---|---|
| 0xFD | Video key frame | `[public]` F1 |
| 0xFC | Video non-key frame | `[public]` F1 |
| 0xF0 | Audio | `[public]` F1 |
| 0xF1 | Auxiliary frame, not audio or video; skip it. Device A sends subtype 6 with a text watermark in this type | `[public]` F1, `[capture]` |

Packed date-time (bit 0 is the least significant bit):

| Bits | Field | Tag |
|---|---|---|
| 0–5 | second | `[public]` F1 |
| 6–11 | minute | `[public]` F1 |
| 12–16 | hour | `[public]` F1 |
| 17–21 | day of month, 1-based | `[public]` F1 |
| 22–25 | month, 1-based | `[public]` F1 |
| 26–31 | year minus 2000 | `[public]` F1 |

### Frame trailer (8 bytes)

| Offset | Size | Field | Tag |
|---|---|---|---|
| 0 | 4 | ASCII `dhav` (lower case) | `[public]` F1 |
| 4 | 4 | u32 length, equal to the frame's total length | `[public]` F1 |

The trailer lets a reader walk a file backwards: the frame that ends at a
trailer starts at trailer offset + 8 − length. This is how the last frame's
date, and so the file's duration, can be found. `[public]` F1

### Extension records

The extension area is a sequence of records. Each record starts with a one-byte
tag; its length is fixed by the tag and there is no length byte. Lengths below
include the tag byte; offsets are from the tag byte. `[public]` F1

Records with known meaning:

| Tag | Length | Layout | Meaning | Tag |
|---|---|---|---|---|
| 0x80 | 4 | +2 u8 width÷8, +3 u8 height÷8 | image size in 8-pixel units | `[public]` F1 |
| 0x81 | 4 | +2 u8 video codec id, +3 u8 frames per second | video codec and rate | `[public]` F1 |
| 0x82 | 8 | +4 u16 width, +6 u16 height | image size in pixels | `[public]` F1 |
| 0x83 | 4 | +1 u8 channel count, +2 u8 audio codec id, +3 u8 sample-rate index | audio format | `[public]` F1 |
| 0x8C | 8 | +2 u8 channel count, +3 u8 audio codec id, +4 u8 sample-rate index | audio format, long form | `[public]` F1 |
| 0x9B | 8 | layout unknown | sample aspect ratio | `[public]` F1 |

Bytes not listed in a layout have unknown meaning. If both 0x80 and 0x82 are
present, the later record wins. `[public]` F1

Records of known length but unknown meaning, to be skipped:

| Tags | Length | Tag |
|---|---|---|
| 0x88, 0x91, 0x92, 0x93, 0x95, 0x9A, 0xB3 | 8 | `[public]` F1 |
| 0x84, 0x85, 0x8B, 0x94, 0x96, 0xA0, 0xB2, 0xB4 | 4 | `[public]` F1 |

- An unknown tag has unknown length, so the rest of that frame's extension area
  cannot be parsed. The payload is still located correctly from the extension
  length in the fixed header. `[public]` F1
- Tag 0xB5 marks a frame whose payload is partly encrypted; the record carries
  a 16-byte initialisation vector. One source says the first 256 bytes of each
  media payload are encrypted. Record length and key handling are not
  established. A v1 client should detect the tag and report the stream as
  encrypted. `[public]` F4, F5
- Tag 0x95 is said to belong to an older encryption scheme. `[public]` F4

### Codec tables

Video codec id (record 0x81):

| Id | Codec | Tag |
|---|---|---|
| 0x01 | MPEG-4 Part 2 | `[public]` F1 |
| 0x02, 0x04, 0x08 | H.264 | `[public]` F1 |
| 0x03 | MJPEG | `[public]` F1 |
| 0x0C | H.265 | `[public]` F1 |

Audio codec id (records 0x83, 0x8C):

| Id | Codec | Tag |
|---|---|---|
| 0x07 | PCM signed 8-bit | `[public]` F1 |
| 0x0A, 0x16 | G.711 µ-law | `[public]` F1 |
| 0x0C, 0x10 | PCM signed 16-bit little-endian | `[public]` F1 |
| 0x0D | Microsoft ADPCM | `[public]` F1 |
| 0x0E | G.711 A-law | `[public]` F1 |
| 0x1A | AAC | `[public]` F1 |
| 0x1F | MPEG audio layer II | `[public]` F1 |
| 0x21 | MP3 | `[public]` F1 |

Sample-rate index:

| Index | Hz | Index | Hz | Tag |
|---|---|---|---|---|
| 0 | 8000 | 7 | 32000 | `[public]` F1 |
| 1 | 4000 | 8 | 44100 | `[public]` F1 |
| 2 | 8000 | 9 | 48000 | `[public]` F1 |
| 3 | 11025 | 10 | 96000 | `[public]` F1 |
| 4 | 16000 | 11 | 192000 | `[public]` F1 |
| 5 | 20000 | 12 | 64000 | `[public]` F1 |
| 6 | 22050 | 13 and above | treat as 8000 | `[public]` F1 |

### Timing

- The 16-bit millisecond field is a free-running counter, not milliseconds
  within the second: values above 60000 occur, and it steps by the frame
  interval (40 ms at 25 frames per second). `[capture]`
- The packed date is in the device's local time on device A. `[capture]`

- A workable presentation clock, as used by the public demuxer: when a frame's
  packed date differs from the previous frame's on the same stream, set the
  clock to that date in milliseconds; when it is the same, advance the clock by
  the difference of the 16-bit millisecond fields, allowing for wrap. If the
  difference is zero and a frame rate is known, advance by sequence-number
  difference × 1000 ÷ frame rate. `[public]` F1
- Video and audio parameters are carried in extension records, which need not
  be on every frame; a reader should keep the most recent values. `[public]` F1
- Duration of a file is the last frame's date minus the first frame's date,
  which has one-second resolution. `[public]` F1

### Variants

- Some recorders write the same layout with `ZLAV` / `zlav` in place of the two
  magics. `[public]` F3

## Open questions

- Meaning of subtype and sub-number. In the capture each media connection
  carried one channel only.
- Content of 0xF1 frames, and whether other frame types occur on live streams.
- Meaning of every skipped extension record; which, if any, is a payload
  checksum.
- Whether the packed date can ever be UTC. Device A wrote its local time.
- AAC payload framing (ADTS or raw): no audio frames were in the capture.
- Encrypted payloads (0xB5): record length, cipher, key source. The
  two owned devices did not use it in the capture.
- How DHAV frames are carried over RTSP.
