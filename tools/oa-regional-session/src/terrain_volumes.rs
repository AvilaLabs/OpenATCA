//! The facility's adapted terrain warning volumes (shell, row w4-27): the only areas a terrain
//! inhibit may name, each by the number the facility adapted it under (EUROCONTROL MSAW-14; JO
//! 7210.3EE 12-6-7d2). The file is read once at the start, its SHA-256 is logged first so a replay
//! given other volumes is refused by name, and no console command makes or changes one.
//!
//! ```text
//! # a comment
//! volume <id> <low ft> <high ft> <lat,lon>/<lat,lon>/...
//! ```
//!
//! The id is a positive whole number, the band is in feet and the polygon is checked as every
//! inhibit area is (three to 32 vertices, no crossing edges).

use crate::operator::parse_degrees_e7;
use oa_safety::geom::{Vertex, MAX_VERTICES};
use oa_safety::inhibit::{AdaptedVolume, MAX_ADAPTED_VOLUMES};

/// Longest volume file, bytes. 16 volumes of the longest legal line (`volume `, a 10-digit id,
/// two 11-character altitudes, 32 vertices of 24 characters joined by slashes, 800) are about 15
/// thousand with comments; 64 KiB holds that with room and is read through the guard.
pub const MAX_VOLUMES_BYTES: usize = 64 * 1024;

/// A checked volume file: the volumes and the digest of its bytes.
// A7.2: cold struct, size guard waived; one per run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TerrainVolumesConfig {
    sha256: [u8; 32],
    volumes: Vec<AdaptedVolume>,
}

impl TerrainVolumesConfig {
    /// SHA-256 of the file's bytes.
    pub fn sha256(&self) -> [u8; 32] {
        self.sha256
    }

    /// The volumes, in the order of the file.
    pub fn volumes(&self) -> &[AdaptedVolume] {
        &self.volumes
    }
}

fn parse_polygon(text: &str, line: usize) -> Result<Vec<Vertex>, String> {
    let bad = || {
        format!("terrain volumes line {line} area must be lat,lon points joined by /, at most {MAX_VERTICES}")
    };
    text.split('/')
        .map(|point| {
            let (lat, lon) = point.split_once(',').ok_or_else(bad)?;
            Ok((
                parse_degrees_e7(lat, 90).ok_or_else(bad)?,
                parse_degrees_e7(lon, 180).ok_or_else(bad)?,
            ))
        })
        .collect()
}

fn parse_volume(fields: &[&str], line: usize) -> Result<AdaptedVolume, String> {
    let [id, low, high, area] = fields else {
        return Err(format!(
            "terrain volumes line {line} is not volume <id> <low ft> <high ft> <area>"
        ));
    };
    let id = id
        .parse::<u32>()
        .map_err(|_| format!("terrain volumes line {line} has an id that is not a whole number"))?;
    let feet = |text: &str| {
        text.parse::<i32>()
            .map_err(|_| format!("terrain volumes line {line} altitudes must be whole feet"))
    };
    let vertices = parse_polygon(area, line)?;
    AdaptedVolume::new(id, feet(low)?, feet(high)?, &vertices)
        .map_err(|e| format!("terrain volumes line {line} is refused: {e:?}"))
}

/// Checks the file's bytes: bounded, text, and at least one valid volume, every id once.
pub fn parse_volumes_file(bytes: &[u8]) -> Result<TerrainVolumesConfig, String> {
    if bytes.len() > MAX_VOLUMES_BYTES {
        return Err(format!(
            "terrain volumes file is {} bytes, over the {MAX_VOLUMES_BYTES} allowed",
            bytes.len()
        ));
    }
    let text = std::str::from_utf8(bytes).map_err(|e| {
        format!(
            "terrain volumes line {} is not UTF-8",
            crate::input::utf8_error_line(bytes, &e)
        )
    })?;
    let mut volumes: Vec<AdaptedVolume> = Vec::new();
    for (index, raw) in text.lines().enumerate() {
        let line = index.saturating_add(1);
        let fields: Vec<&str> = raw.split_ascii_whitespace().collect();
        match fields.split_first() {
            None => {}
            Some((first, _)) if first.starts_with('#') => {}
            Some((&"volume", rest)) => {
                let volume = parse_volume(rest, line)?;
                if volumes.iter().any(|v| v.id == volume.id) {
                    return Err(format!(
                        "terrain volumes line {line} repeats volume {}",
                        volume.id
                    ));
                }
                if volumes.len() >= MAX_ADAPTED_VOLUMES {
                    return Err(format!(
                        "terrain volumes file has more than {MAX_ADAPTED_VOLUMES} volumes"
                    ));
                }
                volumes.push(volume);
            }
            Some(_) => {
                return Err(format!(
                    "terrain volumes line {line} is not blank, a # comment or volume <id> <low ft> <high ft> <area>"
                ))
            }
        }
    }
    if volumes.is_empty() {
        return Err("terrain volumes file has no volume".to_owned());
    }
    Ok(TerrainVolumesConfig {
        sha256: oa_sha256::sha256(bytes),
        volumes,
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

    use super::*;

    const SQUARE: &str = "41.5,-87.5/41.5,-86.5/40.5,-86.5";

    fn parse(text: &str) -> Result<TerrainVolumesConfig, String> {
        parse_volumes_file(text.as_bytes())
    }

    // REQ: OA-CA-062
    #[test]
    fn a_volume_file_gives_each_volume_its_id_band_and_area() {
        let config = parse(&format!(
            "# facility volumes\n\nvolume 7 0 5000 {SQUARE}\nvolume 9 -100 3000 {SQUARE}\n"
        ))
        .unwrap();
        let volumes = config.volumes();
        assert_eq!(volumes.len(), 2);
        assert_eq!(
            (volumes[0].id, volumes[0].alt_low_ft, volumes[0].alt_high_ft),
            (7, 0, 5000)
        );
        assert_eq!(volumes[1].id, 9);
        assert_eq!(volumes[0].area.n, 3);
        assert_eq!(volumes[0].area.lat_e7[0], 415_000_000);
        assert_eq!(
            config.sha256(),
            oa_sha256::sha256(
                format!(
                    "# facility volumes\n\nvolume 7 0 5000 {SQUARE}\nvolume 9 -100 3000 {SQUARE}\n"
                )
                .as_bytes()
            )
        );
    }

    // REQ: OA-CA-062
    #[test]
    fn a_volume_file_is_refused_with_the_line_of_the_fault() {
        let cases = [
            ("", "terrain volumes file has no volume".to_owned()),
            ("# only\n", "terrain volumes file has no volume".to_owned()),
            (
                &format!("volume 0 0 1 {SQUARE}\n"),
                "terrain volumes line 1 is refused: ZeroId".to_owned(),
            ),
            (
                &format!("volume x 0 1 {SQUARE}\n"),
                "terrain volumes line 1 has an id that is not a whole number".to_owned(),
            ),
            (
                &format!("\nvolume 1 2 1 {SQUARE}\n"),
                "terrain volumes line 2 is refused: BadBand".to_owned(),
            ),
            (
                &format!("volume 1 0 1.5 {SQUARE}\n"),
                "terrain volumes line 1 altitudes must be whole feet".to_owned(),
            ),
            (
                "volume 1 0 1 41.5,-87.5/41.5\n",
                "terrain volumes line 1 area must be lat,lon points joined by /, at most 32"
                    .to_owned(),
            ),
            (
                &format!("volume 1 0 1 {SQUARE}\nvolume 1 0 1 {SQUARE}\n"),
                "terrain volumes line 2 repeats volume 1".to_owned(),
            ),
            (
                "area 1 0 1 x\n",
                "terrain volumes line 1 is not blank, a # comment or volume <id> <low ft> <high ft> <area>"
                    .to_owned(),
            ),
            (
                "volume 1 0 1\n",
                "terrain volumes line 1 is not volume <id> <low ft> <high ft> <area>".to_owned(),
            ),
        ];
        for (text, reason) in cases {
            assert_eq!(parse(text).unwrap_err(), reason, "{text:?}");
        }
    }

    // REQ: OA-CA-062
    #[test]
    fn a_volume_file_holds_at_most_sixteen_volumes_and_sixty_four_kib() {
        let lines = |n: usize| {
            (1..=n)
                .map(|id| format!("volume {id} 0 1 {SQUARE}\n"))
                .collect::<String>()
        };
        assert_eq!(
            parse(&lines(MAX_ADAPTED_VOLUMES)).unwrap().volumes().len(),
            16
        );
        assert_eq!(
            parse(&lines(MAX_ADAPTED_VOLUMES + 1)).unwrap_err(),
            "terrain volumes file has more than 16 volumes"
        );
        let mut at_limit = lines(1).into_bytes();
        at_limit.resize(MAX_VOLUMES_BYTES, b'\n');
        assert!(parse_volumes_file(&at_limit).is_ok());
        at_limit.push(b'\n');
        assert!(parse_volumes_file(&at_limit).is_err());
        assert!(parse_volumes_file(&[0xff])
            .unwrap_err()
            .contains("not UTF-8"));
    }
}
