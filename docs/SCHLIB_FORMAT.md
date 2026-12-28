# SchLib Binary Format

This document describes the binary format of Altium Designer `.SchLib` (Schematic symbol library)
files as implemented by this crate. Every field below is verified against the byte-level
reverse-engineering campaign, the regenerated golden fixtures (`scripts/samples/symbols.SchLib`,
authored by real Altium 24) and the current reader/writer in `src/altium/schlib/`.

> **Note:** Cross-referenced against AltiumSharp, pyAltiumLib and Altium-authored sample libraries.
> See [References](#references) for links.

## Incomplete reads

`SchLib::read_warnings()` lists known omissions such as missing component
streams, truncated pins and unrecognised records. An unfamiliar record that
the reader retains verbatim under its owner does not count as an omission.
The reader reports up to 32 problems and indicates if it found more.

`read_schlib` returns the symbols it could read with `status: "partial"` and
`read_warnings`. Treat these results as inspection data. `validate_library`
reports each omission as an `incomplete_read` error. Edits that depend on the
existing library stop before backup or save. This includes appending,
copying and merging. JSON export also requires a complete read. An explicit
whole-file replacement with `append: false` creates a fresh library.

## File Structure

SchLib files are OLE Compound Documents (CFB format, OLE v3) containing:

```text
/
├── FileHeader              # Library metadata (C-string param block)
├── SectionKeys             # OPTIONAL: full name -> storage name, for names past the cap
├── Storage                 # Embedded image bytes (compressed-storage stream)
└── {ComponentName}/        # One storage per symbol
    ├── Data                # Symbol records stream
    ├── PinFrac             # OPTIONAL: fractional pin coordinates (compressed storage)
    ├── PinSymbolLineWidth  # OPTIONAL: per-pin symbol line widths (compressed storage)
    ├── PinWideText         # OPTIONAL: wide pin names, designators and descriptions
    └── PinFunctionData     # OPTIONAL: per-pin functions (Altium's Functions property)
```

The pin auxiliary streams are emitted only when at least one pin needs them (see
[Pin auxiliary streams](#pin-auxiliary-streams)); a symbol with on-grid, default-width,
ASCII-named pins has only its `Data` stream, byte-identical to Altium's own output. Any other
stream a symbol's storage holds is carried as read (`Symbol::extra_streams`, base64 in JSON) and
written back beside the ones this crate does read, so nothing Altium stored is dropped for being
unknown.

## Cross-Cutting Conventions

These rules apply to every text record and are referenced throughout the per-record tables
instead of being repeated:

- **Omit-when-default:** zero-valued numeric keys and false booleans are OMITTED from the record
  (Altium's `AddNonZero` / `AddBool` helpers). A missing key means its default — numeric `0`,
  boolean false. Boolean keys are written as `=T` only; `=F` is never written.
- **`IsNotAccesible`:** Altium's own single-'s' misspelling of "IsNotAccessible". Emitted as
  `IsNotAccesible=T` when set, omitted when false.
- **Colours are BGR:** 32-bit `0x00BBGGRR` (e.g. `128` = dark red, `8388608` = dark blue,
  `11599871` = light yellow, `16711680` = blue). An absent colour key reads back as 0 (black).
- **DXP units:** coordinates are integer DXP units where **10 units = 1 grid square** (1 DXP unit
  = 10 mil = 100,000 raw internal units). Sub-unit precision uses the `_Frac` companion keys (see
  [Fractional coordinates](#fractional-coordinates)).
- **Signed `_Frac`:** the fractional companion is signed, truncation is toward zero, and a zero
  integer part is omitted when the fraction is non-zero — golden-verified 2026-07-11 (details
  below).
- **`IndexInSheet`:** one shared sequential 0-based counter over all content records (see
  [IndexInSheet](#indexinsheet)).
- **`%UTF8%` keys:** any **non-ASCII** text value is written twice, as the UI writes it: a
  `%UTF8%<Key>` twin with the value's UTF-8 bytes, two empty segments, then the plain `<Key>` in
  the writing machine's ANSI code page — `?` for a character the page cannot hold, an escaped pipe
  (`¦`) as byte `0x8E`, and a literal `0x8E` doubled: `%UTF8%Text=<UTF-8>|||Text=<code page>`
  (`manual/i18n5.SchLib`, `manual/pipe.SchLib`). The gate is ASCII, not
  Windows-1252-representability: `Résistance` gets a twin too. AD24 reads the twin — a library
  this crate wrote, its plain keys all `?`, shows every text as written (`AltiumVerify.pas`) —
  so the twin is the value, and the reader takes it first. A script hands Altium its literals'
  UTF-8 bytes as characters of the authoring code page, so a scripted library's twin holds that
  widened text and its plain key the bytes themselves, escaped (the golden: Windows-1250); the
  reader folds the widened twin back to the real value. A field read from a file goes back as
  read while it holds the same value; a new or edited one takes the UI's form, in the server's
  code page. Applies to every text field: `LibReference`, `ComponentDescription`, `Text` on
  Label/Parameter/Designator/TextFrame, the FileHeader's `LibRef{N}`/`CompDescr{N}` and the
  `SectionKeys` entries.
- **`UniqueID`:** 8-character alphanumeric per-record id, emitted as the LAST key.
- **Encoding:** records are Windows-1252, with a leading `|`, no trailing `|`, and a trailing
  `0x00` (the record length includes the null).

## SectionKeys Stream

A symbol's storage is named after it: its name itself, real Unicode included
(`manual/i18n5.SchLib`), within the CFB 31-UTF-16-unit cap — AD24 finds the symbol's
`PinWideText` there, under that name, and shows a pin named outside the code page as `????`
without it. Past the cap the storage is the name's ANSI form cut at 31, every `?` as `_`: AD24
looks for a long Cyrillic name under 31 underscores (a `PcbLib` keeps the `?`s). A scripted
library's storages are named after its widened names, so the golden's long names are cut there.
`/ \ : ! *` become `_` too, the rule an AD21 `PcbLib` shows (issue #507), and a rewrite keeps an
existing storage name as it is.

This root stream maps a name to its storage for every symbol whose name reaches the cap — a
UI-authored `Generic Non-polarised Capacitor`, 31 units exactly, has an entry — or whose storage is
not its name, and is absent when there is none:

```text
[u32 len]["|KeyCount=N|%UTF8%LibRef0=…|||LibRef0=…|SectionKey0=…" + 0x00]
```

Values follow the `%UTF8%` twin convention above. The `FileHeader`'s `LibRef{N}` entries hold the
**full untruncated name** — the golden stores a 33-byte Khmer name there against a 31-unit
storage — so lookup for a long name goes `FileHeader` → `SectionKeys` → storage. A `PcbLib`'s
stream of the same name is a binary count-and-string-blocks layout, not this text record
(`PCBLIB_FORMAT.md` § SectionKeys Stream).

Altium's entries follow an order no rule reproduces: the golden's five sit at library positions
19, 25, 21, 24 and 20, neither name order nor library order. So a library read from a file gets
its stream back as read while its symbols still need the same entries, and one rebuilt in library
order once a name changes.

## PinWideText Stream

Each pin with non-ASCII text, or with a name or designator of 254 characters or more (a
description or swap id part of more than 254), has one compressed entry keyed by its
zero-based position. The payload is a little-endian 32-bit byte count followed by a UTF-16LE
parameter block. `NAME` holds the pin name, `DESIG` its designator, `DESCRIPTION` its
description and `SWAPIDPART` its swap id part (SCHLIB-FORMAT.md §8.6); the reader also takes
a description stored under `DESC`. The binary record then holds the first 254 characters.

## Other pin side streams

`PinPackageLength` (`PINPACKAGELENGTH`), `PinTextData` (the custom name and designator
position, font and colour, two binary blocks), `PinMiscData` (`PAIRSWAPID`) and
`PinVerticalMarginData` (`PINDESIGNATORVERTICALMARGIN`, `PINNAMEVERTICALMARGIN`) are decoded
per SCHLIB-FORMAT.md §8.4, §8.5, §8.8 and §8.9 into the pin's `package_length`, `name_text`,
`designator_text` and `pair_swap_id`. Every side stream is written from the pins in their
current order, so a pin inserted or deleted takes its entries with it. An entry the pin's fields
do not reproduce byte for byte, and every entry of an unknown `Pin…` stream in the same framing,
travels with the pin in `side_entries` and goes back as stored.
AD24 wrote both `DESIG` alone and `NAME` followed by `DESIG` in the
`WIDEDESIG` symbol in `scripts/samples/extended/symbols.SchLib`.

The UI can narrow a character to `?` in the binary record. The wide entry keeps
the whole string, as in `manual/i18n5.SchLib`. A script can instead put UTF-8
bytes in the binary record and widen them through the authoring machine's ANSI
code page. The reader recovers the original text and retains the page in
`Pin::name_code_page` for both the name and designator.

## FileHeader Stream

A single C-string parameter block:

```text
[block_len:4 LE]["|HEADER=...|Weight=636|..." + 0x00]    # length INCLUDES the null terminator
```

A library read from a file gets its header back as read — the font table every text record's
`FontID` indexes (an Altium library can carry a second font, `FontIdCount=2`), the sheet settings
and any key this crate does not model — with only `Weight` recomputed. Its component list, from
`CompCount` to the last `PartCount{i}`, goes back as read while the symbols still build it, and is
rebuilt in place once a symbol is added, removed, renamed or re-described. The library is read in
the list's order, each name by the `%UTF8%` twin convention (a UI-written list's plain keys are
`?` husks). A library built in memory gets these keys (matching the golden library; note the
mixed-case key spellings — the reader is case-insensitive):

| Key | Value | Notes |
|-----|-------|-------|
| `HEADER` | `Protel for Windows - Schematic Library Editor Binary File Version 5.0` | File type identifier |
| `Weight` | records + 1 | The number of records in all the symbols' `Data` streams, plus one: 636 for the golden's 635, as in every Altium-written library of the corpus |
| `MinorVersion` | 9 | Minor version number |
| `UniqueID` | 8-char alphanumeric | Library unique ID |
| `FontIdCount` | 1 | Number of fonts in the font table |
| `Size1` | 10 | Font 1 size |
| `FontName1` | Times New Roman | Font 1 name |
| `UseMBCS` | T | Multibyte character set |
| `IsBOC` | T | Binary OLE container flag |
| `SheetStyle` | 9 | Sheet style number |
| `BorderOn` | T | Border enabled |
| `SheetNumberSpaceSize` | 12 | |
| `AreaColor` | 16317695 | Background colour (BGR) |
| `SnapGridOn` / `SnapGridSize` | T / 10 | |
| `VisibleGridOn` / `VisibleGridSize` | T / 10 | |
| `CustomX`, `CustomY` | 18000 | Custom sheet dimensions |
| `UseCustomSheet` | T | |
| `ReferenceZonesOn` | T | |
| `Display_Unit` | 0 | |
| `CompCount` | N | Number of components |
| `LibRef{i}` | name | Component name, in full (0-indexed; a name past the storage cap is mapped by `SectionKeys`) |
| `CompDescr{i}` | text | Component description; omitted when empty, as Altium omits it |
| `PartCount{i}` | N+1 | Stored as **count + 1** |

> **Note:** every `PartCount` in the format (here and in RECORD=1) is stored as
> `actual_count + 1`. Read as `max(0, stored - 1)` — do NOT floor at 1: a single-part symbol
> stores `PartCount=1`, which must decode to internal 0 and re-emit as 1 (flooring corrupted the
> round-trip to `PartCount=2`).

## Data Stream Format

Each component's Data stream contains the symbol records:

```text
[length:3 LE][flags:1][data:length]
[length:3 LE][flags:1][data:length]
...
```

The 4-byte header is a single 32-bit little-endian size word: the low 24 bits are the payload
length and the high byte is a flag (`0x00` = text record, `0x01` = binary pin). For payloads under
16 MiB (always, in practice) this is byte-identical to a `[u16 length LE][u16 BE type]` reading,
which is why earlier notes described it that way. For text records the length INCLUDES the
trailing `0x00`.

There is **no end-of-stream marker** — records simply run until the stream is exhausted. A trailing
`0x0000` would be mis-read as a zero-length record (this was part of issue #68; the writer must not
emit one).

### Record Types (Header flag byte)

| Flag | Format | Description |
|------|--------|-------------|
| `0x00` | Text | Pipe-delimited key=value pairs (most records) |
| `0x01` | Binary | Binary pin record (more compact than text) |

## Text Records (Type 0)

Text records contain pipe-delimited key=value pairs:

```text
|RECORD=14|Location.X=-10|Location.Y=-4|Corner.X=10|Corner.Y=4|...
```

### Record IDs (RECORD= field)

Every record type this crate models:

| ID | Type | Description |
|----|------|-------------|
| 1 | Component | Symbol header (name, description, part count) |
| 2 | Pin | Pin in text form (rare — skipped on read; binary pins are used instead) |
| 3 | IeeeSymbol | IEEE symbol glyph (a dot, a clock, an active-low input, …) |
| 4 | Label | Text string — the only free text on a symbol |
| 5 | Bezier | Cubic Bezier curve (4 control points) |
| 6 | Polyline | Multiple connected line segments |
| 7 | Polygon | Filled polygon |
| 8 | Ellipse | Ellipse or circle |
| 9 | Pie | Filled circular sector |
| 10 | RoundRectangle | Rounded rectangle |
| 11 | EllipticalArc | Elliptical arc |
| 12 | Arc | Circular arc |
| 13 | Line | Single line segment |
| 14 | Rectangle | Rectangle shape |
| 28 | TextFrame | Bordered multi-line text box |
| 30 | Image | Embedded/linked picture (bytes in `/Storage`) |
| 34 | Designator | Component designator (R?, U?, etc.) — a parameter record variant |
| 41 | Parameter | Component parameter (Value, Part Number, etc.) |
| 44 | ImplementationList | Container for a component's implementations |
| 45 | Implementation | One implementation (footprint model link) |
| 46 | MapDefinerList | Container for the implementation's map definers |
| 47 | MapDefiner | Pin-to-pad mapping (carried verbatim under its 46) |
| 48 | ImplementationParameters | Per-implementation parameters |

Records 44/46/48 carry structural links only; this crate writes 44, 46 and 48 (46/48 as empty
`OwnerIndex`-bearing children of each RECORD=45). A record whose `OwnerIndex` names a pin, a 46 or
a 48 — a pin parameter (`Name=Order`), a RECORD=47, an implementation parameter such as Altium
365's hidden `Available Preview Images` — follows its owner in the stream, takes no
`IndexInSheet` slot, and is carried verbatim with it (a pin's `owned_records`, a footprint link's
`datafile_link_records` / `implementation_records`), written back after the owner with
`OwnerIndex` set to the owner's new stream-index. Record IDs that only
occur in schematic *documents* (Wire, Port, PowerObject, Note, ...) never occur in a `.SchLib` and
are out of scope.

## Binary Pin Records (Type 1)

Binary pin records have a variable-length structure: a fixed header, then Pascal short strings
(`[u8 len][bytes]`, Windows-1252) interleaved with fixed fields. Field order is strict. With `N` =
description length, the layout is:

| Offset | Size | Field | Notes |
|--------|------|-------|-------|
| 0-3 | 4 | Record type | Always 2 for pin (i32, LE) |
| 4 | 1 | Reserved | Always `0x00` |
| 5-6 | 2 | OwnerPartId | Signed i16, LE (-1 = all parts) |
| 7 | 1 | OwnerPartDisplayMode | Alternate-view index (0 in practice) |
| 8 | 1 | Symbol: InnerEdge | See [Pin Symbols](#pin-symbols) |
| 9 | 1 | Symbol: OuterEdge | |
| 10 | 1 | Symbol: Inside | |
| 11 | 1 | Symbol: Outside | |
| 12 | 1+N | Description | Pascal short string — NO interior reserved byte |
| 13+N | 1 | **FormalType** | `0x01` for a normal pin; AFTER Description, BEFORE Electrical |
| 14+N | 1 | Electrical type | See [Electrical Types](#electrical-types) |
| 15+N | 1 | Flags | See [Pin Flags](#pin-flags) |
| 16+N | 2 | Length | DXP units, signed i16 LE (integer part; fraction in `PinFrac`) |
| 18+N | 2 | Location.X | Signed i16, LE (integer part) |
| 20+N | 2 | Location.Y | Signed i16, LE (integer part) |
| 22+N | 4 | Colour | BGR, u32 LE |
| 26+N | 1+M | Name | Pascal short string, in the code page — a scripted name's UTF-8 bytes (§ PinWideText Stream) |
| after | 1+K | Designator | Pascal short string with the same encoding as the name |
| after | 1+P | SwapIdGroup | Pascal short string (empty by default) |
| after | 1+Q | PartAndSequence | Pascal short string; default `\|&\|` (= `{SwapIdPart}\|&\|{SwapIdSequence}` with both empty) |
| after | 1+R | DefaultValue | Pascal short string (e.g. `3.3V`); LAST field |

The record must contain every field through the designator. Legacy records can
omit whole trailing strings. A length byte promising more text than remains
makes the read incomplete. An empty `PartAndSequence` stays empty on write.

### Pin Flags

Flags byte at `15+N`:

| Bit | Flag | Description |
|-----|------|-------------|
| 0x01 | Rotated | Pin rotated 90° |
| 0x02 | Flipped | Pin flipped |
| 0x04 | Hidden | Pin hidden from view |
| 0x08 | DisplayNameVisible | Show pin name |
| 0x10 | DesignatorVisible | Show pin designator |
| 0x20 | IsNotAccessible | Not selectable |
| 0x40 | GraphicallyLocked | Pin is graphically locked |
| 0x80 | Reserved | — |

### Pin Symbols

Pin symbol decorations appear at four positions on the pin (bytes 8-11) to indicate electrical
characteristics. Each byte is Altium's `TIeeeSymbol` id, the enumeration an
[IEEE symbol record](#ieee-symbol-record3) uses, so the ids run with gaps. These are the
decorations Altium's pin dialog offers:

| ID | Symbol | Description |
|----|--------|-------------|
| 0 | None | No decoration |
| 1 | Dot | Inversion dot (bubble) |
| 2 | RightLeftSignalFlow | Right-to-left signal flow arrow |
| 3 | Clock | Clock input indicator |
| 4 | ActiveLowInput | Active low input bar |
| 5 | AnalogSignalIn | Analog signal input |
| 6 | NotLogicConnection | Not a logic connection |
| 8 | PostponedOutput | Postponed output |
| 9 | OpenCollector | Open collector output |
| 10 | HiZ | High impedance |
| 11 | HighCurrent | High current |
| 12 | Pulse | Pulse |
| 13 | Schmitt | Schmitt trigger input |
| 17 | ActiveLowOutput | Active low output bar |
| 22 | OpenCollectorPullUp | Open collector with pull-up |
| 23 | OpenEmitter | Open emitter output |
| 24 | OpenEmitterPullUp | Open emitter with pull-up |
| 25 | DigitalSignalIn | Digital signal input |
| 30 | ShiftLeft | Shift left |
| 32 | OpenOutput | Open circuit output |
| 33 | LeftRightSignalFlow | Left-to-right signal flow arrow |
| 34 | BidirectionalSignalFlow | Bidirectional signal flow |

A slot can hold any `TIeeeSymbol` glyph, and this crate names every id from 0 to 34 (`shift_right`,
`delay`, `group_line`, `group_binary`, `pi`, `greater_equal`, `less_equal`, `sigma`, `and`,
`invertor`, `or`, `xor`, `input_output` fill the gaps). An id past 34 is kept as stored and
appears in JSON as the bare number.

### Pin Constraints

| Field | Limit |
|-------|-------|
| Name / Designator / Description / PartAndSequence | cut to 254 characters (and 254 encoded bytes) in the record; the whole text goes to `PinWideText` |
| SwapIdGroup / DefaultValue | 254 **encoded** bytes max per string (no wide form) |
| Location.X, Location.Y, Length | ±21474 units with their `PinFrac` fractions (Altium's 32-bit 1/100 000 units, SCHLIB-FORMAT.md §14.2) |

### Pin Defaults

| Field | Default |
|-------|---------|
| `electrical_type` | Passive (ID 4) |
| `formal_type` | 1 |
| `show_name` / `show_designator` | true |
| `colour` | Black (0x000000) |
| `part_and_sequence` | `\|&\|` |
| `swap_id_group` / `default_value` | empty |

### Pin Orientation

Derived from the Rotated and Flipped flags:

| Rotated | Flipped | Orientation |
|---------|---------|-------------|
| false | false | Right (connection on left) |
| false | true | Left (connection on right) |
| true | false | Up (connection on bottom) |
| true | true | Down (connection on top) |

### Electrical Types

| ID | Type |
|----|------|
| 0 | Input |
| 1 | Bidirectional (InputOutput) |
| 2 | Output |
| 3 | OpenCollector |
| 4 | Passive |
| 5 | HiZ (Tri-state) |
| 6 | OpenEmitter |
| 7 | Power |

### Pin auxiliary streams

Four optional per-component OLE streams carry data the binary pin record cannot hold
(`PinWideText` is described above). All use the
[compressed-storage framing](#compressed-storage-framing) with each entry keyed by the **pin
ordinal** as an ASCII-decimal Pascal string:

- **`PinFrac`** — the fractional part of each off-grid pin's X / Y / length. Payload: 12 bytes =
  three little-endian `i32` (`frac_x`, `frac_y`, `frac_length`), each scaled by 100,000 like the
  text-record `_Frac` keys.
- **`PinSymbolLineWidth`** — a per-pin symbol line width. Payload: a Unicode parameter block
  `[u32 LE byte_len][UTF-16LE "|SYMBOL_LINEWIDTH=N"]`.
- **`PinFunctionData`** — a pin's functions, Altium's Functions property (the peripheral roles
  a microcontroller pin can take, from which a schematic picks one). Payload: a Unicode
  parameter block holding two lists, each in order — the **preselected** functions
  (`|PINSELECTEDFUNCTIONSCOUNT=n|PINSELECTEDFUNCTION1=…`, `Pin::selected_functions`), then the
  **defined** ones (`|PINDEFINEDFUNCTIONSCOUNT=n|PINDEFINEDFUNCTION1=…`, `Pin::functions`);
  a list that is empty is left out. A pin with neither has no entry, and the header's `Weight`
  counts the entries: in AD 26.11's libraries (discussion #597, the
  `manual/pin_functions_*.SchLib` fixtures), a symbol whose pins hold 4, 1 and no functions
  stores two entries, `0` and `1`, under `Weight=2`.

  A preselected function is active on every new placement of the symbol until a schematic picks
  others. A schematic's own choice is never written back to its library, and Altium's pin dialog
  offers no way to set one; a library made from a schematic (**Design → Make Schematic
  Library**) keeps what that schematic selected. An older library can hold a preselected function
  and no defined ones (`|PINSELECTEDFUNCTIONSCOUNT=1|PINSELECTEDFUNCTION1=PC13`, an STM32 symbol
  in the reference collection). Every pair of an entry is kept as read (`Pin::function_params`):
  the entry goes back as read while both lists are unchanged, and an edit rebuilds the two lists
  in this order and keeps any other pair. A function name cannot hold `|`, which ends the
  field.

A symbol whose pins are all on-grid, default-width, ASCII-named and without functions emits
**none** of them.

## Compressed-Storage Framing

Five stream families share one byte layout: `PinFrac`, `PinSymbolLineWidth`, `PinWideText`,
`PinFunctionData` and the root `/Storage` stream:

```text
[u32 LE header_len][header_len header bytes]         # C-string param block
then, per entry:
  [u32 LE size]        # low 24 bits = block size, high byte = 0x01 flag
  0xD0                 # storage-entry tag
  [u8 name_len][name]  # Pascal-string entry key (Windows-1252)
  [u32 LE comp_len][comp_len bytes]   # zlib-compressed payload
```

The header param block is `|HEADER=<name>` plus `|Weight=<count>` (Altium's mixed-case key) when
at least one entry follows. Altium compresses each payload with stock zlib at the default level
(6), and so does this crate — stock zlib reproduces every entry of the golden, its 52 `PinWideText`
entries and its image, where another deflate implementation gives other bytes — so an entry comes
back byte for byte.

### `/Storage` (embedded images)

The root `/Storage` stream carries the raw bytes of every embedded image (`RECORD=30` with
`EmbedImage=T`). Several images can share a compressed entry.

- **Header:** `|HEADER=Icon storage|Weight=<count>`. An **empty** library carries the bare
  `|HEADER=Icon storage` block with NO `Weight` key.
- **Entry names:** real AD24 names each entry with the image's **full file path** (the record's
  `FileName` value); AltiumSharp's own writer uses the zero-based index instead. This crate
  follows real AD24 on write.
- AD24 uses the full file name as the lookup key. In the extended golden,
  `APIC` and `ZPIC` use three images backed by just two bitmaps. The writer
  shares identical references. Positional streams with numeric keys or
  duplicate names retain the earlier ordering convention.
- **Payload:** the raw image file bytes (BMP/PNG/JPG), zlib-compressed (RFC 1950). An entry
  another writer compressed, which stock zlib would not reproduce, is kept as read
  (`Image::image_compressed`, base64 in JSON) while it still inflates to the image.

## Coordinate System

- Schematic units: **10 units = 1 grid square**
- Standard grid is 10 units
- Pins are typically 10-30 units long

### Fractional coordinates

Graphic-primitive coordinates may sit off the integer grid. Altium stores each
coordinate as an integer key plus an optional `<key>_Frac` companion holding the
fractional part scaled by 100,000, reconstructed as:

```text
value = <key> + <key>_Frac / 100000
```

This applies to every coordinate key — `Location.X`/`Y`, `Corner.X`/`Y`,
`Radius`, `SecondaryRadius`, `CornerXRadius`/`CornerYRadius`, `TextMargin` and
the polyline / polygon vertices `X{n}`/`Y{n}`. The `_Frac` field is **signed**:
AD24 truncates the integer part **toward zero** and lets the fraction carry the
coordinate's sign (range `-99999..=99999`, never opposite in sign to the integer
part). The FRACSHAPES golden fixture stores `-5.45` as `Location.X=-5` with
`Location.X_Frac=-45000` (`-5 + -45000/100000 = -5.45`). AD24 **omits every
zero coordinate key**, integer and `_Frac` alike: the golden arc centred at
`0.05` carries only `Location.X_Frac=5000` (no `Location.X`), the LINES golden
line `(0,0)→(10,0)` carries only `Corner.X=10`, and the POLYLINES golden
vertices omit their zero `X{n}`/`Y{n}` halves. The reader defaults every
absent coordinate key to `0`; integer-grid coordinates carry no `_Frac`. When the
fractional part rounds up to a whole unit it **carries** into the integer part
(e.g. `4.999995` → `Radius=5`, no `_Frac`) rather than being clamped.

> **Historical note:** versions of this crate before the signed-frac fix wrote
> the *floor* form instead — a non-negative `_Frac` with a floored integer part
> (`-5.45` → `Location.X=-6`, `Location.X_Frac=55000`). Both forms decode
> identically under `value = int + frac / 100000`, and the reader parses the
> fraction as a signed integer, so files written in either convention read
> back correctly. (The pre-fix reader parsed `_Frac` as *unsigned*, silently
> dropping the fractional part of every AD24-written negative off-grid
> coordinate.)

Binary pin records (Type 1) store integer coordinates only; their fractional
parts live in the separate `PinFrac` stream.

## Colour Format

Colours are stored as 32-bit BGR values:

```text
0x00BBGGRR
```

Common colours:

| Value | Colour | Usage |
|-------|-------|-------|
| `0x000080` (128) | Dark Red | Component outline |
| `0x800000` (8388608) | Dark Blue | Text, parameters |
| `0xB0FFFF` (11599871) | Light Yellow | Fill colour |
| `0xFF0000` (16711680) | Blue | Component body |
| `0x000000` (0) | Black | Pins; the read-back default for any absent colour key |

## IndexInSheet

All content records — every graphic shape, user Label/Parameter record **and** every binary pin —
share ONE sequential 0-based `IndexInSheet` counter in stream order (golden-confirmed against both
the regenerated fixture and real Altium-authored libraries):

- The token is **omitted at slot 0** and sits immediately after `IsNotAccesible` (before
  `OwnerPartId`), matching the golden token order `|RECORD=12|IsNotAccesible=T|IndexInSheet=1|…`.
- **Binary pins store no token** (the binary record has no such field) but still consume a
  counter slot: a real Altium symbol with parameters 0-2, two pins, then a rectangle stores
  `IndexInSheet=5` on the rectangle (slots 3 and 4 are the pins).
- The component header (RECORD=1) and the trailing system Designator (RECORD=34) / Comment
  (RECORD=41, `OwnerPartId=-1`) records carry the `IndexInSheet=-1` sentinel and do **not**
  consume a counter slot (the golden DISPMODE system Comment stores `IndexInSheet=-1` while the
  rectangles keep slots 0 and 1); RECORD=44/46/48 carry no token and RECORD=45 carries `-1`.
- The value is purely positional, so this crate derives it on write rather than storing it. That
  makes the counter only as good as the record order: Altium stores the content records in
  **authoring order**, interleaving the kinds (the golden's `LOCKFLAGS2` runs line, arc, ellipse,
  round-rect, polyline, polygon, pie, bezier, label), so a symbol read from a file is written back
  in the order it came in. See [Symbol Writing Order](#symbol-writing-order).

## Common Text Record Fields

Most text records include these standard fields (see
[Cross-Cutting Conventions](#cross-cutting-conventions) for the omission rules):

| Property | Type | Description |
|----------|------|-------------|
| `RECORD` | int | Record type ID (first key) |
| `IsNotAccesible` | bool | Not selectable; single-'s' spelling; emit only when `T` |
| `IndexInSheet` | int | Shared content counter (0 omitted; -1 on header/system records) |
| `OwnerPartId` | int | Part ownership (-1 = all parts, 1+ = specific part) |
| `OwnerPartDisplayMode` | int | Alternate display mode; omitted when 0 |
| `GraphicallyLocked` / `Disabled` / `Dimmed` | bool | Universal display/lock flags; emit only when `T` |
| `UniqueID` | string | 8-char alphanumeric identifier, last key |

The four universal display/lock flags (`GraphicallyLocked`, `Disabled`, `Dimmed`,
`OwnerPartDisplayMode`) are modelled on **all** shape records and sit **immediately after
`OwnerPartId`** (golden: `…|OwnerPartId=1|OwnerPartDisplayMode=1|Location.X=…` on the DISPMODE
rectangle, `…|OwnerPartId=1|GraphicallyLocked=T|…` on LOCKFLAGS), in the order
`OwnerPartDisplayMode`, `GraphicallyLocked`, `Disabled`, `Dimmed`.

## Component Header (RECORD=1)

The first record of each component's Data stream. Keys as written (in order):

| Property | Type | Description |
|----------|------|-------------|
| `LibReference` | string | Component name |
| `ComponentDescription` | string | Description; omitted when empty, as Altium omits it |
| `PartCount` | int | **Stored as count + 1** (see FileHeader note) |
| `DisplayModeCount` | int | Number of display modes (typically 1) |
| `IndexInSheet` | int | -1 for the component root |
| `OwnerPartId` | int | -1 for the component root |
| `CurrentPartId` | int | Currently displayed part (default 1) |
| `LibraryPath` | string | `*` sentinel — scripted headers carry it, UI-authored ones omit it |
| `SourceLibraryName` | string | `*` sentinel |
| `SheetPartFileName` | string | `*` sentinel — scripted headers carry it, UI-authored ones omit it |
| `TargetFileName` | string | `*` sentinel |
| `AllPinCount` | int | The number of distinct pin designators among the pins of display mode 0 (SCHLIB-FORMAT.md §6), but a **stale** count Altium does not maintain (a UI-drawn 32-pin MCU stores `1`, a one-pin header `2`); carried verbatim on a read-modify-write, computed by `schlib::all_pin_count` for a symbol built from scratch. Written after `PartIDLocked` |
| `AreaColor` | int | Fill colour (BGR, 11599871 = light yellow) |
| `Color` | int | Border colour (BGR, 128 = dark red) |
| `PartIDLocked` | bool | `T`/`F` |

> **Note:** Altium-authored headers also carry a component `UniqueID` and may carry
> `DesignItemId` / `ComponentKind`; none of these is a typed field, but every key the model
> does not name — those, or a UI-authored
> `COMPONENTKINDVERSION2=5` — rides along verbatim: the whole header is carried as read
> (`Symbol::header_params`, every segment in order) and replayed byte for byte unless the
> field behind a segment was edited, so the two `%UTF8%` layouts Altium uses both survive.
> A UI-typed Latin-1 description is stored as `%UTF8%ComponentDescription=<UTF-8 bytes>|||`
> `ComponentDescription=<Windows-1252 bytes>` (twin first, two empty segments, code-page
> plain key); a scripted one holds the value's UTF-8 bytes in the plain key and those bytes
> widened through the authoring code page in the twin.

A record the file stores without a `UniqueID` (Altium writes a pie and an IEEE symbol that way) is not given one:
a save is deterministic, so a version-controlled library shows no phantom diff. The library's
own `UniqueID` in the `FileHeader` is kept for its lifetime as well.

Every content record is carried the same way — `raw_params` on each record struct holds its
segments as read — and replayed verbatim where the field behind a segment is unchanged: the
UI omits `LineWidth=1` on a rectangle where a script writes it, stores a Latin-1 label as
`%UTF8%Text=<UTF-8>|||Text=<Windows-1252>`, and may carry keys this crate does not model,
all of which come back as stored; an edited field takes its canonical form, a cleared flag's
key is dropped, and the positional `IndexInSheet` is always recomputed.

The **system parameter** is Altium's own `Comment` record alone (with the Designator
record): stored after the designator with `IndexInSheet=-1` and no counter slot. A user
parameter is a content record with a counter slot in authoring order — the UI stores it
with `OwnerPartId=-1` too (a script sets `1`), and before the graphics, so `OwnerPartId`
does not mark a parameter as system.

## Primitive Records

All shape records carry the [common fields](#common-text-record-fields) in addition to the tables
below; every coordinate accepts a `_Frac` companion.

### Label (RECORD=4)

Altium's text string: the only free text a symbol carries (the `RECORD=3` this crate once
read as a "text annotation" is the [IEEE symbol](#ieee-symbol-record3) below).

| Property | Type | Description |
|----------|------|-------------|
| `Location.X` / `Location.Y` | coord | Anchor position |
| `Orientation` | int | 0-3 = 0°/90°/180°/270°; omit at 0 |
| `Justification` | int | Text alignment (see below); omit at 0 |
| `Color` | int | Text colour (BGR; omit at 0) |
| `FontId` | int | Font-table reference (default 1; always written) |
| `Text` / `%UTF8%Text` | string | Content |
| `IsHidden` | bool | Emit only when `T` |
| `IsMirrored` | bool | Emit only when `T` |

Keys in golden order: `Orientation` and `Justification` sit between the coordinates and
`Color`/`FontID` (the JUSTIFY golden stores `…|Location.X=-10|Justification=8|FontID=1|Text=TR|…`).

**Orientation values:** `orientation = (rotation_degrees / 90) % 4`.

**Justification values:**

| ID | Position | ID | Position | ID | Position |
|----|----------|----|----------|----|----------|
| 0 | Bottom Left | 3 | Middle Left | 6 | Top Left |
| 1 | Bottom Centre | 4 | Middle Centre | 7 | Top Centre |
| 2 | Bottom Right | 5 | Middle Right | 8 | Top Right |

### IEEE Symbol (RECORD=3)

One of Altium's standard logic and signal glyphs placed at a point with a scale, a
quarter-turn rotation and an optional mirror. Settled by the `IEEESYM` golden:
the record carries exactly these keys, in this order, and **no `UniqueID`** — Altium never
gives this record one, so none is written.

| Property | Type | Description |
|----------|------|-------------|
| `Symbol` | int | The glyph (`TIeeeSymbol`, table below); always written |
| `Location.X` / `Location.Y` | coord | Anchor position; omit at 0 |
| `ScaleFactor` | coord | Glyph size in schematic units (`10` for a 100 mil placement); always written |
| `Orientation` | int | 0-3 = 0°/90°/180°/270°; omit at 0 |
| `LineWidth` | int | Always written (`1` at the default) |
| `Mirror` | bool | Emit only when `T` (note: `Mirror`, not a label's `IsMirrored`) |
| `Color` | int | Line colour (BGR; omit at 0) |

Golden records: `|RECORD=3|IsNotAccesible=T|OwnerPartId=1|Symbol=1|Location.X=-10|ScaleFactor=10|LineWidth=1`
(a dot), `…|Symbol=3|ScaleFactor=10|Orientation=1|LineWidth=1|Mirror=T` (a mirrored, rotated
clock) and `…|OwnerPartId=1|GraphicallyLocked=T|Symbol=4|Location.X=10|ScaleFactor=20|LineWidth=1|Color=16711680`
(a locked, larger, coloured active-low input) — the display flags sit after `OwnerPartId` as
on every graphic.

**`TIeeeSymbol` values** (AD24): 0 none, 1 Dot, 2 Right-Left Signal Flow, 3 Clock,
4 Active Low Input, 5 Analog Signal In, 6 Not Logic Connection, 7 Shift Right, 8 Postponed
Output, 9 Open Collector, 10 Hi-Z, 11 High Current, 12 Pulse, 13 Schmitt, 14 Delay, 15 Group
Line, 16 Group Binary, 17 Active Low Output, 18 Pi, 19 Greater Equal, 20 Less Equal, 21 Sigma,
22 Open Collector Pull Up, 23 Open Emitter, 24 Open Emitter Pull Up, 25 Digital Signal In,
26 And, 27 Invertor, 28 Or, 29 Xor, 30 Shift Left, 31 Input Output, 32 Open Circuit Output,
33 Left-Right Signal Flow, 34 Bidirectional Signal Flow. The JSON `symbol` field carries the
id as stored, so a value this table does not name round-trips unchanged.

### Bezier (RECORD=5)

| Property | Type | Description |
|----------|------|-------------|
| `LocationCount` | int | Point count including the endpoints |
| `X{n}` / `Y{n}` | coord | Points numbered from 1. The first four define a cubic. Subsequent points are stored in `extra_points`. |
| `LineWidth` | int | Line width index |
| `Color` | int | Line colour (BGR; omit at 0) |
| `IsNotAccesible` | bool | Emit only when `T` |

`render_symbol` draws a further cubic for each complete group of three extra
points. Each segment starts at the previous endpoint. A trailing group of
one or two points stays in the library and contributes no extra segment.

### Long polylines and polygons

AD24 uses `IndexInSheet=-1` from 50 vertices onwards. Above 50 it writes
`LocationCount=50` and `EXTRALOCATIONCOUNT` for the remaining vertices.
Numbering continues with `EX51` and `EY51`, including signed `_Frac` values.
The following compatibility records carry `IgnoreOnLoad=T` and the same
`UniqueID`. Each repeats the preceding endpoint and adds up to 49 points.
They count towards the header weight. Only the main record advances the
content index. A mismatched copy makes the read incomplete.

### Polyline (RECORD=6)

| Property | Type | Description |
|----------|------|-------------|
| `IsNotAccesible` | bool | Emit only when `T` (the golden tags every polyline) |
| `LineWidth` | int | Line width index (always written) |
| `LineStyle` | int | 0=Solid, 1=Dashed, 2=Dotted; omit at 0 |
| `StartLineShape` / `EndLineShape` | int | Endpoint shapes (see below); omit at 0 |
| `LineShapeSize` | int | Size of endpoint shapes; omit at 0 |
| `Color` | int | Line colour (BGR; omit at 0) |
| `Transparent` | bool | Emit only when `T`, before `LocationCount` |
| `LocationCount` | int | Vertex count, at least 2; a count past the record's keys plus 16 is skipped on read, as only a vertex off the origin is sure to carry a key |
| `X{n}` / `Y{n}` | coord | Vertices, 1-indexed (zero halves omitted) |
| `LineStyleExt` | int | Style companion after the vertices, same value as `LineStyle`; omit at 0 |

**Line shapes:**

| ID | Shape |
|----|-------|
| 0 | None |
| 1 | Arrow |
| 2 | SolidArrow |
| 3 | Tail |
| 4 | SolidTail |
| 5 | Circle |
| 6 | Square |

### Polygon (RECORD=7)

| Property | Type | Description |
|----------|------|-------------|
| `IsNotAccesible` | bool | Emit only when `T` |
| `LineWidth` | int | Border width index |
| `Color` | int | Border colour (BGR; omit at 0) |
| `AreaColor` | int | Fill colour (BGR; omit at 0) |
| `LineStyle` | int | 0=Solid, 1=Dashed, 2=Dotted; omit at 0 |
| `IsSolid` | bool | Whether **filled**; emit only when `T` (absent = unfilled) |
| `Transparent` | bool | Emit only when `T`, before `LocationCount` (SHAPESTYLE golden) |
| `LocationCount` | int | Vertex count, at least 3; a count past the record's keys plus 16 is skipped on read, as only a vertex off the origin is sure to carry a key |
| `X{n}` / `Y{n}` | coord | Vertices, 1-indexed (zero halves omitted) |

> **Note:** `IsSolid` is the **fill** flag, not a border style.

### Ellipse (RECORD=8)

| Property | Type | Description |
|----------|------|-------------|
| `IsNotAccesible` | bool | Emit only when `T` (the golden tags every ellipse) |
| `Location.X` / `Location.Y` | coord | Centre |
| `Radius` | coord | X radius |
| `SecondaryRadius` (+ `_Frac`) | coord | Y radius. A missing integer or fractional part is zero. Circles store equal X and Y radii. |
| `LineWidth` | int | Border width index |
| `Color` / `AreaColor` | int | Border / fill colour (BGR; omit at 0) |
| `IsSolid` | bool | Filled; emit only when `T` |
| `Transparent` | bool | Emit only when `T` |

### Pie (RECORD=9)

A filled circular sector.

| Property | Type | Description |
|----------|------|-------------|
| `IsNotAccesible` | bool | Emit only when `T` |
| `Location.X` / `Location.Y` | coord | Centre |
| `Radius` | coord | Radius |
| `LineWidth` | int | Border width index (before the angles) |
| `StartAngle` / `EndAngle` | float | Degrees, 3-decimal form (`30.000`); `StartAngle` omitted at 0, `EndAngle` always written (defaults 0.0 / 360.0 on read) |
| `Color` / `AreaColor` | int | Border / fill colour (BGR; omit at 0) |
| `IsSolid` | bool | Filled; emit only when `T` |
| `Transparent` | bool | Emit only when `T` |

### RoundRectangle (RECORD=10)

| Property | Type | Description |
|----------|------|-------------|
| `Location.X` / `Location.Y` | coord | First corner |
| `Corner.X` / `Corner.Y` | coord | Second corner |
| `CornerXRadius` / `CornerYRadius` | coord | Corner radii |
| `LineWidth` | int | Border width index |
| `Color` / `AreaColor` | int | Border / fill colour (BGR; omit at 0) |
| `LineStyle` | int | 0=Solid, 1=Dashed, 2=Dotted; omit at 0 |
| `IsSolid` | bool | Filled; emit only when `T` |
| `Transparent` | bool | Emit only when `T` |

### EllipticalArc (RECORD=11)

| Property | Type | Description |
|----------|------|-------------|
| `Location.X` / `Location.Y` | coord | Centre |
| `Radius` (+ `Radius_Frac`) | coord | Primary radius |
| `SecondaryRadius` (+ `_Frac`) | coord | Missing halves are zero. AD24 reloads a missing pair as zero and stores both radii explicitly for a circular arc. |
| `LineWidth` | int | Line width (before the angles) |
| `StartAngle` / `EndAngle` | float | Degrees, 3-decimal form; `StartAngle` omitted at 0, `EndAngle` always written (defaults 0.0 / 360.0 = full ellipse on read) |
| `Color` / `AreaColor` | int | Line / fill colour (BGR; omit at 0) |

> **Note:** a fractional radius rounding up to a whole unit carries into the integer part rather
> than being clamped (see [Fractional coordinates](#fractional-coordinates)).

### Arc (RECORD=12)

| Property | Type | Description |
|----------|------|-------------|
| `IsNotAccesible` | bool | Emit only when `T` |
| `Location.X` / `Location.Y` | coord | Centre |
| `Radius` | coord | Arc radius |
| `LineWidth` | int | Line width (before the angles, per the ARCS golden) |
| `StartAngle` / `EndAngle` | float | Degrees, 3-decimal form (`EndAngle=360.000`); `StartAngle` omitted at 0, `EndAngle` written except on a read arc that omitted it (Altium leaves out an `EndAngle` of 0, read as the same point, 360) (defaults 0.0 / 360.0 = full circle on read) |
| `Color` / `AreaColor` | int | Line / fill colour (BGR; omit at 0) |

### Line (RECORD=13)

| Property | Type | Description |
|----------|------|-------------|
| `IsNotAccesible` | bool | Emit only when `T` |
| `Location.X` / `Location.Y` | coord | Start point |
| `Corner.X` / `Corner.Y` | coord | End point |
| `LineWidth` | int | Line width index |
| `LineStyle` | int | 0=Solid, 1=Dashed, 2=Dotted; omit at 0 |
| `Color` | int | Line colour (BGR; omit at 0) |
| `LineStyleExt` | int | Style companion, same value as `LineStyle`; omit at 0 (a golden dashed line carries BOTH `LineStyle=1` and `LineStyleExt=1`; the reader accepts either) |

### Rectangle (RECORD=14)

| Property | Type | Description |
|----------|------|-------------|
| `IsNotAccesible` | bool | Always `T` on write |
| `Location.X` / `Location.Y` | coord | First corner |
| `Corner.X` / `Corner.Y` | coord | Second corner |
| `LineWidth` | int | Border line width index |
| `Color` / `AreaColor` | int | Border / fill colour (BGR; omit at 0) |
| `LineStyleExt` | int | Border style — rectangles store the line style in `LineStyleExt`, NOT `LineStyle`; omit at 0 |
| `IsSolid` | bool | Filled; emit only when `T` |
| `Transparent` | bool | Emit only when `T` (the golden's unfilled rectangle carries neither `IsSolid` nor `Transparent`) |

### TextFrame (RECORD=28)

A bordered multi-line text box. All keys below are omit-when-default (note the defaults of 0 for
`LineWidth` and `FontID`, unlike other shapes).

| Property | Type | Description |
|----------|------|-------------|
| `IsNotAccesible` | bool | Emit only when `T` |
| `Location.X` / `Location.Y` | coord | First corner |
| `Corner.X` / `Corner.Y` | coord | Second corner |
| `LineWidth` | int | Border width; omit at 0 |
| `Color` | int | Border colour (BGR; omit at 0) |
| `LineStyle` | int | Border style; omit at 0 |
| `AreaColor` | int | Fill colour (BGR; **always written**, even 0) |
| `TextColor` | int | Text colour (BGR; omit at 0) |
| `FontID` | int | Font reference (**always written**) |
| `IsSolid` / `ShowBorder` | bool | Emit only when `T` |
| `Orientation` | int | 0-3; omit at 0 |
| `Alignment` | int | Text alignment; omit at 0 |
| `WordWrap` / `ClipToRect` | bool | Emit only when `T` |
| `Text` / `%UTF8%Text` | string | Multi-line content (always written) |
| `TextMargin` (+ `_Frac`) | coord | Margin, following the omit-every-zero-key coordinate rule (a default frame carries only `TextMargin_Frac=5`) |
| `Transparent` | bool | Emit only when `T`, after `TextMargin` |

### Image (RECORD=30)

The picture metadata; embedded bytes live in [`/Storage`](#storage-embedded-images).

| Property | Type | Description |
|----------|------|-------------|
| `IsNotAccesible` | bool | Emit only when `T` |
| `Location.X` / `Location.Y` | coord | Bounding-box corner 1 |
| `Corner.X` / `Corner.Y` | coord | Bounding-box corner 2 |
| `LineWidth` | int | Border width index |
| `Color` | int | Border colour (BGR; omit at 0) |
| `LineStyle` | int | Border style; omit at 0 |
| `AreaColor` | int | Fill colour (BGR; omit at 0) |
| `IsSolid` / `Transparent` / `ShowBorder` | bool | Emit only when `T` |
| `KeepAspect` | bool | Preserve aspect ratio; emit only when `T` |
| `EmbedImage` | bool | `T` = bytes embedded in `/Storage` (AD24 matches by file name) |
| `FileName` | string | Image file path (also used as the `/Storage` entry name); omit when empty |

### Designator (RECORD=34)

A parameter-record variant selected by `Name=Designator`. As written by this crate:

| Property | Value |
|----------|-------|
| `IndexInSheet` / `OwnerPartId` | -1 / -1 (system record; no counter slot) |
| `Location.X` / `Location.Y` | Designator position, modelled on the symbol (golden default -5 / 5; zero keys omitted) |
| `Color` | 8388608 (dark blue) |
| `FontID` | 1 |
| `Text` / `%UTF8%Text` | Designator text (e.g. `R?`); Altium writes no key for a designator left empty, and a read one goes back without it |
| `Name` | `Designator` |
| `ReadOnlyState` | 1 |
| `UniqueID` | 8-char id, preserved from read (generated only when absent) |

### Parameter (RECORD=41)

| Property | Type | Description |
|----------|------|-------------|
| `IndexInSheet` | int | Shared content counter for **user** parameters (`OwnerPartId >= 1`, 0 omitted); the `-1` sentinel for **system** parameters (`OwnerPartId=-1`, no counter slot). Directly after `RECORD` (parameters carry no `IsNotAccesible` token) |
| `OwnerPartId` | int | Part ownership (-1 = system Comment-class record) |
| `Location.X` / `Location.Y` | coord | Position; every zero key omitted, `_Frac` companions adjacent to their integer keys |
| `Orientation` | int | 0-3; omit at 0 |
| `Justification` | int | Text anchor 0-8 (same table as Label); omit at 0 (golden JUSTIFY carries `Justification=8`/`=4`) |
| `Color` | int | Text colour (BGR; omit at 0 — the golden's user parameters carry no key) |
| `FontID` | int | Font reference (always written) |
| `IsHidden` | bool | Emit only when `T` |
| `Text` / `%UTF8%Text` | string | Parameter value; omit when empty |
| `Name` | string | Parameter name (written whenever set; Altium stores a nameless text, a hidden `*` say, with no `Name` key, read under the empty name and written back without it) |
| `ReadOnlyState` | int | Omit at 0 (after `Name`, per real Altium output) |
| `ParamType` | int | 0=String, 1=Boolean, 2=Integer, 3=Float; omit at 0 |
| `ShowName` / `HideName` / `IsConfigurable` | bool | Emit only when `T` |
| `Description` | string | Omit when empty |

### Implementation chain (RECORD=44/45/46/47/48)

- **RECORD=44 (ImplementationList)** — always written, exactly `|RECORD=44`, even when the symbol
  has no footprint models.
- **RECORD=45 (Implementation)** — one per footprint model, owned by the RECORD=44 via
  `OwnerIndex` = the 44's 0-based stream-index:

  | Property | Type | Description |
  |----------|------|-------------|
  | `OwnerIndex` | int | Stream-index of the owning RECORD=44 |
  | `IndexInSheet` | int | -1 |
  | `Description` | string | Model description (with a `%UTF8%Description` twin when it leaves ASCII) |
  | `ModelName` | string | Footprint name |
  | `ModelType` | string | `PCBLIB` for a footprint; also `SIM` (simulation), `SI` (signal integrity) and `PCB3DLib` (3D model), kept as read (`model_type`) |
  | `DatafileCount` | int | Number of datafile links (a simulation model can list two, `ModelDatafileEntity1` / `ModelDatafileKind1` after the first); kept as read, 1 for a link built from scratch |
  | `ModelDatafile0` | string | Optional `.PcbLib` path — what lets Altium resolve the footprint directly |
  | `ModelDatafileEntity0` | string | Footprint entity (resolution key) |
  | `ModelDatafileKind0` | string | `PCBLib` for a footprint, `PCB3DLib` for a 3D model; kept as read |
  | `IsCurrent` | bool | `T` on the current model of its type (a symbol can have a current footprint and a current simulation model); omitted on every other (never `F`) |

  The record is carried and replayed like every content record (`raw_params`, see
  [Component Header Record](#component-header-record1)): some Altium-authored links also carry
  `IntegratedModel=T|DatabaseModel=T`, which this crate does not model, and omit `Description`
  while it is empty, all of which come back as stored. The flags are not what the UI writes:
  a link added in AD24 through Properties → Footprint → Add with the PCB library on "Any"
  carries neither and stores the dialog's status line (`Footprint not found`) as its
  `Description` (`manual/footprint_link.SchLib`). The one Altium-written link known to carry
  them (`manual/intlib_link.SchLib`) belongs to a symbol whose header names an integrated
  library as its source (`SourceLibraryName`), which points at a component taken from an
  IntLib as their route. A link **without a datafile** omits
  the whole datafile group — `DatafileCount`, `ModelDatafile0`, `ModelDatafileEntity0`,
  `ModelDatafileKind0` (the `IMPLCHAIN` golden's name-only links); this crate writes the group
  for a from-scratch link, which is what lets Altium resolve the footprint, and keeps a read
  link as it was unless a path is given.

- **RECORD=46 (MapDefinerList)** and **RECORD=48 (ImplementationParameters)** — written as empty
  children of each RECORD=45 (`|RECORD=46|OwnerIndex={45's index}` / `|RECORD=48|OwnerIndex=...`).
- **RECORD=47 (MapDefiner)** — pin-to-pad mapping (`DESINTF`, `DESIMPCOUNT`, `DESIMP{i}`,
  `ISTRIVIAL`), owned by a RECORD=46; carried verbatim and written back after it.

> **Note:** `DatafileCount=1` plus the `ModelDatafileEntity0` link is what lets Altium *resolve*
> the model to an actual footprint in a `PcbLib`; a name-only record with `DatafileCount=0` shows
> in the list but reports "model not found". AltiumSharp indexes the datafile keys 1-based
> (`MODELDATAFILEKIND1`); this crate writes 0-based — the `IMPLCHAIN` golden, authored by AD24,
> stores `ModelDatafile0` / `ModelDatafileEntity0` / `ModelDatafileKind0`.

## Default Values

Read-side defaults when properties are absent:

| Property | Default | Notes |
|----------|---------|-------|
| `FontId` | 1 | Except TextFrame (0) |
| `StartAngle` / `EndAngle` | 0.0 / 360.0 | Arc, EllipticalArc, Pie |
| `OwnerPartId` | 1 | Shapes default to 1; -1 = all parts |
| `OwnerPartDisplayMode` | 0 | |
| `IndexInSheet` | positional | Shared 0-based content counter; slot 0 omitted; `-1` on header/system records |
| `LineWidth` | 1 | Except TextFrame (0) |
| `Color` / `AreaColor` | 0 (black) | Absent colour keys read as 0 on every record (Altium omits zero colours) |
| `SecondaryRadius` | 0 | Ellipse (a zero Y radius is flat) |
| `SecondaryRadius` | 0 | EllipticalArc, verified by reloading `ARCZERO` in AD24 |
| `PartCount` | stored − 1 | No floor at 1 |
| Booleans | false | Only `=T` is ever written |

## Symbol Writing Order

A symbol read from a file is written back in **its own record order**, because that is the order
the shared `IndexInSheet` counter numbers and Altium interleaves the kinds freely.

A symbol with no record order of its own — one built in memory — is written kind by kind, in the
order below (the shared `IndexInSheet` counter runs across steps 2-17; the designator and system
parameters keep the `-1` sentinel and consume no slot):

1. Component header (RECORD=1)
2. Rectangles (RECORD=14) — before the pins so a solid body does not paint over pin names
3. Pins (binary records; each consumes an `IndexInSheet` slot)
4. Lines (RECORD=13)
5. Polylines (RECORD=6)
6. Polygons (RECORD=7)
7. Arcs (RECORD=12)
8. Pies (RECORD=9)
9. Images (RECORD=30)
10. Text frames (RECORD=28)
11. Bezier curves (RECORD=5)
12. Ellipses (RECORD=8)
13. Rounded rectangles (RECORD=10)
14. Elliptical arcs (RECORD=11)
15. Labels (RECORD=4)
16. IEEE symbols (RECORD=3)
17. User parameters (RECORD=41, `OwnerPartId >= 1`) — after the graphic content, matching the
    golden stream order (JUSTIFY stores labels at slots 0-3, user parameters at 4-5)
18. Designator (RECORD=34, when non-empty or read from the file)
19. System parameters (RECORD=41, `OwnerPartId = -1`) — after the designator, as the golden
    orders them
20. Implementation list (RECORD=44), then per footprint model: RECORD=45 + RECORD=46 + RECORD=48

Steps 18-20 keep their positions either way: the designator, the system parameters and the
implementation list follow the content records regardless of how those were ordered.

The stream ends with the last record's payload — there is **no** trailing end marker (see the Data
Stream Format section and issue #68).

## Multi-Part Symbols

Some symbols have multiple parts (e.g. quad op-amp):

- `PartCount` in the component header indicates total parts (stored as count + 1)
- Each primitive has an `OwnerPartId` field:
    - `-1` = belongs to all parts
    - `1+` = belongs to a specific part

## Notes

- **Pin text format (RECORD=2)**: rare; skipped on read (binary pins are authoritative)
- **Pin symbol decorations**: supported (22 symbol types at 4 positions)
- **Display modes**: count in `DisplayModeCount`; primitives carry `OwnerPartDisplayMode`
- **Font storage**: fonts defined in FileHeader (`FontName{N}`, `Size{N}`)
- **Unique IDs**: text records carry an 8-char alphanumeric `UniqueID` as their last key —
    except a pie and an IEEE symbol, which Altium writes without one (and are given none)
- Embedded images use `RECORD=30` metadata and zlib payloads in `/Storage`.

## References

- [AltiumSharp](https://github.com/issus/AltiumSharp) - C# library for Altium files (MIT)
- [pyAltiumLib](https://github.com/ChrisHoyer/pyAltiumLib) - Python library for reading Altium files
- [python-altium](https://github.com/vadmium/python-altium) - Altium format documentation
