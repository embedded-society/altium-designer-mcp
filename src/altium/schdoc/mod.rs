//! Schematic document (`.SchDoc`) writing.
//!
//! # File format
//!
//! A `.SchDoc` is an OLE compound file with three streams:
//!
//! - `FileHeader`: every object of the sheet, as text records framed like a
//!   `SchLib` data stream (`[u24 length][u8 flags][text + NUL]`). The first
//!   is the header (`|HEADER=Protel for Windows - Schematic Capture Binary
//!   File Version 5.0|Weight=<records>|MinorVersion=…|UniqueID=…`); then
//!   record 0, the sheet (`RECORD=31`: font table, size, grids); then every
//!   other object, depth first. A child names its owner by its position in
//!   this list (`OwnerIndex`, counted from the sheet record as 0).
//! - `Storage`: embedded images; here only its header (`|HEADER=Icon
//!   storage`), as no image is written.
//! - `Additional`: harness objects (connectors, their entries and type
//!   labels, signal harnesses), numbered on their own but sharing the
//!   sheet's `IndexInSheet` sequence with `FileHeader` (`SCHDOC-FORMAT`
//!   §2.4, §5.3).
//!
//! Coordinates are in DXP units (10 mil) with `_Frac` companions, y up,
//! origin at the sheet's bottom left, as in a `SchLib`.
//!
//! References: `vadmium/python-altium` `format.md` (record list and fields),
//! `issus/AltiumSharp` (`OriginalCircuit.Altium` 2.x: `SchDocWriter`,
//! `SchDocRecords`, `SchComponentPlacement`; key order and the values
//! Altium gives a new sheet and a placed part). See issue #648.

pub mod document;
pub mod netlist;
pub mod place;
pub mod project;
pub mod read;
pub mod record;

use std::path::Path;

pub use document::{Document, NewGroup, Place};
pub use place::{FontMap, PlacedPin, Placement, Transform};
pub use record::{Raw, Record, RAW_PER_UNIT};

use crate::altium::schlib::{SchLib, Symbol};
use crate::altium::{AltiumError, AltiumResult};

/// The `HEADER` value of a schematic document's `FileHeader` and
/// `Additional` streams.
pub const FILE_HEADER: &str = "Protel for Windows - Schematic Capture Binary File Version 5.0";

/// The parameters Altium Designer gives every new sheet, in its order.
///
/// They are hidden, with no value (`*`), their names read-only. A title
/// block shows them; a sheet's own values (Title, Revision, …) take their
/// place.
pub const STANDARD_PARAMETERS: &[&str] = &[
    "CurrentTime",
    "CurrentDate",
    "Time",
    "Date",
    "DocumentFullPathAndName",
    "DocumentName",
    "ModifiedDate",
    "ApprovedBy",
    "CheckedBy",
    "Author",
    "CompanyName",
    "DrawnBy",
    "Engineer",
    "Organization",
    "Address1",
    "Address2",
    "Address3",
    "Address4",
    "Title",
    "DocumentNumber",
    "Revision",
    "SheetNumber",
    "SheetTotal",
    "Rule",
    "ImagePath",
    "ProjectName",
    "Application_BuildNumber",
];

/// A font of the sheet's font table.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)] // the font flags Altium stores
pub struct Font {
    /// Face name.
    pub name: String,
    /// Size (line spacing, in points as Altium shows it).
    pub size: i64,
    /// Rotation (0 or 90).
    pub rotation: i64,
    /// Bold.
    pub bold: bool,
    /// Italic.
    pub italic: bool,
    /// Underlined.
    pub underline: bool,
    /// Struck out.
    pub strikeout: bool,
}

impl Default for Font {
    /// Altium's system font: Times New Roman 10.
    fn default() -> Self {
        Self {
            name: "Times New Roman".to_string(),
            size: 10,
            rotation: 0,
            bold: false,
            italic: false,
            underline: false,
            strikeout: false,
        }
    }
}

impl Font {
    /// A font table (`FontIdCount`, `Size1`, `FontName1`, …) read from a
    /// header's segments; index 0 is font id 1. A header with no table
    /// gives the system font alone.
    #[must_use]
    pub fn read_table(segments: &[String]) -> Vec<Self> {
        let pairs: Record = segments
            .iter()
            .map(|s| {
                s.split_once('=').map_or_else(
                    || (s.clone(), String::new()),
                    |(k, v)| (k.to_string(), v.to_string()),
                )
            })
            .collect();
        let count = record::get_int(&pairs, "FontIdCount");
        if count <= 0 {
            return vec![Self::default()];
        }
        (1..=count)
            .map(|n| Self {
                name: record::get(&pairs, &format!("FontName{n}"))
                    .unwrap_or("Times New Roman")
                    .to_string(),
                size: match record::get_int(&pairs, &format!("Size{n}")) {
                    0 => 10,
                    size => size,
                },
                rotation: record::get_int(&pairs, &format!("Rotation{n}")),
                bold: record::get_bool(&pairs, &format!("Bold{n}")),
                italic: record::get_bool(&pairs, &format!("Italic{n}")),
                underline: record::get_bool(&pairs, &format!("Underline{n}")),
                strikeout: record::get_bool(&pairs, &format!("StrikeOut{n}")),
            })
            .collect()
    }

    pub(crate) fn push_to(&self, r: &mut Record, n: usize) {
        record::push(r, &format!("Size{n}"), &self.size.to_string());
        record::push_int(r, &format!("Rotation{n}"), self.rotation);
        for (set, key) in [
            (self.italic, "Italic"),
            (self.bold, "Bold"),
            (self.underline, "Underline"),
            (self.strikeout, "StrikeOut"),
        ] {
            if set {
                record::push(r, &format!("{key}{n}"), "T");
            }
        }
        record::push_text(r, &format!("FontName{n}"), &self.name);
    }
}

/// The standard sheet sizes Altium offers (`SheetStyle`), with the drawing
/// area of each in DXP units, landscape (python-altium `format.md`).
pub const SHEET_STYLES: &[(&str, i64, i64)] = &[
    ("A4", 1150, 760),
    ("A3", 1550, 1110),
    ("A2", 2230, 1570),
    ("A1", 3150, 2230),
    ("A0", 4460, 3150),
    ("A", 950, 750),
    ("B", 1500, 950),
    ("C", 2000, 1500),
    ("D", 3200, 2000),
    ("E", 4200, 3200),
    ("Letter", 1100, 850),
    ("Legal", 1400, 850),
    ("Tabloid", 1700, 1100),
    ("OrCAD A", 990, 790),
    ("OrCAD B", 1540, 990),
    ("OrCAD C", 2060, 1560),
    ("OrCAD D", 3260, 2060),
    ("OrCAD E", 4280, 3280),
];

/// The sheet's own settings (record 0).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SheetSettings {
    /// A standard size (index into [`SHEET_STYLES`]), or `None` for custom.
    pub style: Option<usize>,
    /// Custom width and height in raw units (used when `style` is `None`).
    pub custom_size: (Raw, Raw),
    /// Portrait instead of landscape (standard sizes only).
    pub portrait: bool,
    /// Snap grid, DXP units.
    pub snap_grid: i64,
    /// Visible grid, DXP units.
    pub visible_grid: i64,
    /// Border on.
    pub border: bool,
    /// Title block on.
    pub title_block: bool,
}

impl Default for SheetSettings {
    /// An A4 landscape sheet with 100 mil grids, border and title block.
    fn default() -> Self {
        Self {
            style: Some(0),
            custom_size: (1500 * RAW_PER_UNIT, 950 * RAW_PER_UNIT),
            portrait: false,
            snap_grid: 10,
            visible_grid: 10,
            border: true,
            title_block: true,
        }
    }
}

impl SheetSettings {
    /// The drawing area, width and height in raw units.
    #[must_use]
    pub fn area(&self) -> (Raw, Raw) {
        match self.style.and_then(|i| SHEET_STYLES.get(i)) {
            Some(&(_, w, h)) if self.portrait => (h * RAW_PER_UNIT, w * RAW_PER_UNIT),
            Some(&(_, w, h)) => (w * RAW_PER_UNIT, h * RAW_PER_UNIT),
            None => self.custom_size,
        }
    }
}

/// Power-port styles, in Altium's order (its `Style` value).
pub const POWER_STYLES: &[&str] = &[
    "circle",
    "arrow",
    "bar",
    "wave",
    "power_ground",
    "signal_ground",
    "earth",
    "gost_arrow",
    "gost_power_ground",
    "gost_earth",
    "gost_bar",
];

/// Altium's default colours (BGR), as it gives each new object.
pub mod colour {
    /// Wires, net labels, labels and designators: navy.
    pub const WIRE: u32 = 0x0080_0000;
    /// Power ports, junctions and ports: dark red.
    pub const POWER: u32 = 0x0000_0080;
    /// No-ERC markers: red.
    pub const NO_ERC: u32 = 0x0000_00FF;
    /// A port's fill: light yellow.
    pub const PORT_FILL: u32 = 0x0080_FFFF;
    /// Sheet graphics (lines, rectangles): blue.
    pub const GRAPHIC: u32 = 0x00FF_0000;
    /// A text frame's or rectangle's fill when none is given: white.
    pub const FRAME_FILL: u32 = 0x00FF_FFFF;
    /// Off-sheet connectors: red.
    pub const OFF_SHEET: u32 = 0x0000_00FF;
    /// A sheet symbol's fill: light green.
    pub const SHEET_SYMBOL_FILL: u32 = 0x0080_FF80;
    /// A harness connector's border.
    pub const HARNESS: u32 = 13_213_327;
    /// A harness connector's fill.
    pub const HARNESS_FILL: u32 = 16_511_725;
    /// A harness entry's border and text.
    pub const HARNESS_ENTRY: u32 = 7_354_880;
    /// A signal harness.
    pub const SIGNAL_HARNESS: u32 = 15_187_117;
}

/// Sides of a sheet symbol (and a harness connector), in Altium's order
/// (`TLeftRightSide`, `SCHDOC-FORMAT` §6.16).
pub const SIDES: &[&str] = &["left", "right", "top", "bottom"];

/// One entry of a sheet symbol (`RECORD=16`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SheetEntry {
    /// Name; it joins the port of the same name in the child sheet.
    pub name: String,
    /// Side of the symbol: 0 left, 1 right, 2 top, 3 bottom.
    pub side: u8,
    /// Distance from the symbol's top edge (left and right sides) or left
    /// edge (top and bottom), raw units.
    pub distance: Raw,
    /// I/O type: 0 unspecified, 1 output, 2 input, 3 bidirectional.
    pub io_type: u8,
    /// Harness type, for an entry that carries a harness.
    pub harness_type: String,
}

/// A sheet symbol (`RECORD=15`) with its entries, designator (32) and file
/// name (33).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SheetSymbol {
    /// Top-left corner, raw units.
    pub location: (Raw, Raw),
    /// Width (to the right) and height (downwards), raw units.
    pub size: (Raw, Raw),
    /// The instance name, e.g. `U_Power`.
    pub designator: String,
    /// The child sheet, normally a file name in the project's folder.
    pub file_name: String,
    /// Its entries.
    pub entries: Vec<SheetEntry>,
}

impl SheetSymbol {
    /// Where an entry connects (`SCHDOC-FORMAT` §8.1).
    #[must_use]
    pub const fn entry_point(&self, entry: &SheetEntry) -> (Raw, Raw) {
        let (left, top) = self.location;
        let (width, height) = self.size;
        let along = entry.distance;
        match entry.side {
            1 => (left + width, top - along),
            2 => (left + along, top),
            3 => (left + along, top - height),
            _ => (left, top - along),
        }
    }
}

/// A harness connector (`RECORD=215`, `Additional`), its bundle on the
/// right, its entries on the left.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HarnessConnector {
    /// Top-left corner, raw units.
    pub location: (Raw, Raw),
    /// Width and height (downwards), raw units.
    pub size: (Raw, Raw),
    /// Where the bundle leaves the right edge, below the top, raw units.
    pub primary_position: Raw,
    /// The harness type (`*` for none).
    pub harness_type: String,
    /// Entries: name and distance below the top, raw units.
    pub entries: Vec<(String, Raw)>,
}

impl HarnessConnector {
    /// Where the bundle connects: on the right edge (`SCHDOC-FORMAT` §8.1).
    #[must_use]
    pub const fn bundle_point(&self) -> (Raw, Raw) {
        (
            self.location.0 + self.size.0,
            self.location.1 - self.primary_position,
        )
    }

    /// Where an entry `distance` below the top connects: on the left edge.
    #[must_use]
    pub const fn entry_point(&self, distance: Raw) -> (Raw, Raw) {
        (self.location.0, self.location.1 - distance)
    }
}

/// `DistanceFromTop` in Altium's 100-mil steps, plus the rest in raw units
/// (`DistanceFromTop_Frac1`, `SCHDOC-FORMAT` §4.2).
fn push_distance(r: &mut Record, distance: Raw) {
    let step = 10 * RAW_PER_UNIT;
    record::push_int(r, "DistanceFromTop", distance / step);
    record::push_int(r, "DistanceFromTop_Frac1", distance % step);
}

/// A distance stored as `DistanceFromTop` and `DistanceFromTop_Frac1`, in
/// raw units.
#[must_use]
pub fn read_distance(r: &Record) -> Raw {
    record::get_int(r, "DistanceFromTop") * 10 * RAW_PER_UNIT
        + record::get_int(r, "DistanceFromTop_Frac1")
}

/// A text frame's text and look.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TextFrame {
    /// The text; `\n` starts a new line.
    pub text: String,
    /// Draw the frame's border.
    pub border: bool,
    /// Fill colour (BGR), or `None` for a transparent frame.
    pub fill: Option<u32>,
    /// Wrap lines at the frame's right edge.
    pub word_wrap: bool,
    /// 0 centre, 1 left, 2 right.
    pub alignment: u8,
}

/// A schematic sheet being built.
#[derive(Debug, Clone)]
pub struct SchDoc {
    /// Size, grids, border and title block.
    pub sheet: SheetSettings,
    fonts: Vec<Font>,
    parameters: Vec<(String, String)>,
    groups: Vec<place::Group>,
    unique_id: String,
}

impl Default for SchDoc {
    fn default() -> Self {
        Self::new(SheetSettings::default())
    }
}

impl SchDoc {
    /// An empty sheet.
    #[must_use]
    pub fn new(sheet: SheetSettings) -> Self {
        Self {
            sheet,
            fonts: vec![Font::default()],
            parameters: Vec::new(),
            groups: Vec::new(),
            unique_id: crate::util::generate_unique_id(),
        }
    }

    /// An empty sheet whose font table starts as `fonts` (an existing
    /// sheet's, so that the objects built here can be added to it).
    #[must_use]
    pub fn with_fonts(sheet: SheetSettings, fonts: Vec<Font>) -> Self {
        let mut doc = Self::new(sheet);
        if !fonts.is_empty() {
            doc.fonts = fonts;
        }
        doc
    }

    /// The objects built so far, to add to an existing sheet with
    /// [`Document::insert`]; children name their owner by position in
    /// their group.
    #[must_use]
    pub fn new_groups(&self) -> Vec<NewGroup> {
        self.groups
            .iter()
            .map(|g| NewGroup {
                additional: g.additional,
                records: g.records.clone(),
            })
            .collect()
    }

    /// The id of `font` in the sheet's table (1-based), adding it when the
    /// sheet lacks it.
    pub fn font_id(&mut self, font: &Font) -> usize {
        if let Some(i) = self.fonts.iter().position(|f| f == font) {
            return i + 1;
        }
        self.fonts.push(font.clone());
        self.fonts.len()
    }

    /// The sheet's font table.
    #[must_use]
    pub fn fonts(&self) -> &[Font] {
        &self.fonts
    }

    /// Sets a sheet parameter (`Title`, `Revision`, `DrawnBy`, or one of its own).
    pub fn set_parameter(&mut self, name: &str, value: &str) {
        if let Some(p) = self
            .parameters
            .iter_mut()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
        {
            p.1 = value.to_string();
        } else {
            self.parameters.push((name.to_string(), value.to_string()));
        }
    }

    /// The number of objects placed on the sheet (components, wires, …).
    #[must_use]
    pub const fn object_count(&self) -> usize {
        self.groups.len()
    }

    fn add(&mut self, record: Record) {
        self.groups.push(place::Group {
            records: vec![(record, None)],
            additional: false,
        });
    }

    /// Places a symbol of `library`.
    ///
    /// # Errors
    ///
    /// See [`place::place`].
    pub fn place(
        &mut self,
        library: &SchLib,
        symbol: &Symbol,
        placement: &Placement,
    ) -> AltiumResult<Vec<PlacedPin>> {
        let table = Font::read_table(library.file_header_segments());
        let mut fonts: FontMap = vec![0];
        for font in &table {
            let id = self.font_id(font);
            fonts.push(id);
        }
        let (group, pins) = place::place(symbol, &fonts, placement)?;
        self.groups.push(group);
        Ok(pins)
    }

    /// Adds a wire through `points` (raw units).
    ///
    /// # Errors
    ///
    /// A wire with fewer than two points.
    pub fn add_wire(&mut self, points: &[(Raw, Raw)]) -> AltiumResult<()> {
        if points.len() < 2 {
            return Err(AltiumError::InvalidParameter {
                name: "wire".to_string(),
                message: "a wire needs at least two points".to_string(),
            });
        }
        let mut head = Record::new();
        record::push(&mut head, "OwnerPartId", "-1");
        record::push(&mut head, "LineWidth", "1");
        record::push_int(&mut head, "Color", i64::from(colour::WIRE));
        // A wire stores its UniqueID before its points.
        record::push(&mut head, "UniqueID", &crate::util::generate_unique_id());
        self.add_point_list("27", &head, points, &Record::new());
        Ok(())
    }

    /// Adds a net label whose text sits at `at` (its connection point),
    /// `orientation` quarter turns anticlockwise.
    pub fn add_net_label(&mut self, at: (Raw, Raw), text: &str, orientation: u8) {
        let mut r = record::new_record("25");
        record::push(&mut r, "OwnerPartId", "-1");
        record::push_coord(&mut r, "Location.X", at.0);
        record::push_coord(&mut r, "Location.Y", at.1);
        record::push_int(&mut r, "Orientation", i64::from(orientation % 4));
        record::push_int(&mut r, "Color", i64::from(colour::WIRE));
        record::push(&mut r, "FontID", "1");
        record::push_text(&mut r, "Text", text);
        record::push(&mut r, "UniqueID", &crate::util::generate_unique_id());
        self.add(r);
    }

    /// Adds a power port for net `net` at `at`, its symbol pointing
    /// `orientation` (0 right, 1 up, 2 left, 3 down), in style `style`
    /// (an index into [`POWER_STYLES`]).
    pub fn add_power_port(
        &mut self,
        at: (Raw, Raw),
        net: &str,
        style: usize,
        orientation: u8,
        show_net_name: bool,
    ) {
        let mut r = record::new_record("17");
        record::push(&mut r, "OwnerPartId", "-1");
        record::push_int(&mut r, "Style", i64::try_from(style).unwrap_or(0));
        record::push(&mut r, "ShowNetName", if show_net_name { "T" } else { "F" });
        record::push_coord(&mut r, "Location.X", at.0);
        record::push_coord(&mut r, "Location.Y", at.1);
        record::push_int(&mut r, "Orientation", i64::from(orientation % 4));
        record::push_int(&mut r, "Color", i64::from(colour::POWER));
        record::push(&mut r, "FontID", "1");
        record::push_text(&mut r, "Text", net);
        record::push(&mut r, "UniqueID", &crate::util::generate_unique_id());
        self.add(r);
    }

    /// Adds a junction at `at`.
    pub fn add_junction(&mut self, at: (Raw, Raw)) {
        let mut r = record::new_record("29");
        record::push(&mut r, "OwnerPartId", "-1");
        record::push_coord(&mut r, "Location.X", at.0);
        record::push_coord(&mut r, "Location.Y", at.1);
        record::push_int(&mut r, "Color", i64::from(colour::POWER));
        record::push(&mut r, "Locked", "T");
        record::push(&mut r, "UniqueID", &crate::util::generate_unique_id());
        self.add(r);
    }

    /// Adds a No-ERC marker at `at`.
    pub fn add_no_erc(&mut self, at: (Raw, Raw)) {
        let mut r = record::new_record("22");
        record::push(&mut r, "OwnerPartId", "-1");
        record::push_coord(&mut r, "Location.X", at.0);
        record::push_coord(&mut r, "Location.Y", at.1);
        record::push_int(&mut r, "Color", i64::from(colour::NO_ERC));
        record::push(&mut r, "Symbol", "Thin Cross");
        record::push(&mut r, "IsActive", "T");
        record::push(&mut r, "SuppressAll", "T");
        record::push(&mut r, "UniqueID", &crate::util::generate_unique_id());
        self.add(r);
    }

    /// Adds a port: its left end (or, `vertical`, its bottom end) at `at`,
    /// `width` long (raw units). `io_type` is 0 unspecified, 1 output, 2
    /// input, 3 bidirectional. `arrows` is 0 none, 1 left, 2 right, 3 both;
    /// on a vertical port (Altium's styles 4 to 7) 0 none, 1 top, 2
    /// bottom, 3 both. `harness_type` (empty for none) makes it a harness
    /// port.
    #[allow(clippy::too_many_arguments)]
    pub fn add_port(
        &mut self,
        at: (Raw, Raw),
        name: &str,
        io_type: u8,
        arrows: u8,
        width: Raw,
        vertical: bool,
        harness_type: &str,
    ) {
        let mut r = record::new_record("18");
        record::push(&mut r, "OwnerPartId", "-1");
        let style = (arrows % 4) + if vertical { 4 } else { 0 };
        record::push_int(&mut r, "Style", i64::from(style));
        record::push_int(&mut r, "IOType", i64::from(io_type));
        record::push_coord(&mut r, "Width", width);
        record::push_coord(&mut r, "Location.X", at.0);
        record::push_coord(&mut r, "Location.Y", at.1);
        record::push_int(&mut r, "Color", i64::from(colour::POWER));
        record::push(&mut r, "FontID", "1");
        record::push_int(&mut r, "AreaColor", i64::from(colour::PORT_FILL));
        record::push_int(&mut r, "TextColor", i64::from(colour::POWER));
        record::push_text(&mut r, "Name", name);
        if !harness_type.is_empty() {
            record::push_text(&mut r, "HarnessType", harness_type);
        }
        record::push(&mut r, "UniqueID", &crate::util::generate_unique_id());
        record::push_coord(&mut r, "Height", RAW_PER_UNIT * 10);
        self.add(r);
    }

    /// Adds a text label (no electrical meaning) at `at`.
    pub fn add_text(&mut self, at: (Raw, Raw), text: &str, orientation: u8) {
        let mut r = record::new_record("4");
        record::push(&mut r, "OwnerPartId", "-1");
        record::push_coord(&mut r, "Location.X", at.0);
        record::push_coord(&mut r, "Location.Y", at.1);
        record::push_int(&mut r, "Orientation", i64::from(orientation % 4));
        record::push_int(&mut r, "Color", i64::from(colour::WIRE));
        record::push(&mut r, "FontID", "1");
        record::push_text(&mut r, "Text", text);
        record::push(&mut r, "UniqueID", &crate::util::generate_unique_id());
        self.add(r);
    }

    /// Adds a graphic line through `points` (raw units): a line
    /// (`RECORD=13`) for two points, a polyline (`RECORD=6`) for more.
    /// `width` is Altium's line width (0 smallest … 3 large).
    ///
    /// # Errors
    ///
    /// A line with fewer than two points.
    pub fn add_line(&mut self, points: &[(Raw, Raw)], width: u8, colour: u32) -> AltiumResult<()> {
        let mut r = match points {
            [] | [_] => {
                return Err(AltiumError::InvalidParameter {
                    name: "line".to_string(),
                    message: "a line needs at least two points".to_string(),
                })
            }
            [a, b] => {
                let mut r = record::new_record("13");
                record::push(&mut r, "OwnerPartId", "-1");
                record::push_coord(&mut r, "Location.X", a.0);
                record::push_coord(&mut r, "Location.Y", a.1);
                record::push_coord(&mut r, "Corner.X", b.0);
                record::push_coord(&mut r, "Corner.Y", b.1);
                r
            }
            _ => {
                let mut head = Record::new();
                record::push(&mut head, "OwnerPartId", "-1");
                record::push_int(&mut head, "LineWidth", i64::from(width));
                record::push_int(&mut head, "Color", i64::from(colour));
                let mut tail = Record::new();
                record::push(&mut tail, "UniqueID", &crate::util::generate_unique_id());
                self.add_point_list("6", &head, points, &tail);
                return Ok(());
            }
        };
        record::push_int(&mut r, "LineWidth", i64::from(width));
        record::push_int(&mut r, "Color", i64::from(colour));
        record::push(&mut r, "UniqueID", &crate::util::generate_unique_id());
        self.add(r);
        Ok(())
    }

    /// Adds a rectangle between corners `a` and `b` (raw units), filled with
    /// `fill` when given.
    pub fn add_rectangle(
        &mut self,
        a: (Raw, Raw),
        b: (Raw, Raw),
        width: u8,
        colour: u32,
        fill: Option<u32>,
    ) {
        let mut r = record::new_record("14");
        record::push(&mut r, "OwnerPartId", "-1");
        record::push_coord(&mut r, "Location.X", a.0.min(b.0));
        record::push_coord(&mut r, "Location.Y", a.1.min(b.1));
        record::push_coord(&mut r, "Corner.X", a.0.max(b.0));
        record::push_coord(&mut r, "Corner.Y", a.1.max(b.1));
        record::push_int(&mut r, "LineWidth", i64::from(width));
        record::push_int(&mut r, "Color", i64::from(colour));
        record::push_int(
            &mut r,
            "AreaColor",
            i64::from(fill.unwrap_or(colour::FRAME_FILL)),
        );
        if fill.is_some() {
            record::push(&mut r, "IsSolid", "T");
        }
        record::push(&mut r, "UniqueID", &crate::util::generate_unique_id());
        self.add(r);
    }

    /// Adds a text frame (a note box) between corners `a` and `b` (raw
    /// units). Lines of `text` are split at `\n`; `alignment` is 0 centre,
    /// 1 left, 2 right.
    pub fn add_text_frame(&mut self, a: (Raw, Raw), b: (Raw, Raw), frame: &TextFrame) {
        let mut r = record::new_record("28");
        record::push(&mut r, "OwnerPartId", "-1");
        record::push_coord(&mut r, "Location.X", a.0.min(b.0));
        record::push_coord(&mut r, "Location.Y", a.1.min(b.1));
        record::push_coord(&mut r, "Corner.X", a.0.max(b.0));
        record::push_coord(&mut r, "Corner.Y", a.1.max(b.1));
        record::push_int(
            &mut r,
            "AreaColor",
            i64::from(frame.fill.unwrap_or(colour::FRAME_FILL)),
        );
        record::push_int(&mut r, "TextColor", i64::from(colour::WIRE));
        record::push(&mut r, "FontID", "1");
        if frame.fill.is_some() {
            record::push(&mut r, "IsSolid", "T");
        }
        if frame.border {
            record::push(&mut r, "ShowBorder", "T");
        }
        record::push_int(&mut r, "Alignment", i64::from(frame.alignment));
        if frame.word_wrap {
            record::push(&mut r, "WordWrap", "T");
        }
        record::push(&mut r, "ClipToRect", "T");
        record::push_text(&mut r, "Text", &record::encode_multiline(&frame.text));
        // Altium's default inner margin is 5 raw units, written as a
        // fraction alone (SCHDOC-FORMAT §6.28).
        record::push_coord(&mut r, "TextMargin", 5);
        record::push(&mut r, "UniqueID", &crate::util::generate_unique_id());
        self.add(r);
    }

    /// Adds a sheet symbol with its entries, designator and file name
    /// (`SCHDOC-FORMAT` §6.15, §6.16, §6.32, §6.33): the designator 10
    /// units above the top-left corner and the file name on it, as Altium
    /// places them.
    pub fn add_sheet_symbol(&mut self, symbol: &SheetSymbol) {
        let (x, y) = symbol.location;
        let mut r = record::new_record("15");
        record::push(&mut r, "OwnerPartId", "-1");
        record::push_coord(&mut r, "Location.X", x);
        record::push_coord(&mut r, "Location.Y", y);
        record::push_coord(&mut r, "XSize", symbol.size.0);
        record::push_coord(&mut r, "YSize", symbol.size.1);
        record::push_int(&mut r, "Color", i64::from(colour::POWER));
        record::push_int(&mut r, "AreaColor", i64::from(colour::SHEET_SYMBOL_FILL));
        record::push(&mut r, "IsSolid", "T");
        record::push(&mut r, "UniqueID", &crate::util::generate_unique_id());
        record::push(&mut r, "SymbolType", "Normal");
        let mut records = vec![(r, None)];
        for (n, entry) in symbol.entries.iter().enumerate() {
            let mut e = record::new_record("16");
            if n > 0 {
                record::push(&mut e, "IndexInSheet", &n.to_string());
            }
            record::push(&mut e, "OwnerPartId", "-1");
            if entry.side % 4 != 0 {
                record::push_int(&mut e, "Side", i64::from(entry.side % 4));
            }
            push_distance(&mut e, entry.distance);
            record::push_int(&mut e, "Color", i64::from(colour::POWER));
            record::push_int(&mut e, "AreaColor", i64::from(colour::PORT_FILL));
            record::push_int(&mut e, "TextColor", i64::from(colour::POWER));
            record::push(&mut e, "TextFontID", "1");
            record::push(&mut e, "TextStyle", "Full");
            record::push_text(&mut e, "Name", &entry.name);
            if !entry.harness_type.is_empty() {
                record::push_text(&mut e, "HarnessType", &entry.harness_type);
            }
            record::push(&mut e, "UniqueID", &crate::util::generate_unique_id());
            record::push_int(&mut e, "IOType", i64::from(entry.io_type % 4));
            record::push(&mut e, "ArrowKind", "Block & Triangle");
            records.push((e, Some(0)));
        }
        for (kind, text, at) in [
            ("32", &symbol.designator, (x, y + 10 * RAW_PER_UNIT)),
            ("33", &symbol.file_name, (x, y)),
        ] {
            let mut t = record::new_record(kind);
            record::push(&mut t, "IndexInSheet", "-1");
            record::push(&mut t, "OwnerPartId", "-1");
            record::push_coord(&mut t, "Location.X", at.0);
            record::push_coord(&mut t, "Location.Y", at.1);
            record::push_int(&mut t, "Color", i64::from(colour::WIRE));
            record::push(&mut t, "FontID", "1");
            record::push_text(&mut t, "Text", text);
            record::push(&mut t, "UniqueID", &crate::util::generate_unique_id());
            records.push((t, Some(0)));
        }
        self.groups.push(place::Group {
            records,
            additional: false,
        });
    }

    /// Adds an off-sheet connector (`RECORD=17` with
    /// `IsCrossSheetConnector=T`, `SCHDOC-FORMAT` §6.17) for net `net` at
    /// `at`; `right` selects the right-pointing style, `orientation` turns
    /// it (0 right, 1 up, 2 left, 3 down).
    pub fn add_off_sheet_connector(
        &mut self,
        at: (Raw, Raw),
        net: &str,
        right: bool,
        orientation: u8,
    ) {
        let mut r = record::new_record("17");
        record::push(&mut r, "OwnerPartId", "-1");
        if right {
            record::push(&mut r, "Style", "1");
        }
        record::push(&mut r, "ShowNetName", "T");
        record::push_coord(&mut r, "Location.X", at.0);
        record::push_coord(&mut r, "Location.Y", at.1);
        if !orientation.is_multiple_of(4) {
            record::push_int(&mut r, "Orientation", i64::from(orientation % 4));
        }
        record::push_int(&mut r, "Color", i64::from(colour::OFF_SHEET));
        record::push(&mut r, "FontID", "1");
        record::push_text(&mut r, "Text", net);
        record::push(&mut r, "IsCrossSheetConnector", "T");
        record::push(&mut r, "UniqueID", &crate::util::generate_unique_id());
        self.add(r);
    }

    /// Adds a bus through `points` (raw units, `SCHDOC-FORMAT` §6.26).
    ///
    /// # Errors
    ///
    /// A bus with fewer than two points.
    pub fn add_bus(&mut self, points: &[(Raw, Raw)]) -> AltiumResult<()> {
        if points.len() < 2 {
            return Err(AltiumError::InvalidParameter {
                name: "buses".to_string(),
                message: "a bus needs at least two points".to_string(),
            });
        }
        let mut head = Record::new();
        record::push(&mut head, "OwnerPartId", "-1");
        record::push(&mut head, "LineWidth", "1");
        record::push_int(&mut head, "Color", i64::from(colour::WIRE));
        // A bus keeps its UniqueID after its points.
        let mut tail = Record::new();
        record::push(&mut tail, "UniqueID", &crate::util::generate_unique_id());
        self.add_point_list("26", &head, points, &tail);
        Ok(())
    }

    /// Adds a bus entry from `a` to `b` (`SCHDOC-FORMAT` §6.37): one end on
    /// a bus, the other on a wire.
    pub fn add_bus_entry(&mut self, a: (Raw, Raw), b: (Raw, Raw)) {
        let mut r = record::new_record("37");
        record::push(&mut r, "OwnerPartId", "-1");
        record::push(&mut r, "UniqueID", &crate::util::generate_unique_id());
        record::push_coord(&mut r, "Location.X", a.0);
        record::push_coord(&mut r, "Location.Y", a.1);
        record::push_coord(&mut r, "Corner.X", b.0);
        record::push_coord(&mut r, "Corner.Y", b.1);
        record::push(&mut r, "LineWidth", "1");
        record::push_int(&mut r, "Color", i64::from(colour::WIRE));
        self.add(r);
    }

    /// Adds a harness connector to the `Additional` stream with its entries
    /// and its harness-type label (`SCHDOC-FORMAT` §6.215 to §6.217). The
    /// bundle leaves the right edge (`HarnessConnectorSide=1`); the entries
    /// sit on the left edge.
    pub fn add_harness_connector(&mut self, connector: &HarnessConnector) {
        let (x, y) = connector.location;
        let mut r = record::new_record("215");
        record::push(&mut r, "OwnerPartId", "-1");
        record::push_coord(&mut r, "Location.X", x);
        record::push_coord(&mut r, "Location.Y", y);
        record::push_coord(&mut r, "XSize", connector.size.0);
        record::push_coord(&mut r, "YSize", connector.size.1);
        record::push(&mut r, "LineWidth", "1");
        record::push_int(&mut r, "Color", i64::from(colour::HARNESS));
        record::push_int(&mut r, "AreaColor", i64::from(colour::HARNESS_FILL));
        record::push_coord(
            &mut r,
            "PrimaryConnectionPosition",
            connector.primary_position,
        );
        record::push(&mut r, "HarnessConnectorSide", "1");
        record::push(&mut r, "UniqueID", &crate::util::generate_unique_id());
        let mut records = vec![(r, None)];
        for (n, (name, distance)) in connector.entries.iter().enumerate() {
            let mut e = record::new_record("216");
            if n > 0 {
                record::push(&mut e, "IndexInSheet", &n.to_string());
            }
            record::push(&mut e, "OwnerPartId", "-1");
            push_distance(&mut e, *distance);
            record::push_int(&mut e, "Color", i64::from(colour::HARNESS_ENTRY));
            record::push_int(&mut e, "AreaColor", i64::from(colour::PORT_FILL));
            record::push_int(&mut e, "TextColor", i64::from(colour::HARNESS_ENTRY));
            record::push(&mut e, "TextFontID", "1");
            record::push(&mut e, "TextStyle", "Full");
            record::push_text(&mut e, "Name", name);
            record::push(&mut e, "UniqueID", &crate::util::generate_unique_id());
            records.push((e, Some(0)));
        }
        // One type label, outside the sheet's list, holds the type (§6.217).
        let mut t = record::new_record("217");
        record::push(&mut t, "IndexInSheet", "-1");
        record::push(&mut t, "OwnerPartId", "-1");
        record::push_coord(&mut t, "Location.X", x);
        record::push_coord(&mut t, "Location.Y", y + 2 * RAW_PER_UNIT);
        record::push_int(&mut t, "Color", i64::from(colour::WIRE));
        record::push(&mut t, "FontID", "1");
        let harness_type = if connector.harness_type.is_empty() {
            "*"
        } else {
            connector.harness_type.as_str()
        };
        record::push_text(&mut t, "Text", harness_type);
        record::push(&mut t, "UniqueID", &crate::util::generate_unique_id());
        records.push((t, Some(0)));
        self.groups.push(place::Group {
            records,
            additional: true,
        });
    }

    /// Adds a signal harness through `points` to the `Additional` stream
    /// (`SCHDOC-FORMAT` §6.218).
    ///
    /// # Errors
    ///
    /// A harness with fewer than two points.
    pub fn add_signal_harness(&mut self, points: &[(Raw, Raw)]) -> AltiumResult<()> {
        if points.len() < 2 {
            return Err(AltiumError::InvalidParameter {
                name: "signal_harnesses".to_string(),
                message: "a signal harness needs at least two points".to_string(),
            });
        }
        let mut head = Record::new();
        record::push(&mut head, "OwnerPartId", "-1");
        record::push(&mut head, "LineWidth", "2");
        record::push_int(&mut head, "Color", i64::from(colour::SIGNAL_HARNESS));
        let mut tail = Record::new();
        record::push(&mut tail, "UniqueID", &crate::util::generate_unique_id());
        self.add_point_list_to("218", &head, points, &tail, true);
        Ok(())
    }

    /// Adds a record of type `kind` with a point list: `head` (owner and
    /// style keys), the points, then `tail`.
    ///
    /// Up to 50 points go in `X1`, `Y1` … `X50`, `Y50`. Altium stores the
    /// rest as `EXTRALOCATIONCOUNT` (upper case in every era) and `EX51`,
    /// `EY51` …, and after the record writes continuation records for
    /// readers that know only `Xn`: the same keys and `UniqueID`,
    /// `IgnoreOnLoad=T`, and up to 50 points each, every one starting at
    /// the last point of the one before (points 50–99, 99–148, …). Altium
    /// gives the record and its continuations `IndexInSheet=-1`, skips the
    /// continuations on load and writes them anew on save (`SCHDOC-FORMAT`
    /// §4.3, Altium's own 60-point sheet `G_POLY60`).
    fn add_point_list(&mut self, kind: &str, head: &Record, points: &[(Raw, Raw)], tail: &Record) {
        self.add_point_list_to(kind, head, points, tail, false);
    }

    /// As [`Self::add_point_list`], in the `Additional` stream when
    /// `additional`.
    fn add_point_list_to(
        &mut self,
        kind: &str,
        head: &Record,
        points: &[(Raw, Raw)],
        tail: &Record,
        additional: bool,
    ) {
        const MAX: usize = 50;
        fn push_points(r: &mut Record, points: &[(Raw, Raw)]) {
            record::push(r, "LocationCount", &points.len().min(MAX).to_string());
            for (i, &(x, y)) in points.iter().take(MAX).enumerate() {
                record::push_coord(r, &format!("X{}", i + 1), x);
                record::push_coord(r, &format!("Y{}", i + 1), y);
            }
            if points.len() > MAX {
                record::push(r, "EXTRALOCATIONCOUNT", &(points.len() - MAX).to_string());
                for (i, &(x, y)) in points.iter().enumerate().skip(MAX) {
                    record::push_coord(r, &format!("EX{}", i + 1), x);
                    record::push_coord(r, &format!("EY{}", i + 1), y);
                }
            }
        }
        let long = points.len() > MAX;
        let mut main = record::new_record(kind);
        if long {
            record::push(&mut main, "IndexInSheet", "-1");
        }
        main.extend(head.iter().cloned());
        push_points(&mut main, points);
        main.extend(tail.iter().cloned());
        let mut group = place::Group {
            records: vec![(main, None)],
            additional,
        };
        if !long {
            self.groups.push(group);
            return;
        }
        let mut start = MAX - 1;
        while start + 1 < points.len() {
            let end = (start + MAX).min(points.len());
            let mut chunk = record::new_record(kind);
            record::push(&mut chunk, "IndexInSheet", "-1");
            record::push(&mut chunk, "IgnoreOnLoad", "T");
            chunk.extend(head.iter().cloned());
            push_points(&mut chunk, &points[start..end]);
            chunk.extend(tail.iter().cloned());
            group.records.push((chunk, None));
            start = end - 1;
        }
        // The continuations stay with their main record: top-level records
        // of one group, as an edit keeps them together.
        self.groups.push(group);
    }

    /// The sheet record (`RECORD=31`), in the key order Altium writes it.
    fn sheet_record(&self) -> Record {
        let mut r = record::new_record("31");
        record::push(&mut r, "FontIdCount", &self.fonts.len().to_string());
        for (i, font) in self.fonts.iter().enumerate() {
            font.push_to(&mut r, i + 1);
        }
        record::push(&mut r, "UseMBCS", "T");
        record::push(&mut r, "IsBOC", "T");
        record::push(&mut r, "HotSpotGridOn", "T");
        record::push(&mut r, "HotSpotGridSize", "4");
        if let Some(style) = self.sheet.style {
            record::push_int(&mut r, "SheetStyle", i64::try_from(style).unwrap_or(0));
        }
        record::push(&mut r, "SystemFont", "1");
        if self.sheet.style.is_some() && self.sheet.portrait {
            record::push(&mut r, "WorkspaceOrientation", "1");
        }
        if self.sheet.border {
            record::push(&mut r, "BorderOn", "T");
        }
        if self.sheet.title_block {
            record::push(&mut r, "TitleBlockOn", "T");
        }
        record::push(&mut r, "SheetNumberSpaceSize", "12");
        record::push(&mut r, "AreaColor", "16317695");
        record::push(&mut r, "SnapGridOn", "T");
        record::push(&mut r, "SnapGridSize", &self.sheet.snap_grid.to_string());
        record::push(&mut r, "VisibleGridOn", "T");
        record::push(
            &mut r,
            "VisibleGridSize",
            &self.sheet.visible_grid.to_string(),
        );
        let (cx, cy) = self.sheet.custom_size;
        record::push_coord(&mut r, "CustomX", cx);
        record::push_coord(&mut r, "CustomY", cy);
        if self.sheet.style.is_none() {
            record::push(&mut r, "UseCustomSheet", "T");
        }
        record::push(&mut r, "CustomXZones", "6");
        record::push(&mut r, "CustomYZones", "4");
        record::push(&mut r, "CustomMarginWidth", "20");
        record::push(&mut r, "Display_Unit", "0");
        r
    }

    /// A sheet parameter's record: hidden, read-only name, `*` for no value.
    pub(crate) fn sheet_parameter(name: &str, value: &str, standard: bool) -> Record {
        let mut r = record::new_record("41");
        record::push(&mut r, "OwnerPartId", "-1");
        record::push(&mut r, "Color", "8388608");
        record::push(&mut r, "FontID", "1");
        record::push(&mut r, "IsHidden", "T");
        record::push_text(&mut r, "Text", if value.is_empty() { "*" } else { value });
        record::push_text(&mut r, "Name", name);
        if standard {
            record::push(&mut r, "ReadOnlyState", "1");
        }
        record::push(&mut r, "UniqueID", &crate::util::generate_unique_id());
        r
    }

    /// Every record of the sheet after the header, numbered: the sheet
    /// record, the sheet parameters, then each object with its children.
    #[must_use]
    pub fn records(&self) -> Vec<Record> {
        self.streams().0
    }

    /// The records of the `Additional` stream after its header (harness
    /// objects), numbered from 0 in that stream.
    #[must_use]
    pub fn additional_records(&self) -> Vec<Record> {
        self.streams().1
    }

    /// The records of both streams. Top-level objects of either stream
    /// share one `IndexInSheet` sequence, in the order they were added
    /// (`SCHDOC-FORMAT` §5.3); a child names its owner by its index in its
    /// own stream, flagged `OwnerIndexAdditionalList` in `Additional`
    /// (§5.2).
    fn streams(&self) -> (Vec<Record>, Vec<Record>) {
        let mut out = vec![self.sheet_record()];
        let mut additional: Vec<Record> = Vec::new();
        let mut index_in_sheet: i64 = 0;
        let mut on_sheet = |mut r: Record, out: &mut Vec<Record>| {
            // A record outside the sheet's list (IndexInSheet=-1) takes no
            // place in it.
            if record::get(&r, "IndexInSheet").is_some() {
                out.push(r);
                return;
            }
            if index_in_sheet != 0 {
                record::insert_index_in_sheet(&mut r, &index_in_sheet.to_string());
            }
            index_in_sheet += 1;
            out.push(r);
        };

        for name in STANDARD_PARAMETERS {
            let value = self
                .parameters
                .iter()
                .find(|(n, _)| n.eq_ignore_ascii_case(name))
                .map_or("*", |(_, v)| v.as_str());
            on_sheet(Self::sheet_parameter(name, value, true), &mut out);
        }
        for (name, value) in &self.parameters {
            if !STANDARD_PARAMETERS
                .iter()
                .any(|s| s.eq_ignore_ascii_case(name))
            {
                on_sheet(Self::sheet_parameter(name, value, false), &mut out);
            }
        }

        for group in &self.groups {
            let stream = if group.additional {
                &mut additional
            } else {
                &mut out
            };
            let base = stream.len();
            for (r, owner) in &group.records {
                match owner {
                    None => on_sheet(r.clone(), stream),
                    Some(owner) => {
                        let mut r = r.clone();
                        record::remove(&mut r, "OwnerIndex");
                        record::remove(&mut r, "OwnerIndexAdditionalList");
                        if group.additional {
                            record::insert_after_type(&mut r, "OwnerIndexAdditionalList", "T");
                        }
                        let owner = base + owner;
                        if !group.additional || owner != 0 {
                            record::insert_after_type(&mut r, "OwnerIndex", &owner.to_string());
                        }
                        stream.push(r);
                    }
                }
            }
        }
        (out, additional)
    }

    /// The `FileHeader` stream: the header record, then [`Self::records`].
    ///
    /// # Errors
    ///
    /// A record over the format's 16 MiB limit.
    pub fn encode_file_header(&self) -> AltiumResult<Vec<u8>> {
        let records = self.records();
        let mut header = Record::new();
        record::push(&mut header, "HEADER", FILE_HEADER);
        record::push(&mut header, "Weight", &records.len().to_string());
        record::push(&mut header, "MinorVersion", "13");
        record::push(&mut header, "UniqueID", &self.unique_id);

        let mut data = Vec::new();
        crate::altium::schlib::writer::write_text_record(&mut data, &record::to_text(&header))?;
        for r in &records {
            crate::altium::schlib::writer::write_text_record(&mut data, &record::to_text(r))?;
        }
        Ok(data)
    }

    /// Writes the document to any `Read + Write + Seek`.
    ///
    /// # Errors
    ///
    /// When a stream cannot be encoded or written.
    pub fn write<W: std::io::Read + std::io::Write + std::io::Seek>(
        &self,
        writer: W,
    ) -> AltiumResult<()> {
        use crate::altium::schlib::writer::write_text_record;
        let mut cfb = crate::altium::create_ole(writer)?;
        crate::altium::write_stream(&mut cfb, "/FileHeader", &self.encode_file_header()?)?;
        let mut storage = Vec::new();
        write_text_record(&mut storage, "|HEADER=Icon storage")?;
        crate::altium::write_stream(&mut cfb, "/Storage", &storage)?;
        let records = self.additional_records();
        let mut additional = Vec::new();
        let header = if records.is_empty() {
            format!("|HEADER={FILE_HEADER}")
        } else {
            format!("|HEADER={FILE_HEADER}|Weight={}", records.len())
        };
        write_text_record(&mut additional, &header)?;
        for r in &records {
            write_text_record(&mut additional, &record::to_text(r))?;
        }
        crate::altium::write_stream(&mut cfb, "/Additional", &additional)?;
        cfb.flush()
            .map_err(|e| AltiumError::invalid_ole(format!("Failed to flush OLE file: {e}")))?;
        Ok(())
    }

    /// Saves the document atomically (a temp file renamed over `path`).
    ///
    /// # Errors
    ///
    /// When the file cannot be written.
    pub fn save(&self, path: impl AsRef<Path>) -> AltiumResult<()> {
        crate::altium::save_atomic(path.as_ref(), "schdoc.tmp", |image| self.write(image))
    }
}

#[cfg(test)]
mod tests;
