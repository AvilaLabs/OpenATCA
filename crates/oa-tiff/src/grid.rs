//! Elevation grids. Core (pure).
//!
//! A [`Grid`] is a regular latitude/longitude lattice of elevation samples in metres; nodata is
//! stored as NaN. A [`TileSet`] is several grids (1 degree tiles) held as one.

/// An elevation lattice. Plain data (A1); the sample array is one `Vec` because a grid has
/// exactly one field per node (A3 is met by construction).
// A7.2: cold struct, size guard waived
#[derive(Clone, Debug, PartialEq)]
pub struct Grid {
    /// Columns.
    pub width: u32,
    /// Rows.
    pub height: u32,
    /// Longitude of the centre of column 0, degrees.
    pub lon0: f64,
    /// Latitude of the centre of row 0 (the northern row), degrees.
    pub lat0: f64,
    /// Longitude step per column, degrees, positive (columns run east).
    pub dlon: f64,
    /// Latitude step per row, degrees, positive (rows run south).
    pub dlat: f64,
    /// Elevation in metres, row-major from the north-west; NaN is nodata.
    pub elev: Vec<f32>,
    /// Number of nodata samples.
    pub nodata_count: u64,
    /// The file was `PixelIsPoint`.
    pub point_registered: bool,
    /// EPSG geographic CRS code (4269 or 4326).
    pub crs: u16,
    /// EPSG vertical CS code if the file named one.
    pub vertical_cs: Option<u16>,
}

/// A set of grids queried as one. Plain data (A1).
// A7.2: cold struct, size guard waived
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TileSet {
    /// The tiles; they may overlap (3DEP tiles carry a border shared with the neighbours).
    pub tiles: Vec<Grid>,
}
