//! Pixel-art plants.
//!
//! A plant is drawn from one of a few hand-drawn grids, picked from what it is in the simulation:
//! how woody and tall it grows, what it yields, how toxic it is, and how much cold it survives.
//! Letters in a grid name a tone. The plant's genes, the frost around it, and whether it carries
//! anything to harvest decide the color of each tone.

use crate::render::{lerp_rgb, scale_rgb};
use crate::sprites::{blit_scaled, draw_pixel_shadow};
use image::RgbImage;
use soc_biology::{FloraGenome, PlantIndividual};

/// Trees that survive below this temperature keep their needles all winter (-15 C).
const EVERGREEN_BELOW_K: f32 = 258.0;
/// Shortest tree; anything lower is a bush, a grass or a reed.
const TREE_HEIGHT_M: f32 = 6.0;
/// Fruit plants taller than this have a trunk.
const FRUIT_TREE_HEIGHT_M: f32 = 3.6;
/// Harvest a plant must carry before it shows.
const VISIBLE_HARVEST_KG: f64 = 0.12;
/// Plants below this share of their full size are drawn as seedlings.
const SEEDLING_MATURITY: f32 = 0.18;
/// Below this zoom an icon would cover its neighbors, so a plant is a single pixel.
const ICON_MIN_PX_PER_PATCH: f32 = 5.0;

/// What a plant looks like.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlantLook {
    Broadleaf,
    Conifer,
    FruitTree,
    BerryShrub,
    Grain,
    Reed,
    BitterHerb,
    Brushwood,
}

/// Rows of equal width, top to bottom; the plant stands on the last row.
type Grid = &'static [&'static str];

impl PlantLook {
    pub fn of(genome: &FloraGenome) -> Self {
        let height_m = genome.canopy_height_m();
        match genome.harvest_archetype_id() {
            36 => Self::BitterHerb,
            33 => Self::Grain,
            34 if height_m > FRUIT_TREE_HEIGHT_M => Self::FruitTree,
            34 => Self::BerryShrub,
            _ if height_m > TREE_HEIGHT_M && genome.frost_tolerance_k() < EVERGREEN_BELOW_K => Self::Conifer,
            _ if height_m > TREE_HEIGHT_M => Self::Broadleaf,
            41 => Self::Reed,
            _ => Self::Brushwood,
        }
    }

    fn grid(self) -> Grid {
        match self {
            Self::Broadleaf => BROADLEAF,
            Self::Conifer => CONIFER,
            Self::FruitTree => FRUIT_TREE,
            Self::BerryShrub => BERRY_SHRUB,
            Self::Grain => GRAIN,
            Self::Reed => REED,
            Self::BitterHerb => BITTER_HERB,
            Self::Brushwood => BRUSHWOOD,
        }
    }

    fn icon(self) -> Grid {
        match self {
            Self::Broadleaf => &[".LLM.", "LLMMD", "LMMDD", ".MDD.", "..t..", "..t.."],
            Self::Conifer => &["..L..", ".LMD.", ".LMD.", "LMMDD", "LMMDD", "..t.."],
            Self::FruitTree => &[".LLM.", "LFMMD", "LMMFD", ".FDD.", "..t.."],
            Self::BerryShrub => &[".LM.", "LFMF", "FMFD"],
            Self::Grain => &["F.F", "FFF", "M.M", "MMM"],
            Self::Reed => &["P.P", "P.P", "M.M", "MMM", "MDM"],
            Self::BitterHerb => &["P.P", "DPD", ".D."],
            Self::Brushwood => &["T.T", ".TT", ".d."],
        }
    }

    /// Leaf color at the two ends of the foliage gene.
    fn leaf_range(self) -> ([u8; 3], [u8; 3]) {
        match self {
            Self::Broadleaf => ([104, 142, 62], [62, 112, 58]),
            Self::Conifer => ([46, 98, 70], [30, 78, 66]),
            Self::FruitTree => ([98, 150, 66], [64, 124, 60]),
            Self::BerryShrub => ([120, 154, 70], [80, 130, 64]),
            Self::Grain => ([188, 172, 84], [140, 156, 74]),
            Self::Reed => ([140, 160, 98], [104, 140, 98]),
            Self::BitterHerb => ([88, 78, 112], [62, 66, 96]),
            Self::Brushwood => ([150, 138, 78], [116, 120, 70]),
        }
    }
}

/// Colors for the tones a grid can name.
struct Tones {
    leaf: [[u8; 3]; 3],
    outline: [u8; 3],
    bark: [[u8; 3]; 3],
    /// Fruit or grain; leaf tones while there is nothing to pick.
    harvest: [[u8; 3]; 2],
    /// Petals and cattails, which show all year.
    accent: [[u8; 3]; 2],
}

impl Tones {
    fn new(look: PlantLook, plant: &PlantIndividual, temp_k: f32) -> Self {
        let frost = ((278.0 - temp_k) / 14.0).clamp(0.0, 1.0);
        let (from, to) = look.leaf_range();
        let green = lerp_rgb(from, to, plant.genome.foliage_hue());
        let evergreen = look == PlantLook::Conifer;
        let mid = if evergreen { green } else { lerp_rgb(green, [150, 104, 56], frost * 0.8) };
        let lit = if evergreen && frost > 0.6 { [226, 232, 230] } else { scale_rgb(mid, 1.24) };
        let shade = scale_rgb(mid, 0.74);
        let harvest = if plant.harvest_kg > VISIBLE_HARVEST_KG {
            let ripe = match look {
                PlantLook::Grain => [236, 192, 82],
                PlantLook::BitterHerb => [206, 74, 168],
                _ => lerp_rgb([210, 46, 44], [240, 158, 50], plant.genome.fruit_hue() * 4.0),
            };
            [ripe, scale_rgb(ripe, 0.72)]
        } else {
            [mid, shade]
        };
        let accent = match look {
            PlantLook::BitterHerb => [[186, 112, 214], [128, 66, 164]],
            _ => [[132, 84, 48], [92, 56, 32]],
        };
        Self {
            leaf: [lit, mid, shade],
            outline: scale_rgb(mid, 0.42),
            bark: [[142, 102, 66], [110, 77, 48], [78, 54, 34]],
            harvest,
            accent,
        }
    }

    fn of(&self, symbol: u8) -> Option<[u8; 3]> {
        Some(match symbol {
            b'O' => self.outline,
            b'L' => self.leaf[0],
            b'M' => self.leaf[1],
            b'D' => self.leaf[2],
            b'T' => self.bark[0],
            b't' => self.bark[1],
            b'd' => self.bark[2],
            b'F' => self.harvest[0],
            b'f' => self.harvest[1],
            b'P' => self.accent[0],
            b'p' => self.accent[1],
            _ => return None,
        })
    }
}

fn blit(img: &mut RgbImage, grid: Grid, tones: &Tones, foot: (i32, i32), scale: f32, flip: bool) {
    let (width, height) = (grid[0].len(), grid.len());
    blit_scaled(img, foot, (width as u32, height as u32), height as u32, scale, |x, y| {
        let x = if flip { width - 1 - x as usize } else { x as usize };
        match tones.of(grid[y as usize].as_bytes()[x]) {
            Some([r, g, b]) => [r, g, b, 255],
            None => [0; 4],
        }
    });
}

/// Draw a plant standing at `foot`, with `scale` screen pixels per sprite pixel at full size.
pub fn draw_pixel_plant(img: &mut RgbImage, plant: &PlantIndividual, foot: (f32, f32), scale: f32, temp_k: f32) {
    let look = PlantLook::of(&plant.genome);
    let tones = Tones::new(look, plant, temp_k);
    let foot = (foot.0.round() as i32, foot.1.round() as i32);
    let (grid, scale) = if plant.maturity_0_1 < SEEDLING_MATURITY {
        (SEEDLING, scale)
    } else {
        (look.grid(), scale * (0.6 + 0.4 * plant.maturity_0_1.min(1.0)))
    };
    let shadow = (grid[0].len() as f32 * 0.32 * scale).round().max(1.0) as i32;
    draw_pixel_shadow(img, foot.0, foot.1, shadow, scale.round() as i32);
    blit(img, grid, &tones, foot, scale, plant.id & 1 == 1);
}

/// Mark a plant on the zoomed-out map.
pub fn draw_plant_icon(img: &mut RgbImage, plant: &PlantIndividual, foot: (f32, f32), px_per_patch: f32, temp_k: f32) {
    let look = PlantLook::of(&plant.genome);
    let tones = Tones::new(look, plant, temp_k);
    let foot = (foot.0.round() as i32, foot.1.round() as i32);
    let grid = if px_per_patch < ICON_MIN_PX_PER_PATCH || plant.maturity_0_1 < SEEDLING_MATURITY {
        &["M"]
    } else {
        look.icon()
    };
    blit(img, grid, &tones, foot, 1.0, false);
}

const SEEDLING: Grid = &[
    ".LL.LL.",
    "LMMLMMD",
    ".DDMDD.",
    "...M...",
    "...M...",
    "..DMD..",
];

const BROADLEAF: Grid = &[
    ".......OOOOOO.......",
    ".....OOLLLLMMOO.....",
    "....OLLLLLMMMMMO....",
    "...OLLLLMMMMLLMMO...",
    "..OLLLMMMMLLLLMMDO..",
    "..OLLMMMMLLLLMMMDO..",
    ".OLLMMMMMMLLMMMMDDO.",
    ".OLMMLLLMMMMMMDMDDO.",
    "OLLMLLLLLMMMMDDMMDDO",
    "OLMMLLLLMMMMDDMMMDDO",
    "OMMMMLLMMMMMMMMMDDDO",
    "OMMMMMMMMDDMMMMDDDDO",
    ".OMMDDMMMDDDMMDDDDO.",
    ".ODMMDDMMMDDDDDDDDO.",
    "..ODDDDDMMMDDDDDDO..",
    "...OODDDDtDDDDDOO...",
    ".....OOOTtdOOOO.....",
    "........Ttd.........",
    "........Ttd.........",
    "........Ttd.........",
    "........Ttd.........",
    "........Ttd.........",
    ".......TTtdd........",
    "......TT.t.dd.......",
];

const CONIFER: Grid = &[
    ".......O.......",
    "......OLO......",
    "......OLO......",
    ".....OLMDO.....",
    ".....OLMDO.....",
    "....OLLMDDO....",
    "...OLLMMMDDO...",
    "....OLLMDDO....",
    "...OLLMMMDDO...",
    "..OLLLMMMDDDO..",
    ".OLLLMMMMMDDDO.",
    "...OLLMMMDDO...",
    "..OLLLMMMDDDO..",
    ".OLLLMMMMMDDDO.",
    "OLLLMMMMMMMDDDO",
    "...OLLMMMDDO...",
    "..OLLMMMMMDDO..",
    ".OLLLMMMMMDDDO.",
    "OLLLMMMMMMMDDDO",
    "OOODDDDDDDDDOOO",
    "......Ttd......",
    "......Ttd......",
    "......Ttd......",
];

const FRUIT_TREE: Grid = &[
    "......OOOOOO......",
    "....OOLLLLMMOO....",
    "...OLLLLMMMMMMO...",
    "..OLLFfLMMMFfMDO..",
    ".OLLLffMMMMffMMDO.",
    ".OLLMMMMFfMMMMDDO.",
    "OLLMMMMMffMMMFfDDO",
    "OLMFfMMMMMMMMffDDO",
    "OMMffMMMMFfMMMDDDO",
    "OMMMMMMMMffMMDDDDO",
    ".OMMFfMMMMMMDDDDO.",
    ".ODMffMMMFfDDDDDO.",
    "..ODDMMMMffDDDDO..",
    "...OODDDDtDDDOO...",
    ".....OOOTtdOO.....",
    "........Ttd.......",
    "........Ttd.......",
    "........Ttd.......",
    ".......TTtdd......",
];

const BERRY_SHRUB: Grid = &[
    ".....OOOOOO.....",
    "...OOLLLLMMOO...",
    "..OLLFfLMMMMMO..",
    ".OLLLffMMMFfMDO.",
    ".OLLMMMMMMffMDO.",
    "OLLMMFfMMMMMMDDO",
    "OLMMMffMMFfMMDDO",
    "OMFfMMMMMffMDDDO",
    "OMffMMMMMMMMDDDO",
    "ODMMMMFfMMDDDDDO",
    ".ODDMMffMDDDDDO.",
    "..OODDDttDDDOO..",
    "....OOOTdOOO....",
];

const GRAIN: Grid = &[
    "..F...F...F..",
    ".FfF.FfF.FfF.",
    ".FfF.FfF.FfF.",
    ".FfF.FfF.FfF.",
    "..f...f...f..",
    "..M...M...M..",
    "..M.L.M.L.M..",
    ".LM.L.M.L.ML.",
    ".LML.LML.LML.",
    "..ML.LML.LM..",
    "..MLLLMLLLM..",
    "...MLLMLLM...",
    "...DMLMLMD...",
    "....DDMDD....",
];

const REED: Grid = &[
    "...P........",
    "..PPp....P..",
    "..PPp...PPp.",
    "..PPp...PPp.",
    "..PPp...PPp.",
    "...M....PPp.",
    "...M.....M..",
    "...M..L..M..",
    "L..M..L..M.L",
    "L..M.LL..M.L",
    "LL.M.L...MLL",
    ".L.M.L.L.ML.",
    ".LLM.L.L.ML.",
    "..LMLL.LLML.",
    "..LML..LML..",
    "..DMLL.LML..",
    "...MDL.LMD..",
    "...DMDLDMD..",
    "....DMDMD...",
    "....DDDDD...",
];

const BITTER_HERB: Grid = &[
    "......P......",
    ".....PpP.....",
    "..P...P...P..",
    ".PpP..O..PpP.",
    "..P...D...P..",
    "..O.O.D.O.O..",
    "..D.MODOM.D..",
    "O.DOMMDMMOD.O",
    "MODMMDDDMMDOM",
    ".MMDFfDFfDMM.",
    "..MMffDffMM..",
    "O..MMDDDMM..O",
    "MMOMMDDDMMOMM",
    ".DDMMMDMMMDD.",
    "...DDDdDDD...",
];

const BRUSHWOOD: Grid = &[
    ".T....L....T...",
    ".dT..LMD..Td.L.",
    "..dT..T..Td.LMD",
    "L..dT.d.Td...T.",
    "MD..dTdTd...Td.",
    ".T...dTd...Td..",
    ".dT...T..TTd...",
    "..dTT.T.Td.....",
    "....dTTTd..L...",
    "..L..dTd..LMD..",
    ".LMTT.T.TTTd...",
    "....dTTTd......",
    ".....TTd.......",
    ".....Ttd.......",
];

#[cfg(test)]
mod tests {
    use super::*;
    use soc_core::{SplitMix64, WorldPos};

    const LOOKS: [PlantLook; 8] = [
        PlantLook::Broadleaf,
        PlantLook::Conifer,
        PlantLook::FruitTree,
        PlantLook::BerryShrub,
        PlantLook::Grain,
        PlantLook::Reed,
        PlantLook::BitterHerb,
        PlantLook::Brushwood,
    ];

    fn plant(genome: FloraGenome, maturity_0_1: f32) -> PlantIndividual {
        PlantIndividual {
            id: 2,
            pos: WorldPos::new(0.0, 0.0, 0),
            body_mat_id: genome.stem_archetype_id(),
            harvest_mat_id: genome.harvest_archetype_id(),
            genome,
            body_kg: 5.0,
            harvest_kg: 1.0,
            maturity_0_1,
            generation: 0,
        }
    }

    #[test]
    fn every_grid_is_rectangular_and_uses_known_tones() {
        let tones = Tones::new(PlantLook::Broadleaf, &plant(FloraGenome::default(), 1.0), 295.0);
        for grid in LOOKS.iter().flat_map(|l| [l.grid(), l.icon()]).chain([SEEDLING]) {
            for row in grid {
                assert_eq!(row.len(), grid[0].len(), "{row}");
                for symbol in row.bytes().filter(|s| *s != b'.') {
                    assert!(tones.of(symbol).is_some(), "unknown tone {}", symbol as char);
                }
            }
        }
    }

    /// Every look can occur, and any two of them differ in most of the pixels they cover.
    #[test]
    fn plants_are_easy_to_tell_apart() {
        // No wild plant starts as brushwood; it takes a lineage that loses both height and seed.
        let mut brushwood = FloraGenome::default();
        brushwood.genes[3] = 0.2;
        let mut rng = SplitMix64::new(7);
        let wild = (0..4_000).map(|i| FloraGenome::sample_wild(i as f32 * 0.1, 0.5, &mut rng));

        let mut drawn: Vec<(PlantLook, RgbImage, RgbImage)> = Vec::new();
        for genome in std::iter::once(brushwood).chain(wild) {
            let look = PlantLook::of(&genome);
            if drawn.iter().any(|(seen, ..)| *seen == look) {
                continue;
            }
            let p = plant(genome, 1.0);
            let (mut near, mut far) = (RgbImage::new(40, 40), RgbImage::new(9, 9));
            draw_pixel_plant(&mut near, &p, (20.0, 34.0), 1.0, 295.0);
            draw_plant_icon(&mut far, &p, (4.0, 7.0), 10.0, 295.0);
            drawn.push((look, near, far));
        }
        assert_eq!(drawn.len(), LOOKS.len(), "missing looks: {:?}", drawn.iter().map(|d| d.0).collect::<Vec<_>>());

        let far_apart = |a: &RgbImage, b: &RgbImage| {
            let (mut covered, mut different) = (0, 0);
            for (p, q) in a.pixels().zip(b.pixels()).filter(|(p, q)| p.0 != [0; 3] || q.0 != [0; 3]) {
                covered += 1;
                let gap: i32 = (0..3).map(|c| (i32::from(p.0[c]) - i32::from(q.0[c])).abs()).sum();
                different += i32::from(gap > 48);
            }
            f64::from(different) / f64::from(covered)
        };
        for (i, a) in drawn.iter().enumerate() {
            for b in &drawn[..i] {
                let (near, far) = (far_apart(&a.1, &b.1), far_apart(&a.2, &b.2));
                assert!(near > 0.5 && far > 0.3, "{:?} and {:?} look alike: {near:.2} close, {far:.2} on the map", a.0, b.0);
            }
        }
    }
}
