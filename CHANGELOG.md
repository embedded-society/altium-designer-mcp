# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

---

## [Unreleased]

These changes improve how PcbLib, SchLib and LibPkg files survive an edit.
They follow the unofficial format specifications published with
[ALT-View](https://github.com/kipman725/ALT-View) (PCBLIB-FORMAT.md v0.8,
PCBDOC-FORMAT.md v0.15, SCHLIB-FORMAT.md v0.7, SCHDOC-FORMAT.md v2.5,
LIBPKG-FORMAT.md v0.7) and Altium-authored fixtures.

### Fixed

- **PcbLib.** A custom pad's copper `PADINDEX` counts every record of the
  footprint, read and written, so the copper stays on its pad when other
  records come first. Large regions and bodies read whole instead of
  truncating the footprint. `Library/Models/Data` is framed by its length
  prefixes, so a 256-byte record no longer drops the later models. The V7
  layer id decides the layer, and Mechanical 33 and above are refused rather
  than read as Mechanical 16. Every text that is not plain ANSI gets its
  `WideStrings` entry. STEP checksums are written. The footprint `Header`
  count, the name block and the `FileHeader` text are honoured on read.
  Layer kinds follow `LayerKindMapping`, kept equal with the V9, V8 and V6
  keys. One pad block length per library. Common-header indices are always
  `0xFFFF`, unique ids are written for pads only, new footprints in a
  current-era library get primitive GUIDs and pad unique ids, heights have at
  most four decimals and the footprint TOC carries its Unicode twins.
  Inspection tools flag records past the `Header` count or cut short as
  partial reads. Edits that rely on the read, JSON exports and comparisons
  require a complete library. Appending a footprint also preserves polygon
  connection overrides written by v1.6.1.
  Primitives on layers 75-85 keep their layer instead of reopening on
  Multi-Layer. New custom pads get identities like other pads, and newly
  embedded STEP bodies get a GUID.
- **SchLib.** Coordinates are limited to ±21474. Pin side streams
  (`PinTextData`, `PinPackageLength`, `PinMiscData`,
  `PinVerticalMarginData` and the rest) are decoded per pin and renumbered
  with their pins. Footprint model names and paths keep their `%UTF8%`
  twins. Copying a symbol into another library maps its fonts. `PinWideText`
  uses `DESCRIPTION`, long pin strings are cut to 254 characters with the
  full text in `PinWideText`, and a pin is recognised by its first byte.
  Pipes and their stand-ins read as `|`. New components get a `UniqueID` and
  a computed `AllPinCount`. Storage names, the collision suffix, directory
  order and header key order follow Altium's. Damaged pins stop their
  stream, 8-byte `PinFrac` entries are read, the ANSI code page is detected
  from the header, unknown root streams are kept and a `CompCount` past the
  header is clamped. Each `PinWideText` value is restored on its own, so a
  long ASCII name or designator beside a scripted name keeps its full
  length. Pin descriptions, swap ids and default values are written in the
  library's ANSI code page, the one they are read with. `import_library`
  keeps pin text margins, fonts and colours as `write_schlib` does, and
  `render_symbol` resolves a label's `=Name` reference in every display mode.
- **LibPkg.** `write_libpkg` writes UTF-8 with BOM, lists each document once,
  writes paths relative to the package folder with `\`, ends every section
  with a blank line and checks its input. An update keeps a document's other
  keys whatever spelling its old path has (`.\`, `..`, absolute), refuses a
  file with a BOM that is not valid UTF-8, and saves through a temporary file.
  Legacy files without a BOM use the configured ANSI code page when
  their text is not valid UTF-8. Document paths respect drive roots and
  linked folders.

### Changed

- `write_libpkg` refuses an existing file unless `overwrite` is true. With
  it, the tool keeps a `.bak` and replaces only the document sections.
- `net_index`, `polygon_index`, `component_index` and non-pad `unique_id`
  values are accepted but no longer stored in a PcbLib.
- SchLib pins take `name_text`, `designator_text`, `package_length`,
  `pair_swap_id` and `side_entries`. Pin locking uses bit 0x40 of the
  pin record. A pin name, designator or description that needs
  `PinWideText` is refused if it contains `|`, and pin side streams whose
  names collide with another stream of the component are refused.
  A swap group or default value that the destination code page cannot
  represent now stops the write before the backup.

## [1.6.1] - 2026-12-27

This patch fixes cases where editing one symbol could change another.
It also makes SchLib previews easier to check against Altium.

If an earlier edit changed pin designators or arc radii, recover the
original values from a known-good copy. Upgrading cannot reconstruct
values already overwritten.

### Fixed

- Appending to a SchLib preserves Unicode pin designators and elliptical
  arcs with a zero or fractional secondary radius. A radius of 0.5 could
  previously become 5.
- Long polygons and polylines now appear once with all their vertices.
  Repeated image references now resolve to the correct bitmap.
- If a SchLib read skips a symbol or record, edits that rely on that read
  stop before backup or save. `read_schlib` returns `status: "partial"`
  with `read_warnings`. Run `validate_library` to locate the problem.
  JSON export and comparisons also require a complete read.
- `write_schlib` uses fractional pin positions and lengths to calculate
  `body_end` and `tip`. Its bounding box includes symbols drawn without
  pins or rectangles.
- `render_symbol` respects pin name and number visibility, positions labels
  at their anchors and draws all complete Bézier segments. A simple
  reference such as `=Value` displays the local parameter value when it
  has a single match in the selected view. Indirect references stay literal.
- Standalone legacy Dimensions layers in PcbLib files keep their numeric
  layer type when saved alongside a top and bottom Dimensions pair.

### Preview controls

`render_symbol` now shows the normal display mode by default. Set
`display_mode` to 1 for the first alternative, `part_id` to 0 for all
parts and `show_hidden_pins` to true to include hidden pins.

### Verification

Altium Designer 24.5.2 verified the component names and primitive counts
in 32 new footprints and 17 new symbols, including copies written through
the MCP server. The extended samples cover all 32 mechanical layers and
all 36 combinations of label alignment and rotation.

Thank you to @kipman725 for sharing ALT-View and to @Smotritsky78 for
reporting the original ellipse problem.

## [1.6.0] - 2026-12-25

You can now draw a polygonal copper land with one pad designator and several
paste windows. This release also fixes PCB text placement and gives embedded
STEP models a 2D outline and height based on the model.

**If you wrote PCB text with v1.5.1 or v1.5.2**, check the positions and
alignment in Altium, including the automatic `.Designator`. For affected
footprints, reapply the intended coordinates and justification from your
original input or a known-good copy. Opening and saving the library alone
preserves the stored anchors.

### Added

- **Custom SMD pads.** In `write_pcblib` or `update_pad`, supply a polygon
  with optional cut-outs, link a copper region or copy a closed path of tracks
  and arcs. The preview and overlap checks follow the copper outline (#641).
- **Independent solder mask and paste openings.** Give either layer custom
  openings and leave the other on its rule or manual expansion. Thanks to
  @kipman725 for the Altium examples in #637, the multi-pad and paste-window
  tests, and the implementation in #645.

### Fixed

- **PCB text placement and alignment.** `write_pcblib` now writes the
  requested coordinates into the anchor that Altium uses. `read_pcblib`
  reports that anchor when enabled. Top and bottom alignments now follow
  Altium's numbering. Thanks to @kipman725 for tracing the regression in
  #643, fixing it in #646 and verifying the positions in Altium.
- **STEP body dimensions.** The writer estimates the bounding box of an
  embedded model after rotation and offsets, and uses the model's top for
  the overall height. For an exact 2D outline, supply `outline` in
  `step_model` or `model_3d`. For external references and models it cannot
  measure, the writer bounds the pads, including rotations and custom
  copper. Thanks to @kipman725 for the report, implementation and Altium
  comparisons in #644 and #647.

## [1.5.2] - 2026-12-20

This patch fixes STEP model placement in footprint libraries with custom layer
pairs. It also prevents extra circles from appearing in existing schematic
symbols when you append a new symbol.

### Fixed

- **Embedded STEP models follow the library's 3D Body pair.** When you append
  a footprint, `write_pcblib` now uses the library's Assembly, Courtyard and
  3D Body pairs even if you omit `layer_pairs`. Re-embedding a model keeps
  its physical layer. If an earlier version left the model on Mechanical 6
  outside the 3D Body pair, re-embedding moves it to the pair's top layer.
  Thanks to @Smotritsky78 for the diagnosis in #635 and @kipman725 for the
  fix in #638.
- **New libraries avoid duplicate mechanical layer types.** When you declare
  `layer_pairs` in a new `.PcbLib`, `write_pcblib` clears the layer types
  from superseded template layers and disables unused template layers on
  Mechanical 1–7. A layer in use stays enabled, and a template pair in use
  stays paired unless you replace it (#635).
- **Flat ellipses stay flat.** Appending a symbol with `write_schlib` could
  turn a flat ellipse in an untouched symbol into a visible circle. The
  reader now treats a missing vertical radius as zero and preserves a radius
  stored only in `SecondaryRadius_Frac`. Thanks to @Smotritsky78 for the
  Altium 26.12.2 example and proposed fix in #636.

## [1.5.1] - 2026-12-19

This patch restores `update_component` in Claude Desktop and fixes two problems
with how `write_pcblib` saves pad shapes and text alignment.

### Fixed

- **Rounded pads keep their shape.** Appending a footprint could turn rounded
  rectangles into round pads in other footprints in the same library. The writer
  now preserves the corner radii that Altium Designer 26.12.2 stores in
  Top-Middle-Bottom pad stacks. Thanks to @Smotritsky78 for the sample library
  and diagnosis in #630.
- **Claude Desktop lists `update_component` again.** In v1.5.0 the tool's input
  schema took up about 107 KB, exceeding Claude Desktop's 64 KiB limit.
  `tools/list` now refers to the footprint and symbol schemas of `write_pcblib`
  and `write_schlib`. The server still checks each call against the full schemas.
  Thanks to @ggoldsteinDS for reporting #624 and contributing the fix in #625.
- **Altium honours the alignment of new and realigned PCB text.** The reader
  reports the effective anchor when alignment is disabled. The writer leaves
  existing text records intact unless you edit them. Thanks to @kipman725 for
  the byte comparison in #629.

## [1.5.0] - 2026-12-06

Footprints can now follow a library's own mechanical layer conventions. The new
`get_layer_pairs` tool reads the layer stack, and `write_pcblib` can declare the top and
bottom layers for assembly, courtyard and 3D body primitives. Thanks to @GorelkinAE
for contributing layer-pair support in #616.

### Added

- **Component layer pairs can be authored.** A `.PcbLib`'s layer stack records which two
  mechanical layers form a pair — Assembly, Courtyard, 3D Body — so that flipping a component
  mirrors the top layer's primitives onto the bottom. `write_pcblib` now takes `layer_pairs`
  and `mechanical_layers`: each declared layer's `NAME`, `MECHENABLED` and `MECHKIND` is
  rewritten in `/Library/Data`, the pair's `MECHPAIR` records are placed inside the
  `&Mechanical Layers` set where Altium looks for them, and the pair's `LayerKindMapping`
  entry is written — without it Altium shows the layers as plain `Mechanical N` and leaves
  them out of the layer-type groups. Primitives the same call authors on the matching alias
  layer (`Top Courtyard`, `Top Assembly`, `Top 3D Body`) move onto the declared pair instead of
  Altium's default M2-M7; footprints the library already holds, and footprints passed back from
  `read_pcblib`, keep the layers they are on.
- **A declaration touches only what it names.** The rest of the stack survives a save: naming
  one standalone layer keeps every pair the library carries, naming one pair leaves the others
  intact, and a mechanical layer a footprint merely uses is not renamed or enabled. Only the
  replaced pair's own two layers lose the Layer Type nothing backs any more, so a library never
  shows two layers claiming one type. Every entry not named keeps the bytes it was read with,
  so a library Altium wrote still comes back byte for byte.
- **`get_layer_pairs`.** Reads a library's pairs and mechanical layers as the library
  declares them, rather than under this crate's fixed names, so a layer's conventions can be
  seen before a footprint is written into it. `write_pcblib` returns all resulting pairs,
  including existing pairs preserved on append. Its `mechanical_layers` list contains the
  standalone layers declared in that call.
- **Layer Types beyond the pairs.** `Board`, `Fab Notes`, `Assembly Notes`, `V-Cut`,
  `Route Tool Path`, `Sheet`, legacy `Dimensions` and `Component Terminal` can be declared on
  a standalone mechanical layer, each with the numeric kind Altium stores for it. `Component
  Terminal` is the one type Altium names without a `MECHKIND` or a `LayerKindMapping` entry.

### Fixed

- **A STEP model's `x_offset` and `y_offset` place its 3D body (#614).** `write_pcblib` and
  `update_component` took both offsets of a `step_model` (and of `model_3d`) without a word and
  wrote the body at the footprint origin; they are now the body's `MODEL.2D.X` and
  `MODEL.2D.Y`, embedded or referenced, and `read_pcblib` reports them back as the model's
  offsets. Reported by @Surajkushkt.

## [1.4.0] - 2026-11-02

A feature release: pin functions. A schematic symbol's pins can now carry Altium's Functions
property, the peripheral roles a microcontroller pin can take, read and written as a list per
pin, along with the functions preselected for new placements, which Altium's own pin dialog
cannot set. Libraries Altium wrote with pin functions still come back byte for byte.

### Added

- **Pin functions.** Altium's Functions property, the peripheral roles a microcontroller pin can
  take (`USART1_TX`, `TIM1_CH2`, …) from which a schematic picks the one it uses, is now a
  pin's `functions` list: read by `read_schlib` and `get_component`, written by `write_schlib`
  and `update_component`. It is stored in the symbol's `PinFunctionData` stream, which was
  carried verbatim before; a library Altium wrote still comes back byte for byte. A pin's
  **preselected** functions, active on every new placement until a schematic picks others, are
  its `selected_functions`: Altium's pin dialog cannot set them, so this is the way to
  preselect a function without making the library from a schematic. A function name may not be
  empty or contain `|`. Proposed, with the stream decoded and five test libraries from Altium
  Designer 26.11 now among the fixtures, by @AndVo-GH (discussion #597).

## [1.3.1] - 2026-10-29

A fidelity patch for footprint libraries. A write to one footprint of a desktop-authored
library no longer changes any other: on the ~485-footprint production library behind #594, its
reporter confirmed every untouched footprint and every 3D model stream byte-identical after a
write, where 1.3.0 rewrote 11 footprints and merged the 3D model index. The library's save date
also keeps the format Altium wrote it in.

### Fixed

Found rewriting a desktop-authored production `PcbLib` (#594): after 1.3.0 a write to any
footprint still rewrote the same 11 others. Reported by @RSO-KME.

- **The 3D model index keeps a model indexed twice.** Altium can list the same model `ID` twice,
  for the same payload placed with two rotations, each with its own model stream. The index
  was read by `ID`, so the second record replaced the first, its stream went unread, and a
  rewrite lost one record and its rotation and renumbered every model stream after it. The
  index is now read in stream order, one model per record, and each record is matched to the
  body whose placement it carries.
- **A model index record goes back as Altium wrote it.** A record in the library's code page
  (a name with `ł`, `ż` on a Windows-1250 machine) was written back as UTF-8, and an older
  record's leading `|` and its run-together `UNICODE=EXISTSEMBED=TRUE` gained a second `EMBED`.
  A record that comes out unchanged is now written back as its bytes, and a model's name reads
  from its `UNICODE__NAME` twin where it has one.
- **A track without `FlagSaved` keeps its flag word.** Older footprints hold tracks with the
  flag word `0x0004`; the writer set bit 3 on every primitive, writing `0x000C`. A primitive
  read without it keeps it clear (`DISK_BIT_3_CLEAR`); one built here still sets it.
- **An empty free text keeps its `WideStrings` entry.** Altium gives an empty text an empty
  `ENCODEDTEXT{n}=` entry; the writer dropped it and renumbered the other texts' entries.
- **A TrueType text keeps its stroke font**, the one it switches back to: it was read only for a
  stroke text and written as the default.
- **A footprint description keeps Altium's best-fit character.** Saving on a code page that
  lacks a character, Altium writes its best fit (`-` for U+2212 MINUS SIGN); the writer took
  that for a stale description and rebuilt it with `?`.
- **A no-op `update_component` leaves the footprint as read.** Through JSON, a 3D body's mil
  values came back with 6 decimals (`11.889803mil` for `11.8898mil`), and the footprint's
  `PrimitiveGuids` stream was re-sorted into primitive order. A body now carries its mil
  values as read (`mil_values_as_read`), and the footprint its `PrimitiveGuids` stream
  (`primitive_guids_as_read`).
- **A footprint library's save date keeps the format Altium wrote it in.** Altium writes
  `/Library/Data`'s `DATE` in the machine's short-date format (`20.10.2026` on a Polish
  machine); every save wrote `28. 10. 2026`. A library read from a file now keeps the order,
  separators and widths of the date it was read with.

## [1.3.0] - 2026-10-22

A fidelity release: a rewrite keeps what libraries from Altium 365 and production desktop
libraries carry, which it used to drop or change in the symbols and footprints it was not
asked to touch. Records a symbol owns, aliases, simulation and 3D model
links, empty designators and nameless parameters were lost or changed on every save, and a
footprint library lost the streams beside each footprint, gained a phantom footprint and had its
pads, 3D bodies and summary table rebuilt. Pin decorations now carry Altium's ids: a pin an
earlier version wrote as `open_collector`, say, reads back as the decoration Altium shows for
it. `diff_libraries` compares the stored bytes too, so a change the model does not show is
reported, and two writes within one second no longer overwrite the first one's backup.

### Changed

- **The Linux binary's glibc floor is promised and kept.** It needs glibc 2.34 or newer
  (Ubuntu 22.04, Debian 12, RHEL 9 with AlmaLinux and Rocky Linux 9, and later), as the
  READMEs now say. A release builds it on a pinned Ubuntu 24.04 rather than whatever
  `ubuntu-latest` is, and both the release workflow and the draft review check the binary
  against the floor, so a newer build image can't quietly drop older distributions.
- **Building from source needs Rust 1.89 or newer**, up from 1.88: uuid 1.27, which generates
  the 3D-model identifiers, requires it. The prebuilt binaries are unaffected.

### Fixed

Found rewriting an Altium 365-exported library pair (a 143-symbol `SchLib`, an 81-footprint
`PcbLib`): before these fixes a rewrite that changed nothing changed every symbol's `Data`
stream and 93 streams of the footprint library. The symbol library now comes back byte for
byte from `update_component` with every symbol as read, and the footprint library from a
rename and back but for its save path, date and time. Reported and fixed by
@GabrielGoldsteinAnidea (#580, #581, #582).

- **Records a symbol owns go back under their owner.** A pin's parameter (`Name=Order`), a
  footprint link's pin-map definer (`RECORD=47`) and its implementation parameter (Altium
  365's hidden `Available Preview Images`) name their owner by `OwnerIndex`; read as component
  parameters, or skipped, they became component parameters or vanished. They are carried as
  `owned_records` on the pin and `datafile_link_records` / `implementation_records` on the
  footprint link, and written after their owner with `OwnerIndex` pointing at it.
- **A designator keeps its own font, lock state and owner.** The writer wrote every
  designator as `FontID=1|ReadOnlyState=1|OwnerPartId=-1|Color=8388608`; Altium-authored
  ones carry other fonts of the library's table, `ReadOnlyState=3`, `OwnerPartId=1`, a
  `Justification` or no colour. The record is replayed (`designator_params`); its text,
  position and identity stay editable.
- **Altium 365's system `Comment` stays the system Comment.** Stored with `OwnerPartId=1` and
  `IndexInSheet=-1` after the designator, it was taken for a user parameter and moved onto a
  counter slot before the designator.
- **A symbol's aliases survive.** The `FileHeader` lists them per component (`AliasCount{i}`,
  `Comp{i}Alias{j}`), now `aliases` on the symbol, kept through every rebuild of the list; and
  the alias storages Altium keeps beside the symbols — a `Redirection` stream naming the
  symbol's storage — are carried, retargeted when the symbol is renamed, and dropped when it
  is removed. Both were lost on every rewrite.
- **A Bezier keeps every point.** Altium stores five-point curves (the fifth repeating the
  fourth); the writer cut them to four. Points past the fourth are `extra_points`.
- **A pin description outside ASCII keeps its wide form.** `PinWideText` carries `|DESC=`
  entries as well as `|NAME=`; the writer dropped them.
- **`ReadOnlyState` up to 3 passes the argument check.** Altium sets it from the separate Name
  and Value lock options and stores 3; `read_schlib` reported it and `update_component`
  refused it, so such a symbol could not be written back.
- **A footprint's sub-storage is no longer read as a footprint.** Altium keeps an
  `ExtendedPrimitiveInformation` storage with a `Data` stream inside a footprint's storage;
  read as a footprint it became a phantom one, written to the library root on every save.
- **A footprint's other streams go back.** `PrimitiveParameters` (the footprint's Pin Count,
  Pitch, Mount and Thermal Pad parameters), `ExtendedPrimitiveInformation` (region paste-mask
  expansions), `CornerRadiusChamfer`, `CustomMaskShapes` and `SharedUnion` were dropped on
  every save. They are carried (`carried_streams`) and written back while the footprint keeps
  the primitive sequence they were read with, since most name a primitive by position; a
  footprint whose primitives were added, removed or reordered drops them with a warning.
- **A pad's size/shape block goes back as read until the pad is edited.** Altium writes a
  five-entry per-layer tail and table bytes the writer cannot derive; the block is carried
  (`raw_size_shape_block`, with the fingerprint of the block the pad built when read) and
  replayed while the pad builds the same. The built block's entry radius is now the pad's own
  radius (50 when it has none, as every golden stores), and a 100% rounded rectangle — flagged
  by the block, its radius alone reading as round — reads back as one.
- **A locked 3D body stays locked, a cylinder stays a cylinder.** The body's flag word was
  written as a constant `0x000C`; it is the common-header flags (`0x0008` locked). A body of
  `MODEL.MODELTYPE=2` was rewritten as an extrusion with an invented Z range; the type is kept
  (`model_type`). An unmodelled body value keeps its leading space (`SA0= 1.8…`).
- **`ComponentParamsTOC` lists each footprint's height** as its `HEIGHT` parameter states it,
  where it wrote `Height=0`.
- **`update_component` and `write_pcblib` take Altium's own pads**: an empty designator (a
  fiducial, a paste aperture, an unplated mounting hole) and a hole-only pad of size 0 x 0. A
  blank (whitespace) designator and a zero-size pad with no hole are still refused.
- **`validate_library` no longer calls Altium's own footprints and symbols invalid.** Pads
  sharing a designator (a split thermal pad) and a pad with no designator are warnings; a
  hole-only pad is valid; a pin drawn again in an alternate display mode is not a duplicate,
  and a designator used in two parts of a multi-part symbol (a power pin in every part) is a
  warning rather than an error.
- **A carried stream never replaces one the writer builds.** A footprint's `carried_streams`
  and a symbol's `extra_streams` that name a built stream (`Data`, say) or a malformed path
  are skipped with a warning, and a carried stream nested in a sub-storage, or beside a
  storage the writer already made, no longer fails the save.

Found rewriting a desktop-authored production `SchLib` (#584): a write to any symbol rewrote
the same 37 others, losing what follows. Reported by @RSO-KME.

- **A model link keeps its kind.** Every `RECORD=45` was written as a footprint
  (`ModelType=PCBLIB`, `ModelDatafileKind0=PCBLib`), so a simulation model (`SIM`), a
  signal-integrity model (`SI`) or a 3D model (`PCB3DLib`) became a footprint named after it,
  and a symbol with a current footprint and a current simulation model ended with two current
  footprints. The type is kept (`model_type` on the link) and so is the datafile group as read,
  including a second datafile. `manage_schlib_footprints` adds and removes footprints only.
- **A model link's description outside ASCII keeps its `%UTF8%Description` twin**, which was
  dropped, leaving only the code-page bytes.
- **A designator left empty is kept.** Its record has no `Text` key, and it was dropped with
  its position and identity.
- **A parameter with no name is kept.** Altium stores a nameless text (a hidden `*`) as a
  `RECORD=41` without `Name`; it was dropped. It reads under the empty name.
- **Pin decorations use Altium's ids.** A pin's four decoration slots store Altium's
  `TIeeeSymbol` id, which runs with gaps, but the names were numbered 0 to 21 in a row:
  `open_collector` wrote Postponed Output (8), `active_low_output` wrote Schmitt (13), and
  any id past 21 (Left-Right Signal Flow is 33) read as no decoration and was written back
  as 0. Every id from 0 to 34 now has its Altium name, an id past that is kept as the bare
  number, and a slot also takes the number in `write_schlib` and `update_component`. A pin a
  previous version wrote with one of the misnumbered names reads back under the name Altium
  shows for it.
- **An arc ending at 0° gains no `EndAngle`.** Altium omits the key for an end angle of 0;
  a rewrite appended `EndAngle=360.000` (the same point) to every such arc.

Elsewhere:

- **`diff_libraries` sees a change the model does not show (#586).** It compared what the
  reader models (descriptions, designators, primitive counts), which is the same on both
  sides of a rewrite that lost something the reader does not model, so a lossy rewrite
  reported nothing modified. Each component in both libraries is now also compared by the
  bytes of every stream of its storage: a modified one lists its `stored` stream changes, one
  whose compared fields are equal but whose bytes are not is listed under `stored_only`, and
  `library_streams` lists the library's own streams that differ. Reported by @RSO-KME.
- **A backup no longer overwrites another (#585).** Backups were named to the second, and two
  writes within one second, such as two `update_component` calls in a row, wrote the second
  backup over the first, losing the original file. A backup is now created exclusively, and a
  later one in the same second takes a `_001`, `_002`, … suffix; `list_backups` and
  `restore_backup` read both forms. Pruning also keeps the first backup the server made of a
  file since it started, beside the five newest, so a long run of changes can no longer prune
  away the file as it was before them. Reported by @RSO-KME.
- **A library named by its bare file name works like any other.** A new `Lib.PcbLib` in the
  server's working directory was refused with "Parent directory … does not exist", although
  `./Lib.PcbLib` was accepted. For an existing one named that way, `list_backups` and
  `restore_backup` failed and its old backups were never pruned. A bare name now resolves to
  the working directory throughout.
- **A 32-bit build reads a crafted length safely.** Lengths read from a library were added to
  offsets in plain arithmetic, which on a 32-bit build (none ships; a source build can be one)
  could wrap and read the wrong bytes or panic. Every such sum now saturates or is checked.

## [1.2.2] - 2026-10-09

A security release: a crafted library could exhaust the server's memory through its compressed
data. Update if the server reads libraries you did not make yourself. Nothing else changes.

### Security

- **A crafted library can no longer exhaust memory through its compressed data**
  ([GHSA-9q2r-7gw3-4wvm](https://github.com/embedded-society/altium-designer-mcp/security/advisories/GHSA-9q2r-7gw3-4wvm)).
  Each embedded 3D model, image and pin entry was inflated to a cap of its own, but nothing
  limited them together, and zlib inflates about a thousand times: a footprint library of
  about 25 MB could ask for about 25 GiB and abort the process. A library's compressed data
  now inflates within a budget of 256 MiB plus 32 times its compressed size, far above what
  any real library needs, and a library past it is refused. Found by the maintainers while
  fixing GHSA-p2qw-h8m7-5x69.

## [1.2.1] - 2026-10-09

A security release: a crafted library could crash the server or hang it. Update if the
server reads libraries you did not make yourself. Nothing else changes.

### Security

- **A crafted library can no longer crash or hang the server**
  ([GHSA-p2qw-h8m7-5x69](https://github.com/embedded-society/altium-designer-mcp/security/advisories/GHSA-p2qw-h8m7-5x69)).
  Counts read from the file sized lists and drove loops unchecked: a polyline's or polygon's
  vertex count, a symbol library header's component count, a legacy footprint library
  header's component index, and a `SectionKeys` stream's entry count. A large enough count
  aborted the process while allocating, or kept a read spinning for ever; under `--http`,
  either one stopped every session. Each count is now held to what the file's own fields
  can describe: a header past them is refused as malformed, a shape past them is skipped,
  and the `SectionKeys` walk stops at its fields. Reported, with the first fix, by
  @kasparovabi.

## [1.2.0] - 2026-10-03

A fidelity release: a library Altium wrote now comes back from a rewrite byte for byte.
Every Altium-authored library in the test fixtures and two reference collections does, but
for the save's path, date and time a footprint library records, because the server no
longer rebuilds what it was not asked to change — a footprint library's fonts, layer kinds,
model index, pad/via templates and summary table; a symbol library's file header, text and
compressed streams. Symbols written here now store their text and pin names as Altium does,
verified in Altium Designer 24, which fixes pin names outside the code page: Altium showed
them as `????`. `read_pcblib` also reports the library's own mechanical layer names and
kinds.

### Added

- **`mechanical_layers` in `read_pcblib`**: the name, kind and enabled flag the library's own
  layer stack gives each mechanical layer it uses (#555). A library can make Mechanical 4
  its 3D-body layer while primitives are still reported under this crate's fixed name for
  it, `Top Courtyard`; the list says what the library means. Nothing existing changes, and
  `PcbLib::mechanical_layers()` exposes the same in the library.

### Fixed

- **Non-Latin pin names show in Altium.** A symbol written here was stored under its name's
  UTF-8 bytes rather than its name, and AD24 looks for a symbol's `PinWideText` under its
  name, so a pin named in Cyrillic, CJK or any script outside the code page showed as
  `????`. A new symbol is stored under its name, as the UI stores it, and one past the
  31-character cap under its code-page form with `_` for every `?`, where AD24 looks for it.
- **Text is written as Altium writes it.** A value outside ASCII went out as its UTF-8 bytes
  under both the plain key and its `%UTF8%` twin. The UI writes the twin first and the plain
  key in the code page — `?` for a character it cannot hold, a pipe as byte `0x8E` — and so
  does the writer now, a pin's binary name included; AD24 reads every text of such a library
  as written. A library read from a file keeps each unchanged value as Altium wrote it, so a
  UI-made library, `?` husks and escaped pipes included, comes back byte for byte.
- **A pin's name comes from `PinWideText`.** The binary record was trusted where its name was
  not ASCII, so a pin named on a Windows-1250 machine (`Čas`, stored as the code page's
  bytes) read as `Èas`.
- **Text a script authored reads correctly.** The reader took a value from its plain key,
  where Altium escapes a broken bar as `0x8E` and doubles a literal `0x8E`, so text whose
  UTF-8 bytes hold either read as mojibake or as other characters: five symbols of the
  golden, taken for damaged fixtures, among them `ꦗꦮ` read as the Yi `ꎗꎮ`. The `%UTF8%`
  twin is read first, a script's widened text folded back, and the file header's component
  list the same way, which also keeps a UI-made library with non-Latin names in its own
  order. A script's pin name keeps the bytes Altium stored for it (`name_code_page` in
  `read_schlib`).
- **A rewrite keeps the embedded-model index Altium wrote** (#555). Every write rebuilt
  `/Library/Models/Data` from a template, so a model's rotation, Z offset and checksum
  became zero, and a referenced (not embedded) model was marked embedded. Each record is
  now kept as read and written back byte for byte, and its placement and checksum follow
  the body that references the model, as Altium writes them.
- **A rewrite keeps a library's embedded fonts and layer-kind table.** Every write replaced
  `/Library/EmbeddedFonts` with an empty table, so text in a TrueType font the library
  carried (560 KB of fonts in the #555 library) fell back to a substitute in Altium, and
  replaced `/Library/LayerKindMapping` with an empty mapping, out of step with the
  mechanical layer kinds the library still declared. Both now come back as read.
- **Pad/via templates, textures and linked models survive a rewrite.** Every `PcbLib` write
  replaced `/Library/PadViaLibrary`, `/Library/Textures` and `/Library/ModelsNoEmbed` with
  empty storages and `/FileVersionInfo` with a fixed copy, so a library using pad/via
  templates, textured bodies or linked models lost them. No library in the corpus uses
  them, which kept the loss out of sight. Each now comes back as read.
- **`/Library/ComponentParamsTOC` comes back as Altium wrote it.** The per-footprint summary
  was rebuilt on every write, losing Altium's Unicode twins and writing names in
  Windows-1252 whatever the library's code page (`ČĐŽ` became `??Ž` in a Windows-1250
  library). It is replayed while the footprints still match it, and rebuilt in the
  library's own code page once one changes.
- **A special-string text keeps its `WideStrings` entry.** Altium can give `.Designator` an
  entry of its own, and a rewrite dropped it: the entry vanished and the text's index became
  -1. A text read from a library now keeps the entry it had; one built from scratch is
  written as before. Found with the library shared in #555, now the fixture
  `scripts/samples/manual/layer_kinds.PcbLib`.
- **A `SchLib` rewrite keeps the library's file header.** Every write rebuilt `FileHeader`
  from a template: a library's second font was dropped from its font table, leaving every
  text set in it (`FontID=2`, as in an older library of the reference corpus) pointing at a
  font that no longer existed; the sheet settings went back to defaults; and `Weight` was a
  constant 47 where Altium stores the number of records plus one. The header now comes
  back as read with its `Weight` counted, and its component list is rebuilt in place once a
  symbol is added, removed, renamed or re-described.
- **Compressed streams come back as Altium wrote them.** Altium compresses with stock zlib,
  and this crate's Rust compressor gave other bytes for the same content, so a rewrite
  changed every embedded image and model and, in a script-authored library, every pin-name
  entry: the same content, yet a version-controlled library showed each as changed.
  Compression now runs on stock zlib, built from its source, which reproduces every
  compressed entry of the goldens. An entry another writer compressed is kept as read while
  it still holds the same content; `read_schlib` reports such an image's as
  `image_compressed`, which `write_schlib` takes back.
- **An empty symbol description is no longer written.** Altium omits `ComponentDescription`
  from the symbol's header record and `CompDescr{i}` from the file header when the
  description is empty; a symbol built here wrote both, empty.
- **A `SchLib`'s `SectionKeys` keep Altium's order.** The map from a long symbol name to its
  storage was rebuilt in library order on every write, where Altium's order follows no
  rule the files reveal. It now goes back as read while the symbols still need the same
  entries.
- **A `PcbLib`'s `SectionKeys` are listed alphabetically**, as Altium lists them in every
  library of the corpus that has one; the writer listed them in library order.
- **A footprint's `PrimitiveGuids` keep Altium's record order.** Altium stores the records
  in an order of its own, which a rewrite sorted. The stream now goes back as read while
  it holds the same records, and is written in primitive order once one changes.

## [1.1.0] - 2026-09-25

The first feature release since 1.0.0. The server now speaks MCP over HTTP as well as
stdio, negotiates the protocol version a client asks for, and reads and writes a library
authored on a non-Western Windows in that machine's code page. Pads and vias carry their
own polygon-connect style, and the Windows binary carries a version resource. Eight new
golden fixtures pin format questions only Altium itself could answer.

### Fixed

- **A region keeps the vertices Altium wrote.** Altium stores a region vertex as a
  double in internal units, and the copper a polygon pour leaves behind sits on
  fractional ones; the reader rounded each to a whole unit, so a rewrite moved such a
  vertex by a few nanometres and the file was no longer byte-identical. The contour
  bytes as read are now replayed while they still describe the region's vertices
  (`raw_contours`), and an edited outline is written on whole units as before.
- **An older Altium's 351-byte vias read their drill-pair type.** Such a via holds a
  30-byte polygon-connect entry at @308, which moves the drill-pair byte from @312 to
  @342; the reader took the entry's first flag for it, so a through via read as
  `blind_buried_start`, and a changed drill-pair type was written into the entry. Both
  now follow the entry count @300.
- **A 3D body identifier beyond the BMP is read and written as Altium stores it.**
  Altium writes `IDENTIFIER` as UTF-16 code units, so `𠮷` is `55362,57271`; the reader
  took each number as a code point and dropped such an identifier entirely, and the
  writer emitted `134071`. Both now use code units, and the reader still accepts the
  code points earlier releases wrote.
- **A library authored on a non-Western Windows reads its text as itself.** Pad designators,
  region and body names, text without a `WideStrings` entry and names with no Unicode twin were
  read as Windows-1252, so a GBK or Windows-1250 library showed them as mojibake (`£¨0402` for
  `（0402`). The reader now detects the library's code page from footprints whose real name stands
  beside their `PATTERN` bytes, reads all ANSI text through it, and a rewrite writes through it
  again, byte-identically. A footprint copied from a library of another code page is written in
  the target's, rather than carrying bytes Altium would read as something else.

### Changed

- **The minimum Rust version is 1.88, and CI builds on it.** The manifest declared 1.75, but
  the locked dependencies have needed 1.85 to 1.88 for some time (`encoding_rs`, `clap`,
  `uuid`), so building from source on anything older already failed. A CI job now checks
  the crate on the declared version on every change, so a dependency that raises the bar
  fails there instead of passing unnoticed. Prebuilt binaries are unaffected.
- **`cfb` 0.15 from crates.io replaces the git pin.** The release carries the
  compound-file fix the pin held (reading or writing a library of n components cost
  O(n²)), along with faster sector I/O and a fix that zeroes a stream's bytes past its
  new length.

### Added

- **The MCP Streamable HTTP transport** (`--http <ADDR>`), for clients that connect to a
  URL rather than starting the server themselves. One endpoint, `/mcp`: `POST` for
  messages, answered as JSON; `DELETE` to end a session; `GET` answered 405, as the server
  pushes nothing. It binds to loopback unless a bearer token is set in
  `ALTIUM_DESIGNER_MCP_HTTP_TOKEN`, refuses browser origins that are neither local nor
  listed with `--http-allow-origin`, caps bodies at 32 MiB, handles one message at a time,
  and shares one rate limiter across sessions. A refused request's body (up to 64 KiB) is
  read before the refusal is sent, so the client sees the status rather than a reset.
  OAuth, which claude.ai in the browser and ChatGPT require, is not implemented yet.
- **MCP protocol versions 2025-06-18 and 2025-03-26** alongside 2024-11-05: `initialize`
  answers with the version the client asks for when the server speaks it.
- **A pad's or via's own polygon-connect style (`polygon_connect`).** Altium Designer 24
  sets it under Pad Stack → Thermal Relief: relief, direct or no connection, air gap,
  conductor width, 2, 4 or Auto conductors with an optional minimum distance, and a 45°
  or 90° angle. `read_pcblib` reports it and `write_pcblib` writes, changes or removes it.
  The layout was decoded from `scripts/samples/manual/thermal_relief.PcbLib`, a new
  fixture made in the AD24 UI; a via keeps the same entry, as an older Altium's
  351-byte vias show.
- **A Windows version resource on the binary**: product name, version, company and
  copyright, from `Cargo.toml` via `build.rs`, shown under Properties → Details and
  checked by the release build — the metadata code signing through SignPath Foundation
  requires. With it, **`docs/CODE_SIGNING_POLICY.md`**, the policy page their terms ask
  for, linked from the README and every release's notes.
- **`scripts/samples/manual/footprint_link.SchLib`**, a footprint link added in the Altium
  Designer 24 UI. It corrects the format documentation: that route writes no
  `IntegratedModel`/`DatabaseModel` flags — those come with a component taken from an
  integrated library — and it stores the dialog's status line as the link's description.
- **Fixtures for evidence AD24's scripting cannot produce**:
  `scripts/samples/manual/plane_and_via.PcbLib` (Direct and No Connect power-plane pads,
  351-byte vias) and `intlib_link.SchLib` (a footprint link carrying
  `IntegratedModel`/`DatabaseModel`), records copied from the maintainer's own Altium
  library; and `cavity.PcbLib`, a region cavity height scripted by
  `scripts/altium/probe/CavityProbe.pas`.
- **`scripts/samples/manual/subpoly.PcbLib`**, the two copper regions a polygon pour
  splits into, pasted into a library from a PCB document: the only route to a
  non-default `SUBPOLYINDEX`, since the library editor has no polygon pour and
  `IPCB_Region` carries no `SubPolyIndex` for a script.
- **`scripts/samples/manual/wide.PcbLib`**, text and body identifiers beyond U+00FF and
  beyond the BMP, scripted in Altium Designer 24 by `scripts/altium/probe/WideProbe.pas`
  with character literals, which the script engine keeps as UTF-16 where a string
  literal is widened; it round-trips byte-identically.
- **`scripts/samples/manual/region_hole.PcbLib`**, a footprint whose copper region has a hole,
  scripted in Altium Designer 24 by the committed `scripts/altium/probe/RegionHoleProbe.pas`
  through `GeometricPolygon.AddContourIsHole`, with a test that pins the outline and the hole;
  it round-trips byte-identically. `scripts/Watch-AltiumDialog.ps1` takes `-ResponseFile` so a
  probe can be watched on its own response file.
- **`scripts/altium/probe/NetProbe.pas`**, the evidence that a library region cannot carry
  a net: Altium accepts one in memory, but the saved region has no `NET` key and no net
  index, so the coverage row is marked structurally absent rather than untested.

## [1.0.5] - 2026-09-18

### Fixed

- **Altium Designer 21 shows the real name of a new, renamed or copied footprint outside
  ASCII** (#516). AD21 displays a footprint's name from the ANSI bytes of its name block,
  `PATTERN` and `Library/Data` entry, decoded through the machine's code page, and never reads
  the `UNICODE__PATTERN` twin 1.0.4 relied on, so `CANARY*X/（0402）×` still showed as
  `CANARY*X/锛?402锛壝?` on a GBK machine. Those bytes, the description and the `SectionKeys`
  strings are now written in the server's ANSI code page — the system's on Windows, which is
  the Altium machine's; Windows-1252 elsewhere — with `?` for what the page cannot hold, exactly
  as Altium writes them; the twins and the real-name storage stay. A name past the 31-unit cap is
  stored under those bytes cut at 31 and read back through the code page, as Altium derives it.

### Added

- **`ansi_code_page`** in the config file and **`--ansi-code-page`** on the command line, for
  a server that writes libraries for an Altium on a machine with another system locale.

## [1.0.4] - 2026-09-16

### Fixed

- **A rewrite keeps every footprint parameter Altium wrote.** The writer emitted a fixed
  five-key `Parameters` block, so an Altium-authored footprint lost its real `HEIGHT`, its item
  and revision GUIDs, a UI-authored `AREA` and its Unicode twins on every rewrite. The height is
  now modelled (`height`, in mm) and every other key is carried in order and replayed byte for
  byte; `manual/identifier.PcbLib`, `pipe.PcbLib` and `i18n4.PcbLib` round-trip byte-identically.
- **A footprint named outside Windows-1252 is written the way Altium writes it** (#516): the
  name's UTF-16 code units in a `UNICODE__PATTERN` twin, the description's likewise,
  `UNICODE=EXISTS` at both ends of the block, and the storage under the real name when it fits
  the 31-unit cap — so Altium Designer shows `CANARY*X/（0402）×` rather than
  `CANARY*X/锛?402锛壝?` and finds the footprint. The reader takes such names and descriptions
  from the twins, so a name Altium wrote as `?` husks reads as its real text.

### Changed

- **The release job survives a GitHub incident.** The draft is created empty, each
  asset is uploaded with retries, and a re-run of the failed job completes the draft
  an earlier attempt left instead of failing on it; on 2026-09-13 three attempts had
  each died on a different 5xx.
- **Three tool descriptions say what the schema alone does not.** `update_component` now
  states that the object replaces the stored component wholesale and keeps its position,
  how a different `name` renames and when it is refused, what `dry_run` and a real run
  report, and which sibling tool fits a whole library, a bulk change, one primitive or a
  rename alone; `read_pcblib` and `read_schlib` say when `get_component`,
  `search_components` or `list_components` is the better call, what `compact` omits and
  what the paging fields report.

### Added

- **`scripts/release/review-draft.sh` and `publish-draft.sh`**, the hard-checking
  draft review and the guarded publish that `docs/RELEASING.md` steps 8 and 9 now
  run, with the recovery from a GitHub incident written into the runbook.
- **`height`, `additional_parameters` and `param_key_order` on a footprint** in `read_pcblib`,
  `get_component`, `write_pcblib`, `update_component` and `export_library`, mirroring the carriers
  bodies and regions already have; a library this server wrote reports the two carriers as
  nothing.
- **`scripts/samples/manual/i18n4.PcbLib`**, a footprint library authored in the Altium
  Designer 24 UI with four names outside Windows-1252, and the tests that pin what Altium
  writes for them: the ANSI form with `?` for every character the code page cannot hold in
  `PATTERN`, `Library/Data` and `SectionKeys`, the real text as decimal UTF-16 code units in
  `UNICODE__PATTERN` and `UNICODE__DESCRIPTION`, a real Unicode storage name within the
  31-unit cap and the ANSI form cut at 31 beyond it. `docs/PCBLIB_FORMAT.md` documents the
  convention, which a PcbLib follows instead of the SchLib's `%UTF8%` twins.

## [1.0.3] - 2026-09-13

### Changed

- **A component may be named with `/ \ : * ? " < > |`.** Altium itself names footprints
  `EC10*10.5` and `L1210/3225`, so create, copy, rename, update and import no longer refuse
  such a name; only an empty name or an ASCII control character is. The storage name is
  sanitised on save exactly as Altium does (below), and the full name travels in
  PATTERN/LIBREFERENCE as before.

### Fixed

- **A rewritten `PcbLib` keeps every footprint where Altium looks for it**
  ([#507](https://github.com/embedded-society/altium-designer-mcp/issues/507), second part —
  the reporter's retest of 1.0.2). Altium finds a short footprint by re-deriving its storage
  name from the real name and a long one through `SectionKeys`; a rewrite derived every
  storage name afresh by a weaker rule, so 33 storages an AD21 library kept as `EC6_5.4`
  came back as `EC6*5.4`, three names authored on a Chinese locale came back double-encoded,
  and Altium Designer 21 could not load any of them; the reference goldens, authored on a
  Windows-1250 machine, had their Cyrillic footprint's storage renamed the same way on every
  rewrite. Footprints and symbols now carry the storage they were read from (`storage_name`,
  a fidelity carrier like `guid`) and are written back under it; only a new, renamed or
  copied component gets a derived name, and that derivation now maps `*` to `_` as Altium
  does (proven byte for byte against the AD21 stream the reporter supplied, now a fixture
  under `scripts/samples/section_keys/`). `SectionKeys` lists exactly what Altium lists:
  names of 31 characters or more, a 31-character name as an identity pair, nothing shorter.
  `Library/Data` now lists every footprint's full name, as Altium does, where a name past
  the cap used to be listed truncated. Both readers now order components by the names they
  declare, so a footprint or symbol named outside Windows-1252 keeps the library's own order
  instead of being appended in storage order — the golden symbol library's `list_components`
  now follows its header for every readable name.

## [1.0.2] - 2026-09-12

### Added

- **A `Dockerfile`.** `docker build -t altium-designer-mcp .` produces the same
  `--locked` release build as the published binaries on a minimal Debian image,
  running unprivileged with the mounted `/libraries` folder as its whole
  allow-list — for a Linux box, a NAS or a CI job that generates libraries into
  a mounted folder. The builder's Rust tag is held to `rust-toolchain.toml` by
  the same guard as the workflows, and Dependabot tracks the base images.

### Changed

- **Five tool descriptions now say when to use them and what they do to the file.**
  `manage_schlib_parameters`, `manage_schlib_footprints`, `compare_components`,
  `export_library` and `render_symbol` — the five that Glama's Tool Definition
  Quality review scored lowest — gain the guidance that review found missing: which
  sibling tool to use instead and when, the `.bak` backup every change takes, the
  case-insensitive name matching and the set/add refusals, that an export is
  returned rather than written, and what each reply contains. `docs/TOOLS.md`
  regenerated.
- **MCP Registry description.** The listing now reads "File I/O and
  primitive-placement tools so AI assistants can create and manage Altium
  libraries.", the same message as the README and the Glama listing, within the
  registry's 100-character cap. Takes effect with this release's registry publish.

### Fixed

- **A `PcbLib` with a footprint name past the 31-character storage cap opens in Altium
  again after any edit** ([#507](https://github.com/embedded-society/altium-designer-mcp/issues/507)).
  Such a footprint is stored under its truncated name and the root `SectionKeys` stream maps
  the real name to it. The writer emitted that stream in the `SchLib` text layout; Altium's
  `PcbLib` layout is binary — a count, then a string block for each name and each storage
  name — as every Altium-authored library in the reference corpus shows and AltiumSharp reads,
  so Altium Designer 21 answered `Stream Read Error` and could not resolve the mapped
  footprints after `update_pad`, `update_component`, `rename_component`, `copy_component`,
  `delete_component` or any other write. The writer now emits the binary layout, reproducing
  Altium's own stream byte for byte for the same names. The reader now parses the stream too:
  `Library/Data` lists footprints by their full names, so a long-named footprint was never
  matched to its truncated storage and was appended after the others in hash order with a
  warning — it now keeps its authored place, also in a library saved by an earlier release
  (the text layout is still read) or one with no stream at all (the cap rule applies).
  `docs/PCBLIB_FORMAT.md` documents the layout.
- **Dependabot can evaluate the repository's Python dependency files again.**
  A placeholder `requirements.txt` in the Altium generator directory (whose
  scripts need only the standard library) read `TODO: fill out this`, which
  Dependabot parsed as an invalid requirement and gave up on the whole
  ecosystem. The file is removed; the readability oracle's pinned
  requirements are the only Python dependencies.

## [1.0.1] - 2026-09-02

### Added

- **Every tool carries MCP annotations.** `tools/list` now gives each tool a
  `title` and `annotations` (`readOnlyHint`, `destructiveHint`,
  `openWorldHint`), derived from the same mutating-tool classification the
  rate limiter and audit log use — so a client knows before calling which of
  the 34 tools change files. `docs/TOOLS.md` shows the same marker per tool.
- **A privacy policy, and an icon on the Claude Desktop extension.** README
  gains a Privacy Policy section (the server collects nothing and never
  touches the network); the extension manifest links to it and carries the
  Embedded Society crest as its icon — both prerequisites for directory
  listings.
- **Every published release is listed in the official MCP Registry.** A
  workflow runs when a release goes public (or by hand for a tag), stamps
  `server.json` with the version and the bundle's SHA-256 re-derived from the
  release asset, and publishes it as
  `io.github.embedded-society/altium-designer-mcp` over GitHub's OIDC token —
  the registry the MCP clients' server browsers read.

## [1.0.0] - 2026-09-02

The first stable release. `altium-designer-mcp` reads and writes Altium Designer
`.PcbLib` and `.SchLib` libraries the way Altium does: every record layout is
verified against libraries authored by Altium Designer 24 and opened there again,
and a library read and written back comes out byte-identical. It exposes 34 tools
over MCP, wires into every MCP client we know of, and installs into Claude Desktop
with one click. From here on the tool interface — argument names, accepted values
and result shapes — follows semantic versioning: a change that breaks a caller
means a new major version.

### Added

- **Claude Desktop one-click extension.** Every release now ships
  `altium-designer-mcp.mcpb` — and the identical bundle as
  `altium-designer-mcp.dxt`, the format's old name, so older Claude Desktop
  builds install it too (pattern from
  [coffeenmusic/altium-mcp](https://github.com/coffeenmusic/altium-mcp)).
  One bundle carries the binary for macOS, Windows and Linux; installing it
  asks for your library folders and passes them to the server as `--allow`
  grants, so no config file or JSON editing is needed. The bundle is packed
  and schema-validated by the official MCPB CLI in the release workflow,
  which also unpacks it again and speaks MCP to the bundled binary, and it
  is checksummed and provenance-attested like every other artefact.
- **`--allow <DIR>` grants on the command line.** Repeatable; adds to the
  config file's `allowed_paths`, and works with no config file at all — the
  other settings then take their defaults. A config file that is named but
  missing, unreadable or invalid still fails loudly.
- **Four more golden-fixture gaps closed with AD24-authored evidence.** The
  regenerated goldens now carry a pin in an alternate display mode
  (`DISPMODE` — the pin-record byte), a graphically locked pin (`LOCKFLAGS`
  — flag bit 0x40), a dashed rectangle (`SHAPESTYLE` — persists as
  `LineStyleExt` between `Corner.Y` and `LineWidth`, and the writer now
  places it there), and an extruded body whose outline is off-grid by raw
  internal units (`BODYPREC` — AD24 keeps the exact units, and so does the
  reader). The `TEXT_SPECIAL` inverted rectangle is now authored at an
  explicit 120×70 mil: AD computes the size lazily from the rendered extent,
  and a headless save caught it at 0. All validated from Altium's side via
  `Verify-Libraries.ps1 -Expect`.
- **The on-site Altium harness asserts what Altium resolves, not just that a
  file opens.** `AltiumVerify.pas` now reports per-component primitive counts
  (all 8 PcbLib primitive kinds, all 16 SchLib record kinds) through the
  bridge; `Verify-Libraries.ps1 -Expect <json>` holds a library to an
  expectations file (component names as a set, counts matched by name — Altium
  iterates in its own shortlex order); and `Verify-RoundTrip.ps1` additionally
  asserts every server-written footprint's pads and symbol's pin and rectangle
  from Altium's side. `scripts/samples/golden_expectations.json` pins the two
  goldens — validated against AD24, all 25 footprints and 88 symbols — and
  `tests/golden_expectations.rs` keeps it in step with the reader. Verified in
  passing: Altium's component iterator skips a hidden `Comment` parameter but
  yields hidden user parameters.

### Fixed

- **A `rounded_rectangle` in a `top_middle_bottom` stack's `per_layer_shapes`
  is refused, not degraded.** The rounding lives in per-layer corner-radius
  bytes that only a `full_stack` pad's block stores, so a TMB slot was
  written as plain round and read back changed without a word. Both the
  tool layer and the writer now refuse it, naming the pad, the entry and
  the rule.
- **A pad or via stack the record cannot store is refused, not quietly
  mended.** A `per_layer_shapes` entry that was not a shape became round; a
  corner radius outside 0-100 — the pad's own or a per-layer one — became
  none; a malformed `per_layer_sizes` / `per_layer_offsets` entry became a
  zero-size layer; an entry count that did not match the stack mode had the
  missing layers filled from the pad's main size and the extras ignored; and
  per-layer arrays on a `simple` pad, or `per_layer_diameters` on a `simple`
  via, were ignored altogether. Each is now refused, naming the pad or via,
  the array and the entry, and the rule: 3 entries `[top, mid, bottom]` for
  `top_middle_bottom`, 32 for `full_stack` (offsets and radii on a full stack
  only), 32 diameters for a stacked via. The via schema's claim that
  `top_middle_bottom` takes 3 diameters was wrong: Altium stores 32 for
  either stacked mode.
- **A value of the wrong JSON type is refused, not silently defaulted.**
  Every tool call is now type-checked against the tool's own schema, however
  deeply the value sits: `"filled": "true"` or `"width": "1.5"` used to read as
  absent and take the default, so a footprint came out with the wrong pad size
  and nobody was told. The error names the value by its path.
- **`read_pcblib` / `read_schlib` resolve `component_name` like every other
  tool, and say when it is not there.** The filter compared names
  case-sensitively — the one place that did — so `"lm358"` for `LM358`, or
  any misspelling, came back as an empty success with `returned_count: 0`
  and no word of why. Both now resolve the name regardless of case and
  answer with the spelling on file, and a name the library does not hold is
  an error naming the available components — the same words `get_component`
  and `update_component` use.
- **Every tool that looks up a component reports a miss the same way.**
  Seventeen lookups used six wordings — `Symbol 'X' not found in library`,
  `Footprint 'X' not found. Available: ["A", "B"]`, `Source component 'X'
  not found`, a five-name "include" hint — and most named nothing of what
  the library holds. All of them now say
  `Component 'X' not found in library. Available: A, B, C ... and N more`
  (`compare_components` names the file it searched, the cross-library
  tools the source library).
- **`update_component` is type-checked as thoroughly as `write_pcblib` /
  `write_schlib`, and every key the tools accept is in `tools/list`.** The
  tool's `footprint` and `symbol` were untyped objects, so the check above
  never reached inside them; and some forty keys the parsers accept were
  missing from the write schemas — the read-modify-write carriers (`guid`,
  `raw_params`, `primitive_order`, `header_params`, `extra_streams`,
  `raw_layer_id`, …), the barcode text fields, a via's diameter stack and
  bottom-face mask expansion, the universal display flags on beziers and
  elliptical arcs, the `vertices` and `hidden` aliases. One footprint schema
  and one symbol schema now serve both tools, a test pins them to the parsers'
  allow-lists key for key, and `pads` / `pins` are no longer claimed as
  required: neither tool ever required them, and a logo footprint or a power
  symbol legitimately has none.
- **A description the Altium 365 library importer would refuse is reported
  before the import fails.** That importer turns away a component whose
  description exceeds 256 characters, naming neither the library nor the
  component; Altium Designer itself opens and reads such a library whole. So
  a longer footprint, symbol or footprint-link description is written as
  asked, and every write, `validate_library` and the post-write validation of
  every mutating tool report a warning that names the component and says by
  how many characters to shorten it.
- **A whole float reaches the tool as the integer it is; a page is asked
  for with a usable `limit` and `offset`.** The argument check accepts
  `2.0` wherever an integer is expected, as JSON Schema requires, but every
  handler then read the field as an integer, got nothing, and took the
  default — `"limit": 2.0` returned everything, `"corner_radius_percent":
  25.0` wrote no radius. Whole floats are now rewritten to integers at
  dispatch, under every integer-typed field the schemas describe (a float
  beyond 2^53 is refused as no integer). And `limit: 0` (a page that never
  advances), a negative `limit` or `offset` (read as absent) are refused by
  name on `read_pcblib`, `read_schlib`, `list_components` and
  `list_step_models`.
- **An integer outside the range its field can hold is refused, not read as
  absent.** A negative `net_index`, a `font_id` of 0, a `line_width` of 300,
  an `owner_part_id` below -1: each was read by a handler expecting an
  unsigned byte or word, got nothing, and took the default. Every integer
  argument now states its range in the schema (`tools/list` and
  `docs/TOOLS.md` show it) and the dispatch check refuses a value outside
  it by path — `Argument 'symbols[0].labels[0].font_id' must be between 1
  and 255, got 0`. A test holds every integer field to stating its floor.
- **An empty `filepath` is refused as empty.** It was reported as "cannot
  create a file at the filesystem root" — the message for a path with no
  parent directory, which an empty path also happens to lack.
- **A GUID the writer cannot encode is refused, not silently dropped or
  replaced.** A primitive's or footprint's `guid` that was not 32 hex digits
  vanished from the file's identity stream without a word, and a pad's
  `identity_guid` / `identity_guid_b` was quietly swapped for a fresh random
  one. Each is now refused by record and key — `Pad '1' identity_guid
  'not-a-guid' is not a GUID ({XXXXXXXX-XXXX-XXXX-XXXX-XXXXXXXXXXXX})` —
  while any spelling of the 32 hex digits is kept as given. A component body
  on a layer the model does not know is likewise refused instead of being
  placed on Top 3D Body, and a body that cannot be built is named by index
  like every other primitive.
- **A `|` in a text field is refused, not written to come back cut.** Altium's
  records are pipe-delimited with no escape, so a description, parameter,
  label, region name or any other record text containing `|` was written
  and then read back — by this reader and by Altium alike — cut at that
  point. Altium's own editors set the rule (the schematic editor stores a
  `|` as `¦`, U+00A6; the PCB editor writes it raw and reads it back cut),
  so both writers and every mutating tool refuse it by field — before any
  backup is made — naming the substitute for schematic text. Strings kept in binary fields — a pad
  designator, a PCB text's string, a pin's name and designator — may carry
  one.
- **A font name longer than a Windows face name is refused, not written
  cut short.** A text's `font_name` or `barcode_font_name` past 31 UTF-16
  units — all the record's field holds — was truncated on write without a
  word; it is now refused by field with its length.
- **A path that is neither a `.PcbLib` nor a `.SchLib` is refused in one
  voice.** Eighteen tools said it six ways (`Unknown file type`,
  `Unsupported file type: .csv`, `File has no extension`, …); all now say
  `Unsupported file type '.csv' for 'Parts.csv': expected .PcbLib or
  .SchLib`, and a path without an extension says so.
- **A solid symbol body no longer paints over the pin names inside it.**
  `write_schlib` recorded the order it happened to parse its input in — pins
  before rectangles — and replayed that as if it were an authoring order, so a
  `"filled": true` body went out after the pins and hid their names. Symbols
  authored from JSON now take the canonical write order, which leads with the
  body graphics. An explicit `primitive_order` (as `read_schlib` echoes for a
  read-modify-write) still overrides it, unchanged.
- **Saving a library is about 40× faster, opening one about 6×.** Both
  writers serialised straight into an unbuffered file, and a compound-file
  writer rewrites its sector and directory tables constantly — a disk round
  trip each time; the readers seeked through an unbuffered file the same way.
  A library is now built in memory and written once, and read into memory
  before it is parsed; the bytes are identical.
- **Reading and writing a library now scale linearly with its size.** The
  compound-file crate rebuilt the whole mini-stream chain on every access to
  a small stream and walked an unbalanced directory tree on every path
  lookup, so a library of `n` components cost a term in `n²`: 500 footprints
  opened in 135 ms where 50 took 4 ms. Both are fixed in a patched `cfb`
  the build pins until the fix is released upstream; 500 footprints now open
  in 20 ms, and the bytes written are identical.
- The performance tests assert what they can prove: that saving and opening
  scale linearly with library size (the accidental-quadratic guard, valid in
  any build), and absolute bounds only in an optimised build, which CI now
  runs. A wall-clock bound on a debug build measured the machine, not the
  code, and failed on a slow one.
- The old `docs/CLAUDE_CODE_GUIDE.md` and `docs/ANTIGRAVITY_GUIDE.md` addresses,
  still linked from search results and MCP directories, point at the merged
  `docs/CLIENT_SETUP.md` instead of a missing page.

## [0.2.0] - 2026-08-24

Everything in this release is the result of one campaign: hold the library
files we write to exactly what Altium itself writes, and refuse — rather than
quietly reinterpret — anything a caller gets wrong.

### Added

- **IEEE symbol support** (`RECORD=3`): the 35 schematic decorations Altium
  places from its IEEE toolbar, read, written and rendered.
- **`validate_library` checks 3D-model integrity**: a component body pointing at
  a model the library does not hold is an error, an embedded model no body
  references is a warning, in both formats.
- **A mutation-fidelity suite**: every mutating tool is held to leaving the
  components it did not touch byte-identical, and export→import and merge are
  held to reproducing the library byte-for-byte.
- **Corpus verification**: the round-trip suite can be pointed at a directory of
  real, Altium-authored libraries (`ALTIUM_CORPUS_DIR`) and holds every one of
  them byte-identical through a read-write cycle.
- **Layer names in any spelling**: every tool that takes a layer accepts Altium's
  own name (`Top Overlay`), the camel-case form (`TopOverlay`), any case, and
  either separator.
- **Documentation**: `docs/CLIENT_SETUP.md` (verified wiring for 17 MCP clients)
  and `docs/USAGE.md` (client-neutral workflows), a documentation index in the
  README, and link checking in CI.

### Changed

- **Breaking — a symbol's `text` array is now `ieee_symbols`.** What the format
  calls `RECORD=3` is an IEEE symbol, not a text annotation; free text on a
  symbol has always been the `label` record. Symbols that carried `text` should
  use `labels`.
- **Breaking — `read_pcblib` and `read_schlib` return the component's own JSON
  shape**, the same shape `write_*` accepts and `export_library` emits, with
  empty lists omitted. A read now replays through a write byte-for-byte.
- **Breaking — `export_library`'s CSV carries one count column per primitive
  kind**, replacing the previous partial column set.
- **An unrecognised value is refused, not defaulted.** Unknown tool arguments,
  unknown JSON keys, malformed records and unrecognised enum values (pad shape,
  hole shape, mask-expansion mode, stack mode, pin orientation and electrical
  type, text justification, region kind, layer names) are reported, naming the
  field and the accepted values. Previously a typo silently produced the default
  and the caller was told nothing.
- **Component names resolve the way the file does — regardless of case.** Two
  names differing only in case are one component to Altium and to the OLE
  directory, so every tool that creates one refuses the collision, naming the
  spelling on file; naming an existing component in another case never re-spells
  it.
- Tool descriptions and `docs/TOOLS.md` state what each tool reports and which
  fidelity-carrying fields it round-trips.

### Fixed

- **Round-trip fidelity.** Non-ASCII text grew a byte on every save (`WideStrings`
  are UTF-16 code units, not UTF-8 bytes); schematic records lost keys the reader
  had no field for; saves invented identities and reordered symbols, so two saves
  of one library differed. Every record is now replayed as read, and a save is
  deterministic.
- **Data that lived outside the component record was dropped**: embedded 3D
  models on merge and on export→import, external STEP references on write, and
  a footprint's models on a compact-mode read.
- **Reports that omitted primitive kinds.** `diff_libraries`, `compare_components`,
  `validate_library`, `extract_style`, `export_library`'s CSV, `list_components`
  and both ASCII renderers each covered only some kinds; all now walk the kind
  enums, so a kind cannot be missing from a report.
- **In-place edits overridden by sibling data**: a stacked pad's size or shape
  edit and a via's diameter edit did not reach the per-layer tables Altium
  actually draws from, and a primitive moved to another layer kept the byte or
  token naming the old one.
- **List edits that moved unrelated records**: deleting a parameter or a 3D body
  left the component's recorded primitive order one slot long, moving every
  later record.
- **Crashes and unsafe recovery**: a component name containing `:` panicked the
  process; a panicking tool now answers with an error instead of killing the
  server; `restore_backup` snapshots the current file and writes atomically.
- **Identity duplication**: a copied component carried its source's GUIDs and
  unique IDs.
- **Altium-specific storage details**: Mechanical 17–32 layers, region and body
  layer tokens, pad flag bits, the two forms of a non-embedded STEP reference,
  parameter key order, and non-ASCII pin names, all now stored the way Altium
  stores them.
- **Coordinates outside the safe range** are refused for every primitive kind
  before writing, rather than saturating silently in the file.

### Removed

- `docs/COVERAGE_AUDIT.md` and the two per-client setup guides, folded into the
  coverage map beside the samples and into `docs/CLIENT_SETUP.md`.

## [0.1.0] - 2026-08-18

An MCP server that gives AI assistants file I/O and primitive-placement tools
for Altium Designer `.PcbLib` (footprint) and `.SchLib` (symbol) libraries.

### Added

- **34 MCP tools** covering read/write, inspect/visualise (ASCII previews, style
  extraction), compare/diff, edit-in-place (component/pad/primitive updates, batch
  operations), component management (copy/rename/merge/reorder, cross-library),
  library operations (validate/repair, JSON/CSV export + import, `.LibPkg` project
  generation, embedded STEP extraction) and automatic timestamped backups with
  restore. See `docs/TOOLS.md` for the full generated reference.
- **PcbLib**: all eight footprint primitives (Pad, Via, Track, Arc, Region, Text,
  Fill, ComponentBody) modelled byte-identically to Altium's own output, including
  pad stacks and slot holes, thermal-relief/power-plane connection, solder/paste
  mask control, TrueType/barcode/inverted text, region kinds, embedded STEP models
  and 3D body handling.
- **SchLib**: every record type that occurs in a real symbol library — pins (with
  swap groups, symbol decorations and auxiliary streams), all graphic shapes
  (rectangles, rounded rectangles, lines, polylines, polygons, arcs, elliptical
  arcs, ellipses, pies, Béziers), images (including embedded image bytes in the
  `/Storage` stream), text frames, labels, text, parameters and footprint links —
  with fractional (off-grid) coordinate support and multi-part/display-mode symbols.
- **Safety**: path confinement to configured `allowed_paths`, path-sanitised error
  messages, automatic pre-mutation backups (5 retained), dry-run previews, token-
  bucket rate limiting on mutating tools and an optional append-only audit log.
- **Verification**: a strict independent Altium-readability oracle (pyaltiumlib) in
  CI, Altium-authored golden fixtures with exact assertions, byte-identity tests
  against captured Altium templates, and no-panic property tests over hostile input.
