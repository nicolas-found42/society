//! The air between living bodies, simulated molecule by molecule.
//!
//! [`AirSample`] is a cube of air 14 to 35 nm wide with one simulated molecule for each real one.
//! Molecules fly straight and collide in pairs, with the chance their sizes and speeds give them
//! (Bird's direct simulation Monte Carlo). They can also bounce between two skins and carry warmth
//! from one to the other. [`StillAir`] watches such samples for a few thousand collisions per
//! molecule and reads off how well air passes on heat and gases. Bodies that touch use those
//! results, because the air between them holds far too many molecules to follow each one.
//!
//! Nothing here is fitted to those results. Molecules are described only by their mass and by the
//! size and stickiness that explain how viscous each gas is.
//!
//! Units inside a sample: nanometers, picoseconds, atomic mass units and kelvin.

use soc_core::SplitMix64;
use std::sync::LazyLock;

/// Energy per kelvin (amu nm^2 / ps^2).
const BOLTZMANN: f32 = 0.008_314_463;
/// Molecules in a cubic nanometer at one atmosphere, times the temperature (K).
const PER_NM3_K: f32 = 7.338_94;
/// Share of collisions in which two molecules also trade spin energy.
const SPIN_EXCHANGE: f32 = 0.2;
/// How far collisions favor small deflections. This value gives momentum and matter the ratio of
/// cross sections that Lennard-Jones molecules have near room temperature (1.10).
const FORWARD_SCATTER: f32 = 1.158;

/// A gas that living bodies breathe or sweat.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Gas {
    Nitrogen,
    Oxygen,
    CarbonDioxide,
    Water,
}

impl Gas {
    pub const ALL: [Self; 4] = [Self::Nitrogen, Self::Oxygen, Self::CarbonDioxide, Self::Water];
    /// Gases that are too thin in air for their molecules to meet each other.
    const TRACE: [Self; 2] = [Self::CarbonDioxide, Self::Water];

    /// Mass of one molecule (amu), equal to grams per mole.
    pub const fn mass_amu(self) -> f32 {
        match self {
            Self::Nitrogen => 28.013,
            Self::Oxygen => 31.998,
            Self::CarbonDioxide => 44.009,
            Self::Water => 18.015,
        }
    }

    /// Lennard-Jones diameter (nm) and well depth (K), from viscosity: Svehla, NASA TR R-132 (1962).
    /// Water is the exception. Its dipole pulls on other water but hardly on nitrogen or oxygen, so
    /// it uses the core that is left without the dipole (Rowlinson, in Pramana 15, 407).
    const fn lennard_jones(self) -> (f32, f32) {
        match self {
            Self::Nitrogen => (0.3798, 71.4),
            Self::Oxygen => (0.3467, 106.7),
            Self::CarbonDioxide => (0.3941, 195.2),
            Self::Water => (0.2725, 356.0),
        }
    }

    fn is_trace(self) -> bool {
        Self::TRACE.contains(&self)
    }
}

/// Collision area (nm^2) of two gases at `temp_k`: the Lennard-Jones diffusion cross section
/// (Neufeld's fit), widened to make up for the small deflections of [`FORWARD_SCATTER`].
fn collision_area_nm2(a: Gas, b: Gas, temp_k: f32) -> f32 {
    let ((size_a, well_a), (size_b, well_b)) = (a.lennard_jones(), b.lennard_jones());
    let size = 0.5 * (size_a + size_b);
    let t = temp_k / (well_a * well_b).sqrt();
    let pull = 1.060_36 / t.powf(0.156_10)
        + 0.193_00 / (0.476_35 * t).exp()
        + 1.035_87 / (1.529_96 * t).exp()
        + 1.764_74 / (3.894_11 * t).exp();
    std::f32::consts::PI * size * size * pull * 0.5 * (FORWARD_SCATTER + 1.0)
}

/// Molecules in a cube of air at one atmosphere, each standing for one real molecule.
#[derive(Debug, Clone)]
pub struct AirSample {
    temp_k: f32,
    side_nm: f32,
    step_ps: f32,
    /// Temperature of the skins at the left and right of the cube. Without skins the air goes on.
    skins_k: Option<[f32; 2]>,
    /// Energy the molecules have brought each skin.
    brought: [f64; 2],
    gas: Vec<Gas>,
    place_nm: Vec<[f32; 3]>,
    velocity: Vec<[f32; 3]>,
    /// Energy of rotation. Every molecule spins about two axes, which is exact for N2, O2 and CO2.
    spin: Vec<f32>,
    area: [[f32; 4]; 4],
    /// Largest collision area times approach speed seen so far, and the unused share of a pair.
    fastest_sweep: f32,
    spare_pairs: f32,
    /// Cosine of the deflection angle, by how centrally two molecules meet.
    deflection: [f32; 257],
    rng: SplitMix64,
}

impl AirSample {
    /// Open air: `air` molecules of nitrogen and oxygen, plus `trace` molecules of carbon dioxide
    /// and of water.
    pub fn open(temp_k: f32, air: usize, trace: [usize; 2], seed: u64) -> Self {
        let mut gas = vec![Gas::Nitrogen; air - air * 21 / 100];
        gas.resize(air, Gas::Oxygen);
        for (kind, count) in Gas::TRACE.into_iter().zip(trace) {
            gas.resize(gas.len() + count, kind);
        }
        let per_nm3 = PER_NM3_K / temp_k;
        let side_nm = (air as f32 / per_nm3).cbrt();
        let area = Gas::ALL.map(|a| {
            Gas::ALL.map(|b| if a.is_trace() && b.is_trace() { 0.0 } else { collision_area_nm2(a, b, temp_k) })
        });
        let sweep = area[0][0] * 4.0 * (BOLTZMANN * temp_k / (std::f32::consts::PI * Gas::Nitrogen.mass_amu())).sqrt();
        let mut rng = SplitMix64::new(seed);
        let place_nm = gas.iter().map(|_| [(); 3].map(|()| side_nm * rng.next_f32())).collect();
        let velocity = gas
            .iter()
            .map(|g| {
                let spread = (BOLTZMANN * temp_k / g.mass_amu()).sqrt();
                [(); 3].map(|()| spread * rng.next_normal_f32())
            })
            .collect();
        let spin = gas.iter().map(|_| -BOLTZMANN * temp_k * (1.0 - rng.next_f32()).ln()).collect();
        let mut sample = Self {
            temp_k,
            side_nm,
            step_ps: 0.25 / (per_nm3 * sweep),
            skins_k: None,
            brought: [0.0; 2],
            gas,
            place_nm,
            velocity,
            spin,
            area,
            fastest_sweep: 3.0 * sweep,
            spare_pairs: 0.0,
            deflection: std::array::from_fn(|i| 2.0 * (i as f32 / 256.0).powf(1.0 / FORWARD_SCATTER) - 1.0),
            rng,
        };
        sample.settle();
        sample
    }

    /// Air caught between two skins, where every molecule that lands leaves as warm as the skin.
    pub fn between_skins(skins_k: [f32; 2], air: usize, trace: [usize; 2], seed: u64) -> Self {
        Self { skins_k: Some(skins_k), ..Self::open(0.5 * (skins_k[0] + skins_k[1]), air, trace, seed) }
    }

    /// Change how warm the skins are.
    pub fn set_skins_k(&mut self, skins_k: [f32; 2]) {
        self.skins_k = Some(skins_k);
    }

    /// Remove the drift and temperature error of a random start.
    fn settle(&mut self) {
        let mass: f32 = self.gas.iter().map(|g| g.mass_amu()).sum();
        let mut drift = [0.0f32; 3];
        for (g, v) in self.gas.iter().zip(&self.velocity) {
            for (d, v) in drift.iter_mut().zip(v) {
                *d += g.mass_amu() * v / mass;
            }
        }
        for v in &mut self.velocity {
            for (v, d) in v.iter_mut().zip(drift) {
                *v -= d;
            }
        }
        let wanted = 2.5 * BOLTZMANN * self.temp_k * self.gas.len() as f32;
        let scale = wanted / self.energy();
        self.velocity.iter_mut().flatten().for_each(|v| *v *= scale.sqrt());
        self.spin.iter_mut().for_each(|e| *e *= scale);
    }

    /// Side of the cube (nm).
    pub fn side_nm(&self) -> f32 {
        self.side_nm
    }

    /// Each molecule's gas, place in the cube (nm) and velocity (nm/ps, which is km/s).
    pub fn molecules(&self) -> impl Iterator<Item = (Gas, [f32; 3], [f32; 3])> + '_ {
        self.gas.iter().zip(&self.place_nm).zip(&self.velocity).map(|((g, p), v)| (*g, *p, *v))
    }

    /// Total energy of motion and rotation (amu nm^2 / ps^2).
    pub fn energy(&self) -> f32 {
        let motion: f32 = self.gas.iter().zip(&self.velocity).map(|(g, v)| 0.5 * g.mass_amu() * dot(*v, *v)).sum();
        motion + self.spin.iter().sum::<f32>()
    }

    /// Let every molecule fly for `ps` picoseconds, then let those that met collide. Longer than a
    /// quarter of the mean time between collisions is too coarse.
    pub fn advance(&mut self, ps: f32) {
        if let Some(skins_k) = self.skins_k {
            for i in 0..self.gas.len() {
                self.fly_between(i, skins_k, ps);
            }
        } else {
            for (place, v) in self.place_nm.iter_mut().zip(&self.velocity) {
                for (p, v) in place.iter_mut().zip(v) {
                    *p += v * ps;
                }
            }
        }
        let n = self.gas.len() as u64;
        let pairs = 0.5 * (n * n) as f32 * self.fastest_sweep * ps / self.side_nm.powi(3) + self.spare_pairs;
        self.spare_pairs = pairs.fract();
        for _ in 0..pairs as u32 {
            // One draw picks both molecules. The cube is smaller than the distance between two
            // collisions, so any two molecules in it are close enough to meet.
            let draw = self.rng.next_u64();
            let [i, j] = [draw >> 32, draw & 0xFFFF_FFFF].map(|half| ((half * n) >> 32) as usize);
            let area = self.area[self.gas[i] as usize][self.gas[j] as usize];
            if i == j || area == 0.0 {
                continue;
            }
            let approach: [f32; 3] = std::array::from_fn(|k| self.velocity[i][k] - self.velocity[j][k]);
            let speed = dot(approach, approach).sqrt();
            let sweep = area * speed;
            self.fastest_sweep = self.fastest_sweep.max(sweep);
            if sweep > self.rng.next_f32() * self.fastest_sweep {
                self.collide(i, j, approach, speed);
            }
        }
    }

    /// Fly one molecule for `ps`, bouncing off each skin it meets on the way.
    fn fly_between(&mut self, i: usize, skins_k: [f32; 2], mut ps: f32) {
        loop {
            let (place, v) = (&mut self.place_nm[i], &mut self.velocity[i]);
            let x = place[0] + v[0] * ps;
            let skin = usize::from(x > self.side_nm);
            let edge = [0.0, self.side_nm][skin];
            let flown = if (0.0..=self.side_nm).contains(&x) { ps } else { (edge - place[0]) / v[0] };
            for (p, v) in place.iter_mut().zip(&*v) {
                *p += v * flown;
            }
            if flown == ps {
                return;
            }
            place[0] = edge;
            ps = (ps - flown).max(0.0);
            // The molecule sticks for a moment, trades its energy for the skin's warmth and leaves.
            let mass = self.gas[i].mass_amu();
            let warmth = BOLTZMANN * skins_k[skin];
            let arrived = 0.5 * mass * dot(*v, *v) + self.spin[i];
            let away = (-2.0 * warmth / mass * (1.0 - self.rng.next_f32()).ln()).sqrt();
            let along = (warmth / mass).sqrt();
            *v = [if skin == 0 { away } else { -away }, along * self.rng.next_normal_f32(), along * self.rng.next_normal_f32()];
            self.spin[i] = -warmth * (1.0 - self.rng.next_f32()).ln();
            self.brought[skin] += f64::from(arrived - 0.5 * mass * dot(*v, *v) - self.spin[i]);
        }
    }

    fn collide(&mut self, i: usize, j: usize, approach: [f32; 3], speed: f32) {
        let (mass_i, mass_j) = (self.gas[i].mass_amu(), self.gas[j].mass_amu());
        let (share_i, share_j) = (mass_i / (mass_i + mass_j), mass_j / (mass_i + mass_j));

        let mut speed_after = speed;
        if self.rng.next_f32() < SPIN_EXCHANGE {
            // Share the energy of the pair afresh between flight and rotation. The middle one of
            // three even draws has the spread that two spinning molecules have in warm gas.
            let reduced = 0.5 * share_i * mass_j;
            let energy = reduced * speed * speed + self.spin[i] + self.spin[j];
            let [a, b, c] = [(); 3].map(|()| self.rng.next_f32());
            let flight = a.min(b).max(a.max(b).min(c));
            let spin = energy * (1.0 - flight);
            let split = self.rng.next_f32();
            self.spin[i] = spin * split;
            self.spin[j] = spin - self.spin[i];
            speed_after = (energy * flight / reduced).sqrt();
        }

        let along = approach.map(|v| v / speed.max(1e-9));
        let across = self.deflect(along);
        for k in 0..3 {
            let center = share_i * self.velocity[i][k] + share_j * self.velocity[j][k];
            self.velocity[i][k] = center + share_j * speed_after * across[k];
            self.velocity[j][k] = center - share_i * speed_after * across[k];
        }
    }

    /// A random direction at a random deflection from the unit vector `along`.
    fn deflect(&mut self, along: [f32; 3]) -> [f32; 3] {
        let at = self.rng.next_f32() * 256.0;
        let (low, part) = (at as usize, at.fract());
        let cos = self.deflection[low] + part * (self.deflection[low + 1] - self.deflection[low]);
        let sin = (1.0 - cos * cos).max(0.0).sqrt();
        // An even direction around the axis, without trigonometry.
        let (x, y, square) = loop {
            let draw = self.rng.next_u64();
            let [x, y] = [draw >> 32, draw & 0xFFFF_FFFF].map(|half| half as f32 * (2.0 / 4_294_967_296.0) - 1.0);
            let square = x * x + y * y;
            if square <= 1.0 && square > 1e-8 {
                break (x, y, square);
            }
        };
        // Two unit vectors at right angles to `along` (Duff and others, 2017).
        let sign = 1.0f32.copysign(along[2]);
        let a = -1.0 / (sign + along[2]);
        let b = along[0] * along[1] * a;
        let side = [1.0 + sign * along[0] * along[0] * a, sign * b, -sign * along[0]];
        let up = [b, sign + along[1] * along[1] * a, -along[1]];
        let turn = sin / square.sqrt();
        std::array::from_fn(|k| cos * along[k] + turn * (x * side[k] + y * up[k]))
    }

    /// Mean squared distance of each gas from the origin (nm^2).
    fn wandered_nm2(&self) -> [f64; 4] {
        let (mut sum, mut count) = ([0.0f64; 4], [0u32; 4]);
        for (g, place) in self.gas.iter().zip(&self.place_nm) {
            sum[*g as usize] += f64::from(dot(*place, *place));
            count[*g as usize] += 1;
        }
        std::array::from_fn(|g| sum[g] / f64::from(count[g].max(1)))
    }

    /// Heat the molecules carry past each other, summed over the sample (amu nm^3 / ps^3).
    fn heat_current(&self) -> [f64; 3] {
        let usual = 3.5 * BOLTZMANN * self.temp_k;
        let mut current = [0.0f64; 3];
        for ((g, v), spin) in self.gas.iter().zip(&self.velocity).zip(&self.spin) {
            let surplus = 0.5 * g.mass_amu() * dot(*v, *v) + spin - usual;
            for (c, v) in current.iter_mut().zip(v) {
                *c += f64::from(surplus * v);
            }
        }
        current
    }
}

#[inline]
fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// How well the still air between two bodies passes on heat and gases, read off its molecules.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StillAir {
    /// Heat that crosses a meter of air per kelvin (W/(m K)).
    pub conductivity_w_m_k: f64,
    /// How fast carbon dioxide and water spread at one atmosphere (m^2/s).
    pub carbon_dioxide_m2_s: f64,
    pub water_m2_s: f64,
}

impl StillAir {
    /// Temperature of air caught between two warm skins (K).
    pub const TEMP_K: f32 = 305.0;

    /// What laboratories measure at one atmosphere, brought to the same temperature: conductivity
    /// from the CRC Handbook, carbon dioxide and water from Massman (1998).
    pub const MEASURED: Self = Self {
        conductivity_w_m_k: 0.0266,
        carbon_dioxide_m2_s: 1.69e-5,
        water_m2_s: 2.66e-5,
    };

    /// The result every world shares, simulated the first time two bodies need it.
    pub fn get() -> &'static Self {
        static AIR: LazyLock<StillAir> = LazyLock::new(StillAir::observe);
        &AIR
    }

    /// Largest gap between the results and [`Self::MEASURED`], as a share of the measured value.
    pub fn largest_error(&self) -> f64 {
        let values = |air: &Self| [air.conductivity_w_m_k, air.carbon_dioxide_m2_s, air.water_m2_s];
        values(self).into_iter().zip(values(&Self::MEASURED)).map(|(got, want)| (got / want - 1.0).abs()).fold(0.0, f64::max)
    }

    /// Simulate the molecules. The samples are small, so results scatter by about 5%.
    fn observe() -> Self {
        let [.., carbon_dioxide_m2_s, water_m2_s] = observe_spread(256, 6, 1);
        Self { conductivity_w_m_k: observe_conductivity(64, 19_200, 1), carbon_dioxide_m2_s, water_m2_s }
    }
}

/// Watch how fast the heat current of `air` molecules forgets itself (Green-Kubo).
fn observe_conductivity(air: usize, steps: usize, seed: u64) -> f64 {
    const LAGS: usize = 40;
    let mut sample = AirSample::open(StillAir::TEMP_K, air, [0; 2], seed);
    let ps = sample.step_ps;
    let mut history = [[0.0f64; 3]; LAGS + 1];
    let mut memory = [0.0f64; LAGS + 1];
    for t in 0..2 * LAGS + steps {
        sample.advance(ps);
        let now = sample.heat_current();
        history[t % (LAGS + 1)] = now;
        if t >= 2 * LAGS {
            for (lag, m) in memory.iter_mut().enumerate() {
                let then = history[(t - lag) % (LAGS + 1)];
                *m += now[0] * then[0] + now[1] * then[1] + now[2] * then[2];
            }
        }
    }
    let area = memory[1..LAGS].iter().sum::<f64>() + 0.5 * (memory[0] + memory[LAGS]);
    let (t, volume) = (f64::from(StillAir::TEMP_K), f64::from(sample.side_nm).powi(3));
    // One amu nm / (ps^3 K) is 1.66054 W/(m K).
    1.660_54 * area * f64::from(ps) / (3.0 * steps as f64 * volume * f64::from(BOLTZMANN) * t * t)
}

/// Watch how far each gas wanders from a point (m^2/s), in `spans` stretches of 24 collisions.
fn observe_spread(air: usize, spans: usize, seed: u64) -> [f64; 4] {
    // A molecule keeps its heading for a few collisions; count distance only after that.
    const FROM: usize = 32;
    const TO: usize = 96;
    let mut sample = AirSample::open(StillAir::TEMP_K, air, [air / 2; 2], seed);
    let ps = sample.step_ps;
    let mut gained = [0.0f64; 4];
    for _ in 0..spans {
        sample.place_nm.fill([0.0; 3]);
        for step in 1..=TO {
            sample.advance(ps);
            if step == FROM {
                let early = sample.wandered_nm2();
                gained.iter_mut().zip(early).for_each(|(g, e)| *g -= e);
            }
        }
        let late = sample.wandered_nm2();
        gained.iter_mut().zip(late).for_each(|(g, l)| *g += l);
    }
    // One nm^2/ps is 1e-6 m^2/s, and distance squared grows by six times the spread.
    let watched_ps = f64::from(ps) * (TO - FROM) as f64 * spans as f64;
    gained.map(|g| g / (6.0 * watched_ps) * 1e-6)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn within(got: f64, want: f64, share: f64) -> bool {
        (got / want - 1.0).abs() <= share
    }

    #[test]
    fn collisions_keep_momentum_and_energy() {
        let mut air = AirSample::open(300.0, 400, [50, 50], 7);
        let momentum = |air: &AirSample| -> [f32; 3] {
            std::array::from_fn(|k| air.gas.iter().zip(&air.velocity).map(|(g, v)| g.mass_amu() * v[k]).sum())
        };
        let (energy, before) = (air.energy(), momentum(&air));
        let typical: f32 = air.gas.iter().map(|g| (BOLTZMANN * 300.0 * g.mass_amu()).sqrt()).sum();
        for _ in 0..2_000 {
            air.advance(air.step_ps);
        }
        assert!((air.energy() / energy - 1.0).abs() < 1e-4, "energy {energy} -> {}", air.energy());
        for (now, before) in momentum(&air).into_iter().zip(before) {
            assert!((now - before).abs() < 1e-4 * typical, "momentum {before} -> {now}");
        }
    }

    #[test]
    fn collisions_warm_every_gas_and_every_spin_alike() {
        // Put all the energy into the flight of nitrogen, then let the molecules sort it out.
        let mut air = AirSample::open(300.0, 1_000, [400, 400], 11);
        let total = air.energy();
        air.spin.fill(0.0);
        for (g, v) in air.gas.iter().zip(&mut air.velocity) {
            if *g != Gas::Nitrogen {
                *v = [0.0; 3];
            }
        }
        let scale = (total / air.energy()).sqrt();
        air.velocity.iter_mut().flatten().for_each(|v| *v *= scale);
        for _ in 0..400 {
            air.advance(air.step_ps);
        }
        let (mut flight, mut speed, mut spin, mut count) = ([0.0f64; 4], [0.0f64; 4], [0.0f64; 4], [0.0f64; 4]);
        for _ in 0..200 {
            air.advance(air.step_ps);
            for ((g, v), e) in air.gas.iter().zip(&air.velocity).zip(&air.spin) {
                let g = *g as usize;
                let square = f64::from(dot(*v, *v));
                flight[g] += square;
                speed[g] += square.sqrt();
                spin[g] += f64::from(*e);
                count[g] += 1.0;
            }
        }
        let warmth = f64::from(BOLTZMANN * 300.0);
        for g in Gas::ALL {
            let (i, mass) = (g as usize, f64::from(g.mass_amu()));
            let flight = 0.5 * mass * flight[i] / count[i] / (1.5 * warmth);
            let spin = spin[i] / count[i] / warmth;
            let speed = speed[i] / count[i] / (8.0 * warmth / (std::f64::consts::PI * mass)).sqrt();
            println!("{g:?}: flight {flight:.3}, spin {spin:.3}, mean speed {speed:.3} of theory");
            assert!(within(flight, 1.0, 0.03) && within(spin, 1.0, 0.03) && within(speed, 1.0, 0.03), "{g:?}");
        }
    }

    #[test]
    fn molecules_carry_warmth_from_the_warm_skin_to_the_cool_one() {
        let mut air = AirSample::between_skins([320.0, 290.0], 1_000, [0; 2], 5);
        for _ in 0..50 {
            air.advance(air.step_ps);
        }
        let (start, warm_start) = (air.brought, air.energy());
        let steps = 2_000;
        for _ in 0..steps {
            air.advance(air.step_ps);
        }
        let [from_warm, to_cool] = [start[0] - air.brought[0], air.brought[1] - start[1]];
        let kept = f64::from(air.energy() - warm_start);
        assert!((from_warm - to_cool - kept).abs() < 1e-3 * from_warm, "{from_warm} left, {to_cool} arrived, {kept} stayed");
        assert!(air.molecules().all(|(_, p, _)| (0.0..=air.side_nm()).contains(&p[0])));

        // Over so short a gap most molecules cross without a collision. Kinetic theory for that:
        // 6 p sqrt(k / (8 pi m T)) per kelvin, in series with the conductivity of thicker air.
        let mass = 0.79 * 28.013 + 0.21 * 31.998;
        let pressure = f64::from(PER_NM3_K * BOLTZMANN);
        let straight = 6.0 * pressure * (f64::from(BOLTZMANN) / (8.0 * std::f64::consts::PI * mass * 305.0)).sqrt();
        let thick = 0.0266 / 1.660_54 / f64::from(air.side_nm);
        let expected = 30.0 / (1.0 / straight + 1.0 / thick);
        let watched = f64::from(air.step_ps) * f64::from(steps) * f64::from(air.side_nm).powi(2);
        let got = 0.5 * (from_warm + to_cool) / watched;
        println!("heat across {:.1} nm: {:.4} of theory", air.side_nm, got / expected);
        assert!(within(got, expected, 0.06), "{got} against {expected}");
    }

    #[test]
    fn still_air_matches_laboratory_measurements() {
        let air = StillAir::get();
        println!("{air:?}");
        assert!(air.largest_error() < 0.12, "{air:?}");
    }
}
