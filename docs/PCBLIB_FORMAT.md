# PcbLib Binary Format

This document describes the binary format of Altium Designer `.PcbLib` (PCB footprint library) files
as implemented by this crate. Every offset below is verified against the byte-level
reverse-engineering campaign (goldens + the pyaltiumlib oracle) and the current reader/writer in
`src/altium/pcblib/`; where a field exists on disk but is not surfaced by our model it is explicitly
marked *unmodelled* rather than omitted.

> **Note:** Cross-referenced against AltiumSharp, pyAltiumLib and Altium-authored sample libraries.
> See [References](#references) for links.

## Incomplete reads

When a footprint contains more records than its `Header` declares, the reader
shows the declared records. A truncated record also leaves only the preceding
records available for inspection. Check `status` and `read_warnings` before
using a result. A CSV summary, a single footprint or a rendered preview may
show only part of the library. `validate_library` reports `incomplete_read`.

The server refuses a JSON export, a comparison or an edit based on an
incomplete read. For example, appending an unrelated footprint cannot
silently discard a pad that lies beyond another footprint's declared count.

## File Structure

PcbLib files are OLE Compound Documents (CFB format, **OLE v3 with 512-byte sectors**) containing:

```text
/
├── FileHeader                          # Binary version string (53 bytes)
├── Library/
│   ├── Header                          # u32: record count (always 1)
│   ├── Data                            # Params block + component count + names
│   └── Models/
│       ├── Header                      # u32: embedded model count
│       ├── Data                        # Model parameter records
│       ├── 0                           # First embedded model (zlib-compressed STEP)
│       ├── 1                           # Second embedded model
│       └── ...
└── {ComponentName}/                    # One storage per footprint
    ├── Header                          # u32: exact primitive count
    ├── Parameters                      # Block-prefixed pipe-delimited params
    ├── Data                            # Name block + primitives (NO end marker)
    ├── WideStrings                     # Block-prefixed ENCODEDTEXT params
    └── UniqueIdPrimitiveInformation/
        ├── Header                      # u32: record count
        └── Data                        # Block-prefixed UID records
```

> **Note:** OLE version MUST be V3 (512-byte sectors). Altium Designer rejects V4 (4096-byte) files.
>
> Real Altium libraries also carry `FileVersionInfo`, `EmbeddedFonts`, `LayerKindMapping`,
> `PadViaLibrary`, `ComponentParamsTOC`, `Textures`, `ModelsNoEmbed`, `PrimitiveGuids`,
> `UniqueIdPrimitiveInformation` and — when a component name exceeds the 31-unit storage cap —
> a root `SectionKeys` stream mapping each real name to its plain-truncated storage name (see
> § SectionKeys Stream below; unlike a `SchLib`'s, it is binary). All of these are read and written back.
> A library read from disk gets its own `EmbeddedFonts` (the TrueType fonts its text uses),
> `LayerKindMapping` (the binary twin of its mechanical layer kinds), `PadViaLibrary` (its local
> pad and via templates), `Textures`, `ModelsNoEmbed` and `FileVersionInfo` back byte for byte,
> every stream of each storage included, and its `ComponentParamsTOC` — a per-footprint summary,
> `Name|Pad Count|Height|Description`, with Unicode twins appended — back as read while the
> footprints still match it; once one changes the table is rebuilt, in the library's code page. A
> library built in memory gets Altium's empty defaults. In the test fixtures and the two reference
> corpora, every stream of every Altium-authored library comes back exactly as read, compressed
> models included, but for the save's path, date and time in `Library/Data`.

## SectionKeys Stream

A footprint's storage name is its real name with `/ \ : ! *` each replaced by `_` (the first four
are CFB-forbidden; `*` Altium maps as well — an AD21 library stores `EC10*10.5` under `EC10_10.5`).
A name within the CFB 31-UTF-16-unit cap is stored as it is, Unicode included (`ᏣᎳᎩ_CR_0402`); a
longer one is **cut at 31 in its ANSI form** — the machine's code page with `?` for every unit the
page cannot hold — so `ᏣᎳᎩ_CR_LONG_NAME_ABCDEFGHIJKLMNOPQRS` lives under
`???_CR_LONG_NAME_ABCDEFGHIJKLMN`, and a surrogate pair, being `??`, is never split
(`manual/i18n4.PcbLib`). Altium finds a short footprint by re-deriving that storage name, so a
rewrite must keep an existing storage exactly as it is (issue #507); the writer keeps a carried
storage and derives a new one from the name Altium will read — the real name within the cap, else
the `PATTERN` text cut at 31 and mapped by this stream. This root
stream is present only when at least one name **reaches** the cap: it maps each such full `LibRef`
to its `SectionKey` (storage name) — an identity pair for a name of exactly 31 units — one
`WriteStringBlock` each, and lists nothing shorter, sanitised or not:

```text
[u32 count]
[u32 len][u8 str_len][LibRef]  [u32 len][u8 str_len][SectionKey]   (count times)
```

Strings are the ANSI forms Altium writes everywhere else in the file — the machine's code page, `?`
for a unit it cannot hold (`???_CR_LONG_NAME_ABCDEFGHIJKLMNOPQRS` → `???_CR_LONG_NAME_ABCDEFGHIJKLMN`
in `manual/i18n4.PcbLib`). The writer keeps the bytes it read while they still describe the name
and writes a new name the same way, in the server's ANSI code page (below), the same bytes as its
`PATTERN`; either way `str_len` caps a name at 255 bytes.
Altium-authored libraries in the reference corpus carry exactly this
layout with one entry per over-cap name, listed in alphabetical order of the name whatever the
library order (all six; their names are all upper case, so the writer sorts case-insensitively,
as Delphi's string lists do, with the bytes as tie-break); AltiumSharp reads the same. `Library/Data` lists the
**full** names, so lookup for a long name goes `Library/Data` → `SectionKeys` → storage. The
`SchLib` stream is a `|KeyCount=…|LibRef0=…|SectionKey0=…` text record instead
(`SCHLIB_FORMAT.md` § SectionKeys Stream); writing that layout into a `PcbLib` is what left Altium
unable to resolve the mapped footprints in issue #507.

## Encoding Primitives (Building Blocks)

All Altium streams use these common encoding patterns:

| Pattern | Format |
|---------|--------|
| `WriteBlock(data)` | `[block_len:4 LE][data]` |
| `WriteStringBlock(str)` | `[block_len:4][str_len:1][raw_string]` |
| `WriteCStringParameterBlock(str)` | `[block_len:4]["\|KEY=VAL\|..." + \x00]` (length includes the null) |
| Pascal short string | `[str_len:1][raw_string]` (max 255 bytes) |

**Critical rules:**

- Parameter strings start with a leading `|` pipe character (exceptions: the Region /
  ComponentBody nested param blocks and the `Models/Data` records, which have **no** leading pipe)
- Parameter blocks ALWAYS end with `\x00`, and the block length INCLUDES the null terminator
- There is NO trailing pipe after the last `KEY=VALUE`
- Strings are ANSI text in the library's code page (Windows-1252 on a Western machine; see
  the `Parameters` stream section on how it is detected), NOT UTF-8; Unicode text
  rides in separate twins (`UNICODE__PATTERN`, `WideStrings`, UTF-16 `IDENTIFIER` units)

## `FileHeader` Stream

The `FileHeader` is a **53-byte** binary record with **three** fields (matching AltiumSharp's
`PcbLibWriter.WriteFileHeader`). It is **NOT** pipe-delimited key=value pairs. Altium Designer
rejects the library if the version double or the `UniqueId` block are missing.

```text
[string_length:4 LE u32]  = 27
[string_length:1 byte]    = 27
[string_data:27 bytes]    = "PCB 6.0 Binary Library File"   # version-string block (32 bytes)
[version_double:8 LE f64] = 5.01                            # raw 8 bytes, NO length prefix
[uid_length:4 LE u32]     = 8
[uid_length:1 byte]       = 8
[uid_data:8 bytes]        = "XXXXXXXX"                      # 8-char UniqueId block (13 bytes)
```

Within each string block the 4-byte and 1-byte lengths are the SAME value (redundant).
**Total: 32 + 8 + 13 = 53 bytes.**

> **Note:** Component metadata (names, descriptions) is stored in `/Library/Data`, not in `FileHeader`.

On read, the text decides whether the file is read (`PCBLIB-FORMAT.md` §2.3, §11 item 1): a
compound file without a `FileHeader` stream, a header with the `.PcbDoc` text (`PCB 6.0 Binary
File`, on which Altium Designer loads no primitives) and a header without the library text are
refused with an error. The f64 and the token are not checked; shorter forms that hold the text
(40 and 32 bytes) are read.

## `/Library/Data` Stream

Contains library-level parameters and the component directory:

```text
[block_len:4]["|KIND=Protel_Advanced_PCB_Library|VERSION=3.00|..." + \x00]
[component_count:4 LE u32]
// For each component:
[block_len:4][str_len:1][component_name]   // WriteStringBlock
```

The parameter block uses the standard `WriteCStringParameterBlock` encoding. `VERSION=3.00`
requires the `V9_MASTERSTACK` + `V9_STACK_LAYER` layer-stack entries in the same block. The
names are ANSI forms: the machine's code page, `?` for a unit it cannot hold
(`manual/i18n4.PcbLib` lists `???_CR_0402` for `ᏣᎳᎩ_CR_0402` and `C8 D0 8E` for `ČĐŽ`).

Beyond those, the block is the library's whole board configuration: `LAYER_V8_{n}NAME`,
`…MECHKIND` and `…MECHENABLED` per mechanical layer, `V9_CACHE_LAYER{n}_*` and
`V9_STACK_LAYER{n}_*` for the stack, `LAYERSET{n}LAYERS` for the layer sets, plus the view
state. The names belong to the library designer (`Mechanical 15 = Assembly Top`).
When saving a library read from disk, the writer reuses the saved block, updates `FILENAME`,
`DATE` and `TIME`, and applies any explicit layer declarations described below. A library built
in memory has no block to replay and gets a template stack captured from a real
Altium-authored library; a synthesised one is rejected with "Catastrophic failure whilst
loading section Library".

**Mechanical layer names and kinds.** Each `V9_CACHE_LAYER{n}` entry whose `LAYERID` is
`0x0102_00NN` describes Mechanical NN: its `NAME`, `MECHENABLED` and, for a layer the stack
gives a role, `MECHKIND` (`3DBodyTop`, `AssemblyBottom`, `CourtyardTop`,
`ComponentCenterTop`, …). Libraries differ: the template stack this crate writes makes
Mechanical 2/3 the assembly, 4/5 the courtyard and 6/7 the 3D-body pairs — the fixed names
the reader reports primitives under — while `manual/layer_kinds.PcbLib` (#555) makes 4/3 the
3D-body pair, 6/7 component centre, 13/14 assembly and 15/16 courtyard. A name alone can
mislead: there Mechanical 2 is still called `Top Component Center` but is disabled and has
no kind. `read_pcblib` reports the enabled layers and any with a kind as
`mechanical_layers`, and the pairs as `pairs` on `get_layer_pairs`. The legacy
`LAYER{id}MECHKIND` / `LAYER_V8_{n}MECHKIND` keys and the binary
`/Library/LayerKindMapping/Data` stream also record Layer Types. The reader gets the top and
bottom layer numbers from `MECHPAIR{n}L1/L2` and their names from the V9 cache. Their kinds
come from `LayerKindMapping`, which governs when it and the `MECHKIND` keys disagree
(`PCBLIB-FORMAT.md` §9.2): a layer the mapping does not list has no kind. Only when the mapping
is empty does the reader take the kinds from the V9 `MECHKIND` keys, as Altium does. Mechanical
layers above 32 are not listed.

**Authoring a stack.** `write_pcblib`'s `mechanical_layers` / `layer_pairs` rewrite only
the entries they name — a layer's `NAME`, `MECHENABLED` and `MECHKIND`, the pair's
`MECHPAIR{n}L1/L2` records, and the `LayerKindMapping` entries the Layer Type resolves from
— leaving every other entry of the block as it was read. A layer's `NAME`, `MECHENABLED` and
`MECHKIND` are written in the V8 (`LAYER_V8_{k}…`, matched by `LAYERID`) and V6
(`LAYER{56+n}…`, Mechanical 1-16) tables too, where the block holds them, so the kinds of all
three families stay equal (`PCBLIB-FORMAT.md` §9.2). A library built in memory is written with a
`LayerKindMapping` equal to its `MECHKIND` keys, and a declaration merged into a library whose
mapping is empty starts from the kinds of its keys. A pair the declaration does not
replace keeps its `MECHPAIR` records, and a layer a primitive merely uses keeps its name and
enabled flag: only the two layers of a pair that was replaced lose their Layer Type, since
nothing backs it any more. Altium registers a pair only when its `MECHPAIR` records sit inside
the `&Mechanical Layers` set record, between `LAYERSET5FLIPBOARD` and the next `RECORD=Board`;
elsewhere the library loads with the layers as plain `Mechanical N`. The
`LayerKindMapping` entry matters as much: without it Altium falls back to the default names
and leaves the pair out of the layer-type groups. Its `LAYERID` is `56 + NN` for mechanical
1–16 and `0x0400_0000 + NN` above. Altium-authored files can have identical entries with
different signatures. An unchanged table keeps its original bytes, including the signature.
When a table changes, the writer keeps surviving entries in their original order, appends new
ones and computes a MurmurHash2-32 signature (seed `0xDEADBEEF`) over the packed entries.
`Component Terminal` is the one Layer Type
Altium shows without a `MECHKIND` token or a table entry — its layer name carries it.

## Per-Component Streams

### `/{component}/Header`

```text
[primitive_count:4 LE u32]
```

This is the **exact** primitive count. NOT count + 1.

### `/{component}/Parameters`

```text
[block_len:4]["|PATTERN=MyComponent|DESCRIPTION=My Desc" + \x00]
```

Standard `WriteCStringParameterBlock` encoding. Altium-authored libraries also carry `HEIGHT`,
`ITEMGUID` and `REVISIONGUID` here, a UI-authored footprint often an `AREA`, and one whose name or
description leaves ASCII carries the real text as comma-separated decimal UTF-16 code units in
`UNICODE__PATTERN` and `UNICODE__DESCRIPTION`, bracketed by a `UNICODE=EXISTS` at both ends of
the block (`manual/i18n4.PcbLib`, in Altium's order):

```text
|UNICODE=EXISTS|PATTERN=???_CR_0402|HEIGHT=0mil|DESCRIPTION=???_CR_0402|ITEMGUID=|REVISIONGUID=
|UNICODE__DESCRIPTION=5091,5043,5033,95,67,82,95,48,52,48,50
|UNICODE__PATTERN=5091,5043,5033,95,67,82,95,48,52,48,50|UNICODE=EXISTS
```

`PATTERN` and `DESCRIPTION` hold the ANSI form — the machine's code page (Windows-1250 `C8 D0 8E`
for `ČĐŽ`, GBK `A3 A8` for `（`), `?` for every UTF-16 unit the page cannot hold, so a surrogate
pair is `??` — and the twins hold the units themselves (`𠮷野` = `55362,57271,37326`). There is no
`%UTF8%` twin in a PcbLib; that convention is the SchLib's. The reader takes the name and
description from the twins when present (a script-authored fixture's twin holds the value widened
through the authoring code page, which is folded back) and from the plain keys otherwise; `HEIGHT`
becomes the footprint's height in mm, and every other key is carried verbatim, in order. The writer
emits the five keys from scratch, adds the twins and the `UNICODE=EXISTS` brackets for a name or
description outside ASCII, and replays a carried block byte for byte, rebuilding only a `PATTERN`,
`DESCRIPTION` or twin that no longer describes the footprint. `manual/i18n4.PcbLib`,
`identifier.PcbLib` and `pipe.PcbLib` round-trip byte-identically (`golden_fidelity`).

The ANSI bytes matter as much as the twins: **Altium Designer 21 displays a footprint's name from
the ANSI-visible fields** — the Data stream's name block, `PATTERN` and the `Library/Data` entry —
decoded through the machine's code page, and never reads `UNICODE__PATTERN` (#516: with GBK bytes
there AD21 shows `CANARY*X/（0402）×`; with `?` husks and a correct twin it shows the husks). A
rebuilt name or description is therefore written in the **server's ANSI code page** — the system's
on Windows, read from the registry, since the server runs beside the Altium that opens the file;
Windows-1252 elsewhere; `ansi_code_page` in the config or `--ansi-code-page` overrides it — with `?`
for every UTF-16 unit the page cannot hold, exactly as Altium writes it. A name past the 31-unit cap
is stored under those bytes cut at 31 and read back through the code page, which `SectionKeys` maps.

The same code page covers every other piece of ANSI-only text in the library — pad designators,
region and body names, text without a `WideStrings` entry, a name with no twin — and nothing in the
file names it. The reader therefore **detects the library's code page** from its footprints: each
one whose real name, from its `UNICODE__PATTERN` twin or its storage name, stands beside its
`PATTERN` bytes is evidence, and the code page is the first candidate, the server's own ahead of
the rest, under which every such pair agrees (`?` husks and ASCII prove nothing). All ANSI text is
then read through it, and a rewrite writes through it again. A byte string the page does not define
is read as Windows-1252 instead, whose byte-per-character mapping always writes back what it read,
so a rewrite stays byte-identical either way. A library without such evidence uses the server's code
page, and one built in memory takes the page its footprints' carried `PATTERN` bytes agree on, so
footprints replayed into a new library keep their bytes. A carried `PATTERN` or `DESCRIPTION` is
re-emitted only when it is what the library's page writes for the text its twin holds; a footprint
copied from a library of another code page is written in the target's.

### `/{component}/WideStrings`

```text
[block_len:4]["|ENCODEDTEXT0=72,101,108,108,111|..." + \x00]
```

One `|ENCODEDTEXT{n}=` entry per text primitive with real (non-special, non-empty) content, in
primitive order — a leading pipe per entry, NO trailing pipe. The value is the text as
comma-separated **UTF-16 code units** in decimal (`10µF` → `49,48,181,70`, `Ω` → `937`), which is
how the stream carries text the ANSI `Data` block cannot; a text with an entry here is
read from it in preference to the `Data` block.

When empty (no text content): `[block_len:4][\x00]` (`block_len` = 1 — just the null terminator,
no pipe).

### `/{component}/UniqueIdPrimitiveInformation`

**Header:** `[record_count:4 LE u32]`

**Data:** Block-prefixed records, one per **pad** that carries a unique id (`PCBLIB-FORMAT.md`
§7.5.1: only pads have an entry, and a footprint without pads has no such storage):

```text
[block_len:4]["|PRIMITIVEINDEX=0|PRIMITIVEOBJECTID=Pad|UNIQUEID=ABCD1234" + \x00]
```

| Field | Description |
|-------|-------------|
| `PRIMITIVEINDEX` | Single **global 0-based ordinal** over ALL primitives, in Data-stream order |
| `PRIMITIVEOBJECTID` | Primitive type name; `Pad` in every record Altium writes. The reader accepts other names; the writer writes pads only, so a `unique_id` given to any other primitive is not stored |
| `UNIQUEID` | 8-character alphanumeric identifier, **often empty** |

> **Note:** `PRIMITIVEINDEX` is NOT a per-type index. Every primitive consumes an ordinal in the
> order the Data stream stores them, whether or not it has a record here, so the ordinals of the
> records present have gaps: `LOCKFLAGS_PCB` in the golden runs 0–5, 7, 8, because ordinal 6 is a
> track. On read the entry's `PRIMITIVEOBJECTID` must match the primitive found at that ordinal;
> a mismatch (e.g. a foreign file with a different index base) is skipped rather than
> mis-attached.
>
> An **empty `UNIQUEID` is normal** — every record in the golden has one. The record marks the
> primitive as tracked; the value is filled in by a board, not a library. Treating an empty value
> as "no record" discards the stream.

### `/{component}/PrimitiveGuids`

**Header:** `[record_count:4 LE u32]`

**Data:** `record_count` fixed-width 24-byte records, no framing of their own:

```text
[object_kind:4 LE u32][ordinal:4 LE u32][guid:16 bytes]
```

`object_kind` is Altium's object id — 1 arc, 2 pad, 3 via, 4 track, 5 text, 6 fill, 85 the
footprint record itself, 89 region, 90 component body. The GUID's first three fields are
little-endian (the Windows `GUID` struct layout).

`ordinal` is the **same global ordinal** `UniqueIdPrimitiveInformation` calls `PRIMITIVEINDEX`,
not a per-kind index: across the 22 golden footprints the ordinals are a permutation of `0..n-1`
once the kind-85 record (always ordinal 0) is set aside, and `PRIMPROPS` has its regions at 0, 4,
5 and 6 with a pad at 1 and texts at 2 and 3. Both streams are therefore meaningless unless the
Data stream keeps the primitive order the file was written with.

A library whose pads use the current 202-byte main block (era A6, `PCBLIB-FORMAT.md` §1.4) has
both streams for every footprint. When such a library is written, a footprint built in memory with
no identity at all gets a fresh GUID for itself and each primitive and a fresh 8-character unique
id (`A-Z`, `0-9`) for each pad; the values are kept in the footprint, so saving the library again
writes the same ones. Footprints read from a file, and every footprint of a library on the older
194-byte block, keep what they have.

Altium stores the records in an order of its own, not ordinal order. A footprint read from a file
gets its stream back as read while it holds exactly the records the primitives carry; once one
is added, removed or given a new identity, the stream is written in primitive order, the
footprint's own record first.

### Other per-component streams

Altium keeps more beside a footprint's `Data` than this crate models. In an Altium 365-exported
library: `PrimitiveParameters` (the footprint's own parameters — `PRIMITIVEID=NoObject#0`,
then `|NAME=Pin Count|VALUE=…`, `Pitch`, `Mount`, `Thermal Pad`), an
`ExtendedPrimitiveInformation` storage with `Header` and `Data` (per-primitive extras such as a
region's `PASTEMASKEXPANSION_MANUAL`, keyed by `PRIMITIVEINDEX`), `CornerRadiusChamfer`,
`CustomMaskShapes` and `SharedUnion`. Note that the `ExtendedPrimitiveInformation` storage holds
a `Data` stream of its own: only storages of the root are footprints. These streams are carried
verbatim (`carried_streams`, with the primitive sequence they were read against) and written
back while the footprint keeps that sequence; most name a primitive by position, so a footprint
whose primitives changed drops them.

## Data Stream Format

Each component's Data stream contains the footprint primitives:

```text
[name_block_len:4][str_len:1][name:str_len]  # Component name block (WriteStringBlock)
[record_type:1][blocks...]                   # First primitive
[record_type:1][blocks...]                   # Second primitive
...
```

There is **NO end-of-stream marker**. Altium reads exactly the primitive count declared in the
component `Header` stream; a trailing `0x00` byte is mis-read as a record with object-id 0 and
breaks the stream (issue #68). Never emit one.

The reader follows `PCBLIB-FORMAT.md` §7.1 and §11 item 3: it reads records with the block
lengths from their prefixes until it has read the `Header` count or reaches the end of the
stream, whichever comes first, and ignores trailing bytes too short for a record (under 5). An
unknown record type, or a record a parser cannot read, fails the read of the library with an
error naming the footprint, the record and its offset, instead of dropping the rest of the
footprint. A last record whose blocks run past the end of the stream ends the read with a
warning. The name block names the footprint: when it differs from `PATTERN`, the name block wins
(`PCBLIB-FORMAT.md` §2.6), with a warning.

### Record Types

| ID | Type | Description |
|----|------|-------------|
| `0x01` | Arc | Arc or circle (single 60-byte block) |
| `0x02` | Pad | SMD or through-hole pad (6 blocks) |
| `0x03` | Via | Via (single block: 321 bytes, 351 with a polygon-connect entry) |
| `0x04` | Track | Line segment (single 49-byte block) |
| `0x05` | Text | Text string (2 blocks) |
| `0x06` | Fill | Filled rectangle (single 50-byte block) |
| `0x0B` | Region | Filled polygon (single variable-length block) |
| `0x0C` | ComponentBody | 3D body (single variable-length block) |

### Block Format

Every sub-block is length-prefixed:

```text
[block_length:4 LE][block_data:block_length]
```

**Block size limits (this crate):**

| Block Type | Maximum Size |
|------------|--------------|
| Standard block | no limit beyond the stream's own length |
| UniqueID record | 10,000 bytes |
| String field | 255 bytes |

**Block sizes (reader minimum / writer output):**

| Primitive | Reader minimum | Writer output | Notes |
|-----------|----------------|---------------|-------|
| Pad geometry (Block 4) | 52 bytes | 202 bytes (194 in a library whose pads all have 194) | Altium rejects pads with a shorter main block |
| Pad size/shape (Block 5) | — | 0, 320, 576 or 636 + 15 bytes per entry | See [Pad](#pad-0x02) |
| Track | 33 bytes | 49 bytes | Extended tail from offset 33 |
| Arc | 45 bytes | 60 bytes | Extended tail from offset 45 |
| Text geometry | 25 bytes | 252 bytes | Fixed `TEXT_SR1_TEMPLATE` layout |
| Via | 31 bytes | 321 bytes | Fixed `VIA_SR1_TEMPLATE` layout |
| Fill | 37 bytes | 50 bytes | Tail from offset 37 |
| Region | 22 bytes + params | variable | Single block incl. vertices |
| ComponentBody | — | variable | Single block incl. outline |

## Coordinate System

- Altium uses internal units: **10000 units = 1 mil = 0.0254 mm**
- Conversion: `mm = internal_units / 10000.0 * 0.0254`
- Reverse: `internal_units = mm / 0.0254 * 10000.0`

**Conversion constants:**

| Constant | Value | Formula |
|----------|-------|---------|
| MM_TO_INTERNAL | 393700.787... | 10000.0 / 0.0254 |
| INTERNAL_TO_MM | 2.54e-6 | 0.0254 / 10000.0 |

> **Note:** Results are typically rounded to 6 decimal places (1nm resolution) to avoid floating-point noise.

## Layer IDs

### Copper Layers

| ID | Layer |
|----|-------|
| 0 | No Layer |
| 1 | Top Layer |
| 2-31 | Mid Layer 1-30 (internal copper) |
| 32 | Bottom Layer |
| 74 | Multi-Layer |

### Silkscreen and Mask

| ID | Layer |
|----|-------|
| 33 | Top Overlay (Silkscreen) |
| 34 | Bottom Overlay |
| 35 | Top Paste |
| 36 | Bottom Paste |
| 37 | Top Solder Mask |
| 38 | Bottom Solder Mask |

### Internal Plane Layers

| ID | Layer |
|----|-------|
| 39-54 | Internal Plane 1-16 |

### Mechanical and Documentation Layers

| ID | Layer |
|----|-------|
| 55 | Drill Guide |
| 56 | Keep-Out Layer |
| 57-72 | Mechanical 1-16 |
| 73 | Drill Drawing |
| 186-201 | Mechanical 17-32 — read only; see below |

Mechanical 17-32 have no header byte of their own. Altium stores a primitive on one of them
under byte **72** (Mechanical 16, the last the byte can hold) and names the real layer in the
[V7 layer id](#v7-layer-ids) — `72` + `0x01020014` for Mechanical 20 — or, for a region or
body, in the `V7_LAYER` token (`MECHANICAL20`). The `MECH20` golden shows the pair on every
kind: pad, track, arc, text, fill, region and body. The reader lets a V7 id or token past
sixteen decide for a mechanical byte, and the writer stores such a layer the same way. Bytes
186-201 are accepted on read for files earlier versions of this crate wrote; they are never
written.

A header byte the table does not map reads as Multi-Layer and is carried as the primitive's
`raw_layer_id`, so a rewrite stores the byte as read rather than `74`; moving the primitive to a
layer the model can name discards it.

### Component Layer Pairs

These mechanical layers are typically configured as component layer pairs:

| ID | Mechanical | Purpose |
|----|------------|---------|
| 58 | M2 | Top Assembly |
| 59 | M3 | Bottom Assembly |
| 60 | M4 | Top Courtyard |
| 61 | M5 | Bottom Courtyard |
| 62 | M6 | Top 3D Body |
| 63 | M7 | Bottom 3D Body |

**AI assistants should prefer these dedicated layers over generic mechanical layers.**

### Special Layers

| ID | Layer |
|----|-------|
| 75 | Connect Layer |
| 76 | Background Layer |
| 77 | DRC Error Layer |
| 78 | Highlight Layer |
| 79 | Grid Color 1 |
| 80 | Grid Color 10 |
| 81 | Pad Hole Layer |
| 82 | Via Hole Layer |
| 83 | Top Pad Master |
| 84 | Bottom Pad Master |
| 85 | DRC Detail Layer |

> The layer field is a plain `u8`. There is no `255 = Unknown` layer — any out-of-range id is
> simply unrecognised (an unknown layer *name* maps to `0 = NoLayer`).

### V7 Layer IDs

Several primitives carry a derived 32-bit "v7 saved layer id" alongside the layer byte
(`v7_layer_id` in the writer, ported from AltiumSharp `V7LayerId`):

| Layer byte | V7 id |
|------------|-------|
| 1-31 (signal top/mid) | `0x01000000 + id` |
| 32 (bottom) | `0x0100FFFF` |
| 39-54 (internal plane n) | `0x01010000 + n` |
| 57-72 (mechanical n) | `0x01020000 + n` |
| Mechanical 17-32 (byte 72) | `0x01020011`-`0x01020020` |
| 33 / 34 (overlay) | `0x01030006` / `0x01030007` |
| 35 / 36 (paste) | `0x01030008` / `0x01030009` |
| 37 / 38 (solder) | `0x0103000A` / `0x0103000B` |
| 55 / 56 / 73 | `0x0103000C` / `0x0103000D` / `0x0103000E` |
| 74 (multi-layer) + fallback | `0x0103000F` |
| 75-85 (special layers) | `0x01030010`-`0x0103001A` |

Version 1.6.1 could write a special layer byte (75-85) alongside the V7 id for Multi-Layer.
The reader gives that V7 id precedence. A track with byte 81 (Pad Hole Layer) and
`0x0103000F` therefore reads as Multi-Layer, with 81 preserved in `raw_layer_id`.
Check the intended layer against the original design before editing such a track.

## Common Header (13 bytes)

All primitives start with a common header:

| Offset | Size | Field |
|--------|------|-------|
| 0 | 1 | Layer ID (byte 72 for Mechanical 17-32 — see [Layer IDs](#layer-ids)) |
| 1-2 | 2 | Flags word (u16, see below) |
| 3-4 | 2 | NetIndex (u16; `0xFFFF` when unconnected) |
| 5-6 | 2 | PolygonIndex (u16; `0xFFFF` = none) |
| 7-8 | 2 | ComponentIndex (u16; `0xFFFF` = free primitive, modelled as `-1`) |
| 9-12 | 4 | Reserved (`0xFFFFFFFF`) |

For a footprint-library primitive the index fields are unused (all `0xFF`) — but in a board file
they carry the net / polygon / component links. The reader and writer model all three indices; the
from-scratch defaults (`net = 0xFFFF`, `polygon = 0xFFFF`, `component = -1`) reproduce the `0xFF`
fill byte-identically.

**Flags word (bytes 1-2, u16) — on-wire bits** (`src/altium/pcblib/flags.rs`):

| Bit | Flag | Meaning |
|-----|------|---------|
| `0x0004` | Unlocked | **Inverted** — set = unlocked, clear = locked |
| `0x0008` | Saved | Set on a saved primitive. Older hand-authored footprints hold tracks without it (`0x0004`); a primitive read so keeps it clear (`PcbFlags::DISK_BIT_3_CLEAR`), and one written here sets it |
| `0x0020` | TentingTop | Solder-mask tented on top |
| `0x0040` | TentingBottom | Solder-mask tented on bottom |
| `0x0080` | TestPointTop | Fabrication test point, top |
| `0x0100` | TestPointBottom | Fabrication test point, bottom |
| `0x0200` | Keepout | Keep-out primitive |
| `0x0001`, `0x0002`, `0x0010`, `0x0400`–`0x8000` | — | Not modelled (AltiumSharp reads them as selection / display state). Hand-authored libraries do set them — every track of a pin-header footprint carries `0x001C` — so they are carried verbatim through a read-modify-write as `PcbFlags::DISK_BIT_n` |

A normal saved primitive therefore carries `0x000C` (Saved + Unlocked), not `0x0000`; a keepout
primitive carries `0x020C`.

Altium **clears the Unlocked bit** on a primitive it marks as a fabrication test point, so a
test-point pad carries `0x0088` or `0x0108` and reads as locked as well. The writer reproduces
that rather than emitting a combination Altium never writes. This is Altium's behaviour, not a
decode artefact — see issue #334, and the golden's `LOCKFLAGS_PCB` pads 5-6.

The **assembly** test-point flags have no bit here: `IsAssyTestPoint_Top` / `_Bottom` author
without error in AD24 but a saved `PcbLib` pad comes back as a plain `0x000C`, so they are not
stored per-primitive in a library.

> **Note:** These are the literal bits on disk. The crate also exposes an internal abstract
> `PcbFlags` enum (`LOCKED` / `KEEPOUT` / `TENTING_TOP` / `TENTING_BOTTOM` / `TESTPOINT_TOP` /
> `TESTPOINT_BOTTOM`, with its own distinct values) for the public API; the reader/writer translate between the two. Do not confuse the
> abstract enum's values with the on-wire bits above.

## Primitive Formats

### Pad (0x02)

Pads have 6 blocks:

| Block | Content |
|-------|---------|
| 0 | Designator string (`WriteStringBlock`) |
| 1 | Reserved — a 1-byte block containing `0x00` |
| 2 | Marker string `\|&\|0` (`WriteStringBlock`) |
| 3 | Reserved — a 1-byte block containing `0x00` |
| 4 | Main geometry block (202 bytes from scratch; AD24 writes 194 — see below; one length per library) |
| 5 | Size/shape block (empty, 651 bytes, or the legacy 320/576-byte per-layer form) |

**Block 4 — main geometry.** Offsets 0-60 are typed geometry; the bytes from 61 on are the
extended tail. A pad built from scratch gets the 141-byte tail of `PAD_EXTENDED_TAIL_TEMPLATE`
(captured from a standard Altium pad; 202 bytes in all); AD24 itself writes a 133-byte tail (194
bytes in all) with two bytes differing, so a read pad's tail is carried as `raw_tail` and
replayed as the base with the modelled fields overlaid.

The length is 176 + *N*, with *N* the extension length stored @172 (`PCBDOC-FORMAT.md` §6.16.5:
18 for 194 bytes, 26 for 202). A library uses one era's block lengths for all its pads
(`PCBLIB-FORMAT.md` §8.1, §10 item 5), so the writer picks one *N* per library: 18 when every
pad read from the file has *N* = 18 (an AD24 library), else 26, the length new pads get and to
which Altium Designer 26 rewrites every pad. A pad of the other length is converted: the bytes of
the longer form that the shorter one lacks are filled from the fields both share (the f32 delay
@180 becomes the f64 @194 of the 26 form; the paste percentage @186 starts at 0), *N* @172 is
set, and a polygon-connect entry moves with the end of the block.

| Offset | Size | Field | Modelled |
|--------|------|-------|----------|
| 0-12 | 13 | Common header (layer, flags, net/poly/comp indices) | yes |
| 13-16 | 4 | X position (i32, internal units) | yes |
| 17-20 | 4 | Y position (i32) | yes |
| 21-24 | 4 | Width, top layer (i32) | yes |
| 25-28 | 4 | Height, top layer (i32) | yes |
| 29-32 | 4 | Width, middle layers (i32) | yes (TopMiddleBottom mode) |
| 33-36 | 4 | Height, middle layers (i32) | yes (TopMiddleBottom mode) |
| 37-40 | 4 | Width, bottom layer (i32) | yes (TopMiddleBottom mode) |
| 41-44 | 4 | Height, bottom layer (i32) | yes (TopMiddleBottom mode) |
| 45-48 | 4 | Hole size (i32; 0 for SMD) | yes |
| 49 | 1 | Shape, top | yes |
| 50 | 1 | Shape, middle | yes (TopMiddleBottom mode) |
| 51 | 1 | Shape, bottom | yes (TopMiddleBottom mode) |
| 52-59 | 8 | Rotation (f64, degrees) | yes |
| 60 | 1 | Is plated (0/1; an absent byte reads as plated) | yes |
| 61 | 1 | Reserved (`0x00`) — **NOT** the hole shape (that lives in Block 5 @262) | — |
| 62 | 1 | Stack mode (0=Simple, 1=TopMiddleBottom, 2=FullStack) | yes |
| 67 | 1 | Power-plane connection style (0=Relief, 1=Direct, 2=NoConnect) | yes |
| 68-71 | 4 | Thermal-relief conductor (spoke) width (i32; default 0.254 mm) | yes |
| 72-73 | 2 | Thermal-relief spoke count (i16; default 4) | yes |
| 74-77 | 4 | Thermal-relief air gap (i32; default 0.254 mm) | yes |
| 78-81 | 4 | Power-plane relief expansion (i32; default 0.508 mm) | yes |
| 82-85 | 4 | Power-plane (anti-pad) clearance (i32; default 0.508 mm) | yes |
| 86-89 | 4 | Paste mask expansion (i32) | yes |
| 90-93 | 4 | Solder mask expansion (i32) | yes |
| 101 | 1 | Paste mask expansion cache state (`TCacheState`, see below) | yes |
| 102 | 1 | Solder mask expansion cache state (`TCacheState`, see below) | yes |
| 110-111 | 2 | Jumper ID (i16; `0` = not in a jumper group) | yes |
| 114-117 | 4 | V7 layer id (derived from the pad's layer) | yes (write) |
| 121-124 | 4 | Solder-mask cache (mirrors @90) | unmodelled (template) |
| 125 | 1 | Solder-mask expansion measured from the hole edge (bool) | yes |
| 126-141 | 16 | Identity GUID A (`identity_guid`; replayed as read, fresh when absent) | yes |
| 142-157 | 16 | Identity GUID B (`identity_guid_b`; as GUID A) | yes |
| 162-165 | 4 | Hole positive tolerance (i32; `0x7FFFFFFF` = unset) | yes |
| 166-169 | 4 | Hole negative tolerance (i32; `0x7FFFFFFF` = unset) | yes |
| 172-175 | 4 | Extension length *N* (u32, 18 for AD24 or 26 for Altium Designer 26) | framing |
| 176-179 | 4 | Polygon-connect entry count | framing |
| 180-183 | 4 | Pad-to-die delay (f32) | replay |
| 185 | 1 | Reserved marker (`0x03` in the from-scratch template; AD24 writes `0x01`, kept as read) | template / replay |
| 194-201 | 8 | Pad-to-die delay (f64, only when *N* = 26) | replay or conversion |

All remaining bytes of the tail are reserved / cache values replayed verbatim — from `raw_tail`
for a read pad, from the template for one built from scratch.

**Polygon-connect override (@176, @176+*N*…).** AD24 writes a 194-byte main block (*N* = 18)
for every pad; the offsets below are for that block, and for *N* = 26 the entry size and the
entry sit 8 bytes later (entry size @202, entry @206-235, 236 bytes in all).
A pad whose Pad Stack → Thermal Relief box is ticked carries its own polygon-connect style (the
"Edit Polygon Connect Style" dialog) as one 30-byte entry, counted @176 and stored after an
entry size of 30, making the block 228 bytes long; a pad with the box unticked counts 0, has
neither the size nor the entry, and takes the style from the design rules. A via keeps the
same entry the same way, at other offsets (see [Via](#via-0x03)). The bytes
@67-85 above are the *power-plane* connection and do not change with this box.

Version 1.6.1 could write *N* = 26 but place a single override after only 194 bytes.
The reader recognises this 228-byte block by the count of one, the entry size of 30
at offset 194 and the present flag at 202. On rewrite the writer restores the missing
eight-byte delay from the single-precision value at 180 and moves the entry size to 202.

The seven pads in `manual/thermal_relief.PcbLib` establish the AD24 offsets below.
Each changes one or two settings.

| Offset | Size | Field | Modelled (`polygon_connect`) |
|--------|------|-------|------------------------------|
| 176-179 | 4 | Entry count (i32; 1 with an override, 0 without) | framing |
| 194-197 | 4 | Entry size (i32, 30) | framing |
| 198-201 | 4 | Reserved (`0`) | replayed |
| 202 | 1 | Override present (`1`) | yes |
| 203 | 1 | Connect style (0=Relief, 1=Direct, 2=NoConnect) | `style` |
| 204-207 | 4 | Air gap (i32) | `air_gap` |
| 208-211 | 4 | Conductor width (i32) | `conductor_width` |
| 212 | 1 | Rotation (`1` = 90°, `0` = 45°) | `rotation` |
| 213 | 1 | Conductor count (2 or 4) | `conductors` |
| 214-220 | 7 | Unknown (`00 00 00 01 00 00 00` in every sample) | replayed |
| 221 | 1 | Auto conductors (bool) | `auto_conductors` |
| 222-225 | 4 | Min Distance (i32; default 15 mil) | `min_distance` |
| 226 | 1 | Min Distance checkbox (bool) | `min_distance_enabled` |
| 227 | 1 | Reserved (`0`) | replayed |

The writer adds the entry to a pad that gains an override, counting it @176 and placing the
size and the entry at 176 + *N* and 180 + *N* of the pad's own block. It removes the size and
the entry and counts 0 when the override is cleared. An override added to an unticked pad this way matches the bytes Altium wrote
for the same settings (`samples_manual_pad_polygon_connect_edits`).

**Parsing thresholds:**

| Field | Threshold | Behaviour |
|-------|-----------|-----------|
| Hole size | ≤ 0.001 mm | Treated as zero (SMD pad) |
| Mask expansion | ≤ 0.0001 mm | The value reads back as absent (`None`), independently of the cache-state byte below |

**Mask expansion cache state (`TCacheState`, bytes @101 / @102; via @66):**

The mask-expansion byte is not an on/off switch. It is Altium's

```pascal
TCacheState = (eCacheInvalid, eCacheValid, eCacheManual)
```

(ordinals 0/1/2, read from the `Advpcb.dll` RTTI), and it says whether the expansion value
stored alongside it is trustworthy:

| Byte | `TCacheState` | Meaning |
|------|---------------|---------|
| 0 | `eCacheInvalid` | The stored value is stale. A pad or via authored by Altium and saved without being opened again carries this. |
| 1 | `eCacheValid` | The stored value is a rule result Altium has already computed. Altium leaves this behind after opening a library and resolving the expansion itself. |
| 2 | `eCacheManual` | The stored value was specified by hand. |

**Only `eCacheManual` survives a round trip through Altium.** Opening a library recomputes
every rule-driven expansion from the applicable design rule, so bytes 0 and 1 are
indistinguishable afterwards — a pad written as `eCacheInvalid` with 0.0 and one written
as `eCacheValid` with 0.0 both come back as `eCacheValid` with the rule's 4 mil. The
value paired with byte 1 is therefore never authoritative in practice, and a wrong state
here is a fidelity difference rather than a change to the fabricated mask.

Two consequences worth knowing:

- The writer emits byte 0 for a from-scratch pad or via, matching a factory Altium
  primitive rather than one Altium has re-saved.
- A library re-saved by Altium is not byte-comparable with the one handed to it even when
  nothing was edited, because opening it resolves these caches.

Measured by [`scripts/Verify-MaskCacheState.ps1`](../scripts/Verify-MaskCacheState.ps1),
which writes all three states and reports what Altium makes of each.

**Pad shapes (bytes @49-51 and in Block 5):**

| ID | Shape | Notes |
|----|-------|-------|
| 1 | Round / Oval | An oval pad is a Round pad with width ≠ height |
| 2 | Rectangular | Sharp corners |
| 3 | Octagonal | 8-sided |
| 9 | RoundedRectangle | The geometry can hold id 1. Block 5 stores the radius and the full shape id. |

A radius of 1–99% identifies a rounded rectangle even when the geometry says Round.
For a radius of 100%, the reader checks the flag at 531 and shape id 9 at 532.

**Custom copper and openings**

In the [Altium 26.12.2 sample](../scripts/samples/manual/test_pads.PcbLib)
the pad stays a round 1 mil anchor. The copper is a same-layer region
whose `PADINDEX` names the pad. Keep the record in the region list. A free
region merely touching a pad does not establish a link.

`PADINDEX` in the file is the pad's **record index + 1** over all records of
the footprint's `Data` stream (`PCBLIB-FORMAT.md` §7.6), not its position
among the pads: a footprint whose first record is a track has its first pad
at `PADINDEX=2`. In memory and in the JSON of `read_pcblib`/`write_pcblib`
the field is the pad's ordinal + 1 (the first pad is 1), whatever other
records come before it. The reader converts the file value once, and the
writer converts back from the order it writes, so the link follows its pad
when records are inserted, deleted or reordered. A file value that names a
record that is not a pad is dropped with a warning and the region reads as
plain copper. Footprints written with their pads first, as from JSON, store
the same numbers in both forms.

The indices in the following streams are zero-based primitive positions.

- Rule and manual examples have a region `TYPE=Mask` record in
  `ExtendedPrimitiveInformation/Data`. The rule example stores zero manual
  offsets there. The pad itself holds the expansion modes.
- The custom example stores both expansions as −999989999 internal units
  on the pad. `CustomMaskShapes` names the paste and solder layers.
  `SharedUnion` links the pad to one solder and two paste regions.
  Both streams start with a little-endian record count followed by
  length-prefixed, NUL-terminated parameter strings.
- A pad may be custom on one mask layer only. Pad 2 of `TWO_CUSTOM_PADS`
  in the [second sample](../scripts/samples/manual/test_pads_two_custom.PcbLib)
  has a custom solder opening and paste on Rule. Only its solder expansion
  holds the sentinel, `CustomMaskShapes` lists `TOPSOLDER` alone, and
  `SharedUnion` links only the solder region. Its copper region keeps a
  `TYPE=Mask` record that gives the custom side `EXPANSIONMODE=None` and the
  other side `EXPANSIONMODE=Manual` with the pad's manual offset (zero for a
  rule, as in the rule example). A pad custom on both layers has no such
  record. The cached solder expansion after the custom-shape flag is zero
  whenever the solder side is custom.

**Stack modes (@62):**

| ID | Mode | Description |
|----|------|-------------|
| 0 | Simple | All layers share the top settings. Block 5 can carry hole and corner details. |
| 1 | TopMiddleBottom | The geometry holds three sizes and shapes (@21-44, @49-51). Block 5 can also carry three layer entries. |
| 2 | FullStack | Complete per-layer customisation, carried in Block 5 |

**Block 5 — size/shape block.** Three forms are written:

1. **Empty block** (`block_len = 0`) — plain Simple / TopMiddleBottom pads.
2. **Size/shape block** — a 596-byte body followed by a variable-length tail.
   The table shows the 651-byte form with a single entry.

   | Offset | Size | Field |
   |--------|------|-------|
   | 0-115 | 116 | 29 × i32 internal-layer X sizes |
   | 116-231 | 116 | 29 × i32 internal-layer Y sizes |
   | 232-260 | 29 | 29 × u8 internal-layer shape ids |
   | 261 | 1 | Reserved |
   | 262 | 1 | Hole type (0=Round, 1=Square, 2=Slot) |
   | 263-266 | 4 | Hole slot length (i32) |
   | 267-274 | 8 | Hole rotation (f64, degrees) |
   | 275-402 | 128 | 32 × i32 per-layer X offsets from hole centre |
   | 403-530 | 128 | 32 × i32 per-layer Y offsets from hole centre |
   | 531 | 1 | Has-rounded-rect flag (u8 bool) |
   | 532-563 | 32 | 32 × u8 per-layer shape ids |
   | 564-595 | 32 | 32 × u8 per-layer corner radii (%) |
   | 596-627 | 32 | Reserved (zeros) — full-stack tail starts here |
   | 628-631 | 4 | Tail entry count (i32; we write 1) |
   | 632-635 | 4 | Tail entry stride (i32 = 15) |
   | 636-650 | 15 | One 15-byte entry: layer code (4=top signal), 3 flag bytes, shape id, size X (i32), size Y (i32), corner radius % (defaults to 50), trailing 0 |

   Altium Designer 26.12.2 writes three entries for a TopMiddleBottom rounded rectangle,
   giving 681 bytes in total. The writer preserves the original block while the dimensions,
   shapes and other fields used to build it are unchanged. A plain pad can have an empty block.

3. **Legacy per-layer block (320 or 576 bytes)** — written for FullStack pads and still accepted
   on read:

   | Offset | Size | Field |
   |--------|------|-------|
   | 0-255 | 256 | 32 size entries (width/height i32 pairs) |
   | 256-287 | 32 | 32 shape IDs (1 byte each) |
   | 288-319 | 32 | 32 corner radius percentages (0-100) |
   | 320-575 | 256 | 32 offset entries (x/y i32 pairs) — optional |

   Layer index mapping: 0 = Top, 1 = Bottom, 2-31 = Mid Layers 1-30.

> **Note:** Corner radius is stored as a percentage (0-100) of the smaller pad dimension.
> Default corner radius for RoundedRectangle is 50% if not specified.

### Track (0x04)

Single 49-byte block:

| Offset | Size | Field | Modelled |
|--------|------|-------|----------|
| 0-12 | 13 | Common header | yes |
| 13-16 | 4 | Start X (i32) | yes |
| 17-20 | 4 | Start Y (i32) | yes |
| 21-24 | 4 | End X (i32) | yes |
| 25-28 | 4 | End Y (i32) | yes |
| 29-32 | 4 | Width (i32) | yes |
| 33-34 | 2 | Sub-polygon index (i16; 0 in libraries) | write-only (0) |
| 35-38 | 4 | Solder mask expansion (i32) | yes |
| 39-40 | 2 | Paste mask expansion (i16 — 2 bytes, cf. the Arc's 1-byte field) | write-only (0) |
| 41-44 | 4 | V7 layer id (u32, derived from layer) | yes (write) |
| 45 | 1 | Keepout restrictions (u8) | yes |
| 46-48 | 3 | Reserved (zeros) | — |

Every Altium-authored track carries the extended tail (offsets 33-48); the reader accepts a
33-byte legacy block and defaults the tail fields.

### Arc (0x01)

Single 60-byte block:

| Offset | Size | Field | Modelled |
|--------|------|-------|----------|
| 0-12 | 13 | Common header | yes |
| 13-16 | 4 | Centre X (i32) | yes |
| 17-20 | 4 | Centre Y (i32) | yes |
| 21-24 | 4 | Radius (i32) | yes |
| 25-32 | 8 | Start angle (f64, degrees) | yes |
| 33-40 | 8 | End angle (f64, degrees) | yes |
| 41-44 | 4 | Width (i32) | yes |
| 45-46 | 2 | Sub-polygon index (i16; 0 in libraries) | write-only (0) |
| 47-50 | 4 | Solder mask expansion (i32) | yes |
| 51 | 1 | Paste mask expansion (u8 — 1 byte, cf. the Track's 2-byte field) | write-only (0) |
| 52-55 | 4 | V7 layer id (u32, derived from layer) | yes (write) |
| 56 | 1 | Keepout restrictions (u8) | yes |
| 57-59 | 3 | Reserved (zeros) | — |

The reader accepts a 45-byte legacy block and defaults the tail fields.

### Text (0x05)

Text has 2 blocks:

- **Block 0**: the fixed **252-byte** geometry record (`TEXT_SR1_TEMPLATE`) — the writer overlays
  the modelled fields onto the record as read (`raw_geometry`) or, from scratch, onto a
  canonical template captured from a real Altium text primitive, and replays every reserved
  byte verbatim.
- **Block 1**: the text content as a `WriteStringBlock` (`[u32 len][u8 str_len][ANSI text]`, in the library's code page).

**Block 0 — 252-byte geometry record:**

| Offset | Size | Field | Modelled |
|--------|------|-------|----------|
| 0-12 | 13 | Common header (layer, flags, net/poly/comp indices) | yes |
| 13-16 | 4 | X position (i32) | yes |
| 17-20 | 4 | Y position (i32) | yes |
| 21-24 | 4 | Height (i32) | yes |
| 25-26 | 2 | Stroke font id (u16; 1=Default, 2=Sans Serif, 3=Serif) | yes |
| 27-34 | 8 | Rotation (f64, degrees) | yes |
| 35 | 1 | Mirrored (u8 bool) | yes |
| 36-39 | 4 | Stroke line width (i32; template default 4 mil) | yes |
| 40 | 1 | IsComment flag (u8 bool; `is_comment`) | yes |
| 41 | 1 | IsDesignator flag (u8 bool; `is_designator`) | yes |
| 42 | 1 | Character set (u8) | unmodelled (template) |
| 43 | 1 | Base font type (0=stroke, 1=TrueType) | derived from kind @160 |
| 44 | 1 | Bold (u8 bool) | yes |
| 45 | 1 | Italic (u8 bool) | yes |
| 46-109 | 64 | Font name (UTF-16LE, null-terminated; default "Arial") | yes |
| 110 | 1 | IsInverted (u8 bool) | yes |
| 111-114 | 4 | Inverted border width (i32) | yes |
| 115-118 | 4 | WideStrings index (i32; -1 = none) | partially (reader consults the low u16 @115) |
| 119-122 | 4 | Union index (i32) | unmodelled (template) |
| 123 | 1 | UseInvertedRectangle (u8 bool) | yes |
| 124-127 | 4 | Inverted rect width (i32) | yes |
| 128-131 | 4 | Inverted rect height (i32) | yes |
| 132 | 1 | Text-box justification (u8, see below) | yes |
| 133-136 | 4 | Inverted rect text offset (i32) | yes |
| 137-140 | 4 | Barcode full width (i32) | yes (barcode only) |
| 141-144 | 4 | Barcode full height (i32) | yes (barcode only) |
| 145-148 | 4 | Barcode X margin (i32) | yes (barcode only) |
| 149-152 | 4 | Barcode Y margin (i32) | yes (barcode only) |
| 153-156 | 4 | Barcode render fields | unmodelled (template / replay) |
| 157 | 1 | Barcode symbology (`barcode_kind`: 0=Code 39, 1=Code 128, 2=QR, 3=Data Matrix) | yes |
| 158 | 1 | Barcode min width | unmodelled (template / replay) |
| 159 | 1 | Barcode inverted (u8 bool) | yes (barcode only) |
| 160 | 1 | **Text kind (authoritative)**: 0=Stroke, 1=TrueType, 2=BarCode | yes |
| 161-224 | 64 | Barcode font name (UTF-16LE, null-terminated) | yes (barcode only) |
| 225 | 1 | Barcode show-text flag (u8 bool) | yes (barcode only) |
| 226-229 | 4 | V7 layer id (u32, derived from layer) | yes (write) |
| 230-239 | 10 | Frame and snapping fields | template / replay |
| 240 | 1 | Use the anchor: enables the justification at 132 and the anchor at 244/248 | 1 for new or realigned text |
| 241-243 | 3 | Other snapping fields | template / replay |
| 244-247 | 4 | Anchor X (i32) | yes, when 240 = 1 |
| 248-251 | 4 | Anchor Y (i32) | yes, when 240 = 1 |

**Text justification (@132)** runs from top to bottom in each column. Checked in Altium
Designer 26.12.2 (#643): a text written with id 1 is drawn hanging below its anchor and the
Properties panel shows it as left/top; ids 6 and 9 sit above the anchor and show as bottom.
Versions 1.5.1-1.5.2 used the reverse order, so their top and bottom texts come out flipped.

| ID | Position | ID | Position | ID | Position |
|----|----------|----|----------|----|----------|
| 1 | Top Left | 4 | Top Centre | 7 | Top Right |
| 2 | Middle Left | 5 | Middle Centre | 8 | Middle Right |
| 3 | Bottom Left | 6 | Bottom Centre | 9 | Bottom Right |

When byte 240 is zero, Altium ignores byte 132 and uses bottom left. The reader reports
that effective position. A save preserves the original justification and flag unless the
alignment changes. Short records without the flag use the anchor byte.

**Text position (#643).** When byte 240 is 1, Altium places the text at the anchor at
244/248 (the justified point) and recomputes 13/17 as the corner of the text box, ignoring
what is stored there. `manual/layer_kinds.PcbLib` shows it: a bottom-centre `.Designator` with
anchor (0, -0.2) mm and corner (-2.2528, -0.0125) mm. Altium-saved records with 240 = 0 carry
the same point in both. The reader reports the anchor as the text's `x`/`y` when 240 is 1,
and 13/17 otherwise. The writer puts the position in the anchor whenever 240 is 1, and in
13/17 as well; a text that keeps its anchor and justification also keeps Altium's cached
corner, so it round-trips byte for byte. Versions 1.5.1-1.5.2 set 240 but left the anchor
at zero, so Altium showed their texts at (0, 0); this reader reports such texts there too.

**Text kinds (@160):**

| ID | Kind | Description |
|----|------|-------------|
| 0 | Stroke | Vector-based outline text |
| 1 | TrueType | Font-based rendering (base font type @43 = 1) |
| 2 | BarCode | Barcode (`TEXT_SPECIAL` golden: Code 128 with the sizing block above) |

**Block 1 (Content):** a length-prefixed string with the text content, a special string, or a
numeric WideStrings index reference.

**Special text values (inline):**

| Value | Meaning |
|-------|---------|
| `.Designator` | Pad/component designator |
| `.Comment` | Component comment |

> **Note:** When Block 1 is empty the reader falls back to scanning the geometry block for the
> special strings and to the WideStrings index at offset 115.

### Fill (0x06)

Filled rectangle, single 50-byte block:

| Offset | Size | Field | Modelled |
|--------|------|-------|----------|
| 0-12 | 13 | Common header | yes |
| 13-16 | 4 | X1 (first corner, i32) | yes |
| 17-20 | 4 | Y1 (i32) | yes |
| 21-24 | 4 | X2 (second corner, i32) | yes |
| 25-28 | 4 | Y2 (i32) | yes |
| 29-36 | 8 | Rotation (f64, degrees) | yes |
| 37-40 | 4 | Solder mask expansion (i32) | yes |
| 41 | 1 | Paste mask expansion (u8) | write-only (0) |
| 42-45 | 4 | V7 layer id (u32, derived from layer) | yes (write) |
| 46 | 1 | Keepout restrictions (u8) | yes |
| 47-49 | 3 | Reserved (zeros) | — |

### Region (0x0B)

Filled polygon — a **single** size-prefixed block; an empty second block would be read by Altium
as an invalid record type, silently dropping every primitive after the region.

| Offset | Size | Field |
|--------|------|-------|
| 0-12 | 13 | Common header (layer, flags, net/poly/comp indices) |
| 13 | 1 | Reserved (`0x00`) |
| 14-15 | 2 | Hole contour count (u16) |
| 16-17 | 2 | Reserved (`0x00 0x00`) |
| 18-21 | 4 | Parameter string length (u32, INCLUDES the null terminator) |
| 22.. | var | Parameter string (ANSI C-string in the library's code page, **no leading pipe**) |
| +0 | 4 | Outline vertex count (u32) |
| +4 | 16×N | Outline vertices: N × (f64 X, f64 Y) in internal units |
| ... | var | Hole contours: hole_count × `[u32 count][count × (f64 X, f64 Y)]` |

A vertex is a **double**, and Altium does not keep it whole: the copper a polygon pour
leaves behind sits on fractional internal units (`manual/subpoly.PcbLib`). The typed
vertices are millimetres rounded to whole units, so the contour section as read is kept
as the region's `raw_contours` and replayed whenever it still describes them; an edited
outline drops it and the vertices are written on whole units, as Altium's own editor
writes a drawn region.

**Parameter string** — canonical key order (no leading pipe, `|`-separated):

```text
V7_LAYER={token}|NAME={name}|KIND={kind}|SUBPOLYINDEX={spi}|UNIONINDEX={uix}|ARCRESOLUTION={mil}|ISSHAPEBASED={bool}|CAVITYHEIGHT={mil}
```

| Key | Description | Default |
|-----|-------------|---------|
| `V7_LAYER` | Canonical layer token from Altium's own vocabulary — `TOP`, `MECHANICAL4`, `PLANE3`, … (see below) | matches the layer byte, except on a board cutout |
| `NAME` | Region name | empty |
| `KIND` | Region kind: 0 copper, 1 polygon cutout, 2 named region, 4 cavity (a board cutout keeps `KIND=0` and carries `ISBOARDCUTOUT=TRUE` instead — `PRIMPROPS` golden) | 0 |
| `SUBPOLYINDEX` | Sub-polygon index | -1 |
| `UNIONINDEX` | Union index | 0 |
| `ARCRESOLUTION` | Arc resolution, mil-suffixed (`0mil`, `0.5mil`) | 0mil |
| `ISSHAPEBASED` | `TRUE` / `FALSE` | FALSE |
| `CAVITYHEIGHT` | Cavity height, mil-suffixed | 0mil |
| `NET` | Numeric net index (read-side override of the header index) | absent |

Board-region keys the model does not consume (`LAYER`, `KEEPOUT`, `ISBOARDCUTOUT`, ...) are
captured verbatim on read and re-emitted after the canonical set, so a read-modify-write does not
drop them.

> **Warning:** Altium resolves a Region's layer from the `V7_LAYER` token, NOT the header layer
> byte, and the token is a **fixed vocabulary** rather than the display name with the spaces taken
> out. `TOPLAYER` and `BOTTOMLAYER` resolve to nothing, and an unresolved token leaves the region
> on Top Layer — so the bottom-side case is a silent side swap.

**The vocabulary**, held in `Advpcb.dll` as UTF-16LE strings. `MECHANICAL`, `MID` and `PLANE` take
a number; the rest are literals.

| Layer id | Token | | Layer id | Token |
|----------|-------|-|----------|-------|
| 1 | `TOP` | | 39-54 | `PLANE1`-`PLANE16` |
| 2-31 | `MID1`-`MID30` | | 55 | `DRILLGUIDE` |
| 32 | `BOTTOM` | | 56 | `KEEPOUT` |
| 33 | `TOPOVERLAY` | | 57-72 | `MECHANICAL1`-`MECHANICAL16` |
| 34 | `BOTTOMOVERLAY` | | 73 | `DRILLDRAWING` |
| 35 | `TOPPASTE` | | 74 | `MULTILAYER` |
| 36 | `BOTTOMPASTE` | | 75 | `CONNECT` |
| 37 | `TOPSOLDER` | | Mechanical 17-32 (byte 72) | `MECHANICAL17`-`MECHANICAL32` |
| 38 | `BOTTOMSOLDER` | | | |

**Board cutouts are the one case where the token and the layer byte disagree.** AD24 saves a
cutout authored on the top layer with layer byte 56 (keep-out) and
`LAYER=KEEPOUT|KEEPOUT=TRUE|ISBOARDCUTOUT=TRUE`, but leaves `V7_LAYER=TOP` — the layer it was
drawn on, recorded nowhere else in the record. The golden's `REGION_CUTOUT` and `PRIMPROPS`
cutouts both show this. Deriving the token from the layer byte would write `KEEPOUT` and lose it,
so a divergent token is kept as read.

**Vertex format:** each vertex is two IEEE 754 doubles (X then Y) in internal units. Values are
whole internal units in real files; the reader rounds to integers before converting to mm.

### ComponentBody (0x0C)

3D body — a **single** size-prefixed block (verified against AltiumSharp and the `BODY_3D` /
`BODY_3D_STEP` golden libraries). The outline lives inside the block; there are NO separate
snap-point or reserved blocks, and there is no `MODEL.SNAPCOUNT` parameter.

| Offset | Size | Field |
|--------|------|-------|
| 0 | 1 | Layer ID (e.g. 62 for Top 3D Body) |
| 1-2 | 2 | Record-type marker (`0x0C 0x00`) |
| 3-12 | 10 | Net/polygon/component indices + reserved (`0xFF` fill for a free body) |
| 13-17 | 5 | Zeros |
| 18-21 | 4 | Parameter string length (u32, INCLUDES the null) |
| 22.. | var | Parameter string (ANSI C-string in the library's code page, **no leading pipe**, starts `V7_LAYER=`) |
| +0 | 4 | Outline vertex count (u32) |
| +4 | 16×N | Outline vertices: N × (f64 X, f64 Y) in internal units |

> **Warning:** Outline coordinates MUST be whole internal units. Altium silently drops a body
> whose outline has fractional internal coordinates.

**Parameter keys** (writer canonical order; values from the typed model):

| Key | Description | Example |
|-----|-------------|---------|
| `V7_LAYER` | Canonical layer token; names the header layer byte, except that Mechanical 17-32 sit under byte 72 with the token naming the layer (`MECH20` golden) | `MECHANICAL6` |
| `NAME` | Body name | ` ` (single space) |
| `KIND` | Body kind | `0` |
| `SUBPOLYINDEX` | Sub-polygon index | `-1` |
| `UNIONINDEX` | Union index | `0` |
| `ARCRESOLUTION` | Arc resolution (emitted TWICE — repeated after `BODYPROJECTION`, matching Altium) | `0.5mil` |
| `ISSHAPEBASED` | Shape-based flag | `FALSE` |
| `CAVITYHEIGHT` | Cavity height | `0mil` |
| `STANDOFFHEIGHT` | Standoff height (mil-suffixed, trimmed) | `0mil` |
| `OVERALLHEIGHT` | Overall height | `15.748mil` |
| `BODYPROJECTION` | Body projection | `0` |
| `BODYCOLOR3D` | 3D body colour | `8421504` |
| `BODYOPACITY3D` | 3D body opacity | `1.000` |
| `IDENTIFIER` | Body name as comma-separated decimal UTF-16 code units, a character beyond the BMP as its surrogate pair (`µΩ电` = `181,937,30005`, `𠮷` = `55362,57271`; empty stays empty) | `` |
| `TEXTURE`, `TEXTURECENTERX/Y`, `TEXTURESIZEX/Y`, `TEXTUREROTATION` | Texture fields, round-tripped verbatim (a UI-authored body can carry a rotation of `9.00000000000000E+0001`, leading space included); from-scratch defaults `0mil` and a zero rotation | |
| `MODELID` | Model GUID. A STEP reference the library does not embed takes one of two forms: UI-authored, **empty** (`MODELID=` followed by `MODEL.CHECKSUM=0`, `MODEL.EMBED=FALSE`, `MODEL.NAME=test_0805.step`, no `/Library/Models` entry); script-authored (`IPCB_Model.Embed := False`, the `STEP_REF` golden), a GUID with a `/Library/Models/Data` entry of `EMBED=FALSE` whose bytes are stored all the same. Both read; the writer reproduces the form it read | `{GUID}` |
| `MODEL.CHECKSUM` | Model integrity checksum (round-tripped verbatim, see below) | `0` |
| `MODEL.EMBED` | `TRUE` / `FALSE` | |
| `MODEL.NAME` | Model filename | `RESC1005X04L.step` |
| `MODEL.2D.X`, `MODEL.2D.Y` | 2D placement (`0mil` from scratch; a read value is replayed verbatim) | |
| `MODEL.2D.ROTATION` | 2D rotation (degrees, 3 decimals) | `0.000` |
| `MODEL.3D.ROTX/Y/Z` | 3D rotations (degrees, 3 decimals) | `0.000` |
| `MODEL.3D.DZ` | Z offset (mil-suffixed) | `15.748mil` |
| `MODEL.MODELTYPE` | `1` = model-backed (STEP) | |
| `MODEL.MODELSOURCE` | Model source | `Undefined` |

**Extruded vs model-backed — and the MODEL group's presence:** the group is present exactly
when the body carries a `MODELID` or names a model file, which depends on the authoring route. A *script-authored*
extruded body (the golden's `BODY3D`, `PRIMPROPS`) has none and ends at `TEXTUREROTATION`; a
*UI-authored* extruded body (`manual/identifier.PcbLib`) carries a stable `MODELID` and the
full group with `MODEL.MODELTYPE=0`, `MODEL.EXTRUDED.MINZ/MAXZ` (standoff..overall), real
`MODEL.2D.X/Y` placement, and no `MODELSOURCE` — plus `TEXTURESIZEX/Y=0.0001mil` where the
scripted route writes `0mil` (both round-trip verbatim). A model-backed body (`EMBSTEP`) uses
`MODEL.MODELTYPE=1` plus `MODEL.MODELSOURCE=Undefined` and no `EXTRUDED` range. `ISSHAPEBASED`
stays `FALSE` throughout.

**A STEP body's outline and height come from the model (#644).** Altium stores the box of the
model, after `MODEL.3D.ROTZ` and moved by `MODEL.2D.X/Y`, as the body's outline (the hatched
projection in the PCB editor), and the model's top above the board as `OVERALLHEIGHT`.
`manual/layer_kinds.PcbLib` shows it: "Resistor 0805.step" is 2.00 x 1.25 x 0.451 mm, and its
body has the outline +-1.000 x +-0.625 mm (shifted by `MODEL.2D.X/Y` = -0.0013/-0.0005 mil) and
`OVERALLHEIGHT=17.7559mil`. The writer reads the same box from an embedded STEP file
(`step_extent.rs`: edge vertices, exact circle and ellipse arc extremes, B-spline control
points, assembly transforms and the file's length unit). A model it cannot read, and an
external reference (never read from disk), fall back to the pads' box, each pad turned by its
rotation. For custom pads the box includes the linked copper outline and excludes
the mask and paste openings. `step_model.outline` overrides the box. Supply at least three complete
vertices in footprint coordinates (mm).

The estimate uses the model's edges. A curved face can extend beyond its edges,
and spline control points can overestimate the curve. Use an explicit outline
when the exact projection matters. A mapped part contributes at its placed
position. The parser limits input size (64 MiB), nesting and assembly work.
When it cannot establish a box within those limits, the STEP file still embeds.

Unmodelled keys captured on read are re-emitted verbatim **at their read position** — the key
order is carried as `param_key_order`, as for regions, because Altium interleaves them
(`BODYOVERRIDECOLOR=TRUE` sits right after `BODYOPACITY3D` in a UI-authored body) and writes
`ARCRESOLUTION` twice; a from-scratch body emits the canonical set and appends any extras.

> **Note:** Height values can be in "mil" or "mm" units on read. The tool parses both formats;
> mil values are converted using 1 mil = 0.0254 mm.

**V7_LAYER mapping** (the common pairs):

| V7_LAYER | Layer |
|----------|-------|
| MECHANICAL2 | Top Assembly |
| MECHANICAL3 | Bottom Assembly |
| MECHANICAL4 | Top Courtyard |
| MECHANICAL5 | Bottom Courtyard |
| MECHANICAL6 | Top 3D Body |
| MECHANICAL7 | Bottom 3D Body |

The body's layer on read follows `PCBDOC-FORMAT.md` §5.7.1/§5.7.2: a `V7_LAYER` token
`MECHANICAL<n>` names the layer (`MECHANICAL20` under byte 72 is Mechanical 20), and so does
`CONNECT`; otherwise the header layer byte at offset 0 does. Other tokens do not override the
byte, because an Altium sample (`footprints.PcbLib`) has a keep-out region with byte 56 and
`V7_LAYER=TOP`. A token for Mechanical 33 or above, which this crate cannot hold, fails the read
of the footprint instead of putting the primitive on another layer. An unmapped byte reads as
Multi-Layer and is carried as `raw_layer_id` together with its token, so the pair round-trips.

### Via (0x03)

Altium writes a via as **ONE** block: a fixed **321-byte** record (`VIA_SR1_TEMPLATE`) whose first
13 bytes are the common header. (A 6-block pad-style layout is wrong and was misread by Altium —
issue #113.) The writer overlays the modelled fields onto the canonical template; undecoded
constant regions are replayed verbatim.

| Offset | Size | Field | Modelled |
|--------|------|-------|----------|
| 0-12 | 13 | Common header (layer byte = 74 Multi-Layer; flags; net/poly/comp indices) | yes |
| 13-16 | 4 | X position (i32) | yes |
| 17-20 | 4 | Y position (i32) | yes |
| 21-24 | 4 | Diameter (i32) | yes |
| 25-28 | 4 | Hole size (i32) | yes |
| 29 | 1 | From (start) layer ID | yes |
| 30 | 1 | To (end) layer ID | yes |
| 31 | 1 | Power-plane connection style (0=Relief, 1=Direct, 2=NoConnect) | yes |
| 32-35 | 4 | Thermal relief air gap (i32; default 0.254 mm) | yes |
| 36 | 1 | Thermal relief conductor count (u8; default 4) | yes |
| 38-41 | 4 | Thermal relief conductor width (i32; default 0.254 mm) | yes |
| 42-45 | 4 | Power-plane relief expansion (i32; default 0.508 mm) | yes |
| 46-49 | 4 | Power-plane clearance (i32; default 0.508 mm) | yes |
| 50-53 | 4 | Paste mask expansion (i32) | yes |
| 54-57 | 4 | Solder mask expansion, front (i32) | yes |
| 61-64 | 4 | Cache-valid word | unmodelled (template) |
| 66 | 1 | Solder mask expansion cache state (`TCacheState`, see [Pad](#pad-0x02)) | yes |
| 74 | 1 | Diameter stack mode (0=Simple, 1=TopMiddleBottom, 2=FullStack) | yes |
| 75-202 | 128 | Per-layer diameters (32 × i32; a Simple via repeats its diameter) | yes |
| 242-245 | 4 | Solder mask expansion, back/bottom face (i32; mirrors the front when unset) | yes |
| 258 | 1 | Solder-mask expansion measured from the hole edge (bool) | yes |
| 259-274 | 16 | Identity GUID A — zeros in every AD-authored library via; replayed from the read block, zeroed from scratch | replay |
| 275-290 | 16 | Identity GUID B — as GUID A | replay |
| 291-294 | 4 | Hole positive tolerance (i32; `0x7FFFFFFF` = unset) | yes |
| 295-298 | 4 | Hole negative tolerance (i32; `0x7FFFFFFF` = unset) | yes |
| 300-303 | 4 | Polygon-connect entry count (i32; 0 in every AD24 via) | framing |
| 304-307 | 4 | Polygon-connect entry size (i32, 30) | framing |
| 308.. | 30 each | Polygon-connect entries, laid out as the pad's (`polygon_connect`, first entry) | yes |
| 312 | 1 | Drill-pair classification (0=Through, 1=BlindBuriedStart, 2=Mid, 3=End); 30 bytes further on per entry | yes |
| 320 | 1 | Trailing constant (`0x01`) | template |

The reader accepts any block ≥ 31 bytes and defaults every absent field. The whole block as
read is the via's `raw_block` and the write base, **length included**. An older Altium's
351-byte vias are the 321-byte layout with one polygon-connect entry at @308, so everything
the table places from @308 on — the drill-pair byte included, @342 there — sits 30 bytes
further on (`manual/plane_and_via.PcbLib`). The writer adds, updates or removes the entry
and keeps the count @300 in step. A read block shorter
than the template cannot take the overlays, so the template is the base instead.

### 3D Model Storage

Altium embeds 3D models in the library file:

```text
/Library/Models/
├── Header          # 4-byte LE u32 model count
├── Data            # Length-prefixed model records
├── 0               # First embedded model (zlib-compressed STEP)
├── 1               # Second embedded model
└── ...
```

**Header stream format:** a single 4-byte little-endian unsigned integer containing the number of
embedded models.

**Data stream format:** a sequence of C-string parameter blocks — **NO leading pipe** (the record
starts at `EMBED=`, matching AltiumSharp's `string.Join` and every `BODY_3D` golden). Desktop
libraries hold older records that differ: one starting `|UNICODE=EXISTSEMBED=TRUE|…` (a leading
pipe, and the `UNICODE=EXISTS` pair run into `EMBED`), with `UNICODE__NAME` (decimal UTF-16 units)
beside a `NAME` in the library's code page:

```text
[block_len:4 LE]["EMBED=TRUE|MODELSOURCE=Undefined|ID={GUID}|ROTX=0.000|ROTY=0.000|ROTZ=0.000|DZ=0|CHECKSUM=0|NAME=model.step" + \x00]
...
```

Block length includes the null terminator.

| Field | Description |
|-------|-------------|
| `EMBED` | The referencing body's `MODEL.EMBED`: `FALSE` for a referenced STEP whose bytes are stored all the same (the `STEP_REF` golden) |
| `MODELSOURCE` | Model source (usually `Undefined`) |
| `ID` | GUID matching `MODELID` in ComponentBody |
| `ROTX`, `ROTY`, `ROTZ` | The body's `MODEL.3D.ROTX/ROTY/ROTZ`, in degrees, `%.3f` |
| `DZ` | The body's `MODEL.3D.DZ` in whole internal units (1/10000 mil: 452.7559 mil is `4527559`) |
| `CHECKSUM` | The body's `MODEL.CHECKSUM` as a signed 32-bit integer (3253077088 is `-1041890208`); see below |
| `NAME` | Model filename (e.g. `model.step`), in the library's code page; the name is the `UNICODE__NAME` twin where there is one |

Altium mirrors the placement and checksum of the body that references a model into its record
(#555). It can index the same `ID` twice, for the same payload placed with two rotations, and
each such record has its own stream (#594). The reader keeps every record, in stream order, as
read, bytes included; the writer mirrors each from a referencing body that already agrees with
it where there is one (else the first), rewrites only a value that no longer means that body's,
and writes a record that comes out unchanged back as its bytes. An unchanged library writes its
index back byte for byte, and a moved or re-rotated body carries its record along. A model added
by this crate starts from the template above.

The record's position (0, 1, 2, ...) corresponds to the numbered model stream index. The
numbered streams (`/Library/Models/0`, ...) are the raw model bytes with a standard **zlib**
wrapper (RFC 1950: `78 9C` header + Adler-32; matches flate2 `ZlibEncoder` / .NET `ZLibStream`).
Altium compresses with stock zlib at the default level (6), as this crate does, so a model comes
back byte for byte; one another writer compressed keeps its bytes while they still inflate to its
data.

**Checksum algorithm** (`PCBLIB-FORMAT.md` §6.4): a position-weighted byte sum over the
**uncompressed** model bytes — weight 1 for byte 0, weight `i` for byte `i` — modulo 2^32,
stored signed in `/Library/Models/Data` and unsigned in the body's `MODEL.CHECKSUM`. It matches
the values Altium wrote for every model in the samples. A model this crate embeds gets its
checksum in both places; a body read from a file keeps its value, and a body read with 0 is
given its model's checksum when the library is written.

## Primitive Writing Order

Altium stores primitives in **authoring order**, interleaving the kinds:
`LOCKFLAGS_PCB` in the golden runs pad x6, track, pad x2, track, arc x2, fill x2. That order is
the ordinal space both identity streams key off, so a footprint read from a file is written back
in the order it came in.

A footprint with no order of its own — one built in memory — is written kind by kind:

1. Arcs (0x01)
2. Pads (0x02)
3. Vias (0x03)
4. Tracks (0x04)
5. Text (0x05)
6. Regions (0x0B)
7. Fills (0x06)
8. ComponentBodies (0x0C)

`WideStrings` is indexed over the text primitives alone, in their own relative order, so
interleaving does not disturb the `ENCODEDTEXT{n}` numbering. Altium gives a special string an
entry too: `.Designator` in `manual/layer_kinds.PcbLib` is `ENCODEDTEXT0` with index 0 @115. A
text read from a library keeps the entry it had (or its absence) on rewrite; a text built by
this crate gets one unless it is empty or a special string.

There is **no** end marker after the last primitive (issue #68).

## Notes

- **OLE version**: MUST be V3 (512-byte sectors); Altium rejects V4
- **No end markers**: neither the Data stream nor any primitive carries a trailing `0x00`
- **WideStrings stream**: per-component, block-prefixed; inline `.Designator` and `.Comment` are detected
- **3D model embedding**: zlib-compressed STEP files, referenced by GUID
- **Pad hole shapes**: Round (0), Square (1), Slot (2) — stored at offset 262 of the 651-byte size/shape block, NOT in the main geometry block
- **Net information**: the net, polygon and component indices of the common header (bytes 3-8) are always
  written as `0xFFFF`, and bytes 9-12 as `0xFF` (`PCBLIB-FORMAT.md` §5, §10 item 3); `net_index`,
  `polygon_index` and `component_index` given in JSON are read back as `65535`, `65535` and `-1`
- **Unique IDs**: 8-character alphanumeric or empty, pads only, keyed by a global 0-based `PRIMITIVEINDEX`
  over all primitives in Data order — the ordinal `PrimitiveGuids` also uses
- **Default layer mapping**: an unmapped layer byte reads as Multi-Layer (74) and is carried as `raw_layer_id`, so a rewrite stores the byte as read
- **Default stack mode**: unknown stack mode IDs default to Simple (0)
- **Internal OLE entries filtered on read**: FileHeader, Library, Models, Textures, ModelsNoEmbed, PadViaLibrary, LayerKindMapping,
    ComponentParamsTOC, FileVersionInfo, PrimitiveGuids

## References

- [ALT-View](https://github.com/kipman725/ALT-View) `PCBLIB-FORMAT.md` (v0.8) and `PCBDOC-FORMAT.md`
  (v0.15) - the format specifications that the `PCBLIB-FORMAT.md §…` and `PCBDOC-FORMAT.md §…`
  references in this document and in the code cite
- [AltiumSharp](https://github.com/issus/AltiumSharp) - C# library for Altium files (MIT)
- [pyAltiumLib](https://github.com/ChrisHoyer/pyAltiumLib) - Python library for reading Altium files
- [python-altium](https://github.com/vadmium/python-altium) - Altium format documentation
