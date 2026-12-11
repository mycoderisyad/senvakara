//! Synthetic but realistic series: CPU-like noise with spikes and busy periods, memory-like
//! ramps with restarts, bursty network, and gaps where the agent sent nothing.

/// Sample interval of the finest tier (MONITORING.md §5.1): 15 s.
pub const STEP: f64 = 15.0;

pub struct Series {
    pub name: String,
    /// Seconds since the start of the data, ascending.
    pub t: Vec<f64>,
    /// NaN where there is no data.
    pub v: Vec<f32>,
    pub color: [u8; 3],
    pub kind: Kind,
    rng: Rng,
    state: f32,
    phase: f64,
    outage_period: usize,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    Cpu,
    Memory,
    Network,
}

/// Host hues of docs/DESIGN.md, one per series.
pub const HUES: [[u8; 3]; 8] = [
    [0x5b, 0xc4, 0xae],
    [0x6f, 0xa8, 0xf5],
    [0xa5, 0x8b, 0xf0],
    [0xe4, 0x87, 0xb8],
    [0xee, 0x9a, 0x62],
    [0xd9, 0xbe, 0x5a],
    [0x86, 0xce, 0x77],
    [0x5c, 0xc3, 0xdc],
];

pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }
    pub fn next_u64(&mut self) -> u64 {
        // xorshift64*
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    pub fn f32(&mut self) -> f32 {
        (self.next_u64() >> 40) as f32 / (1u64 << 24) as f32
    }
    pub fn normal(&mut self) -> f32 {
        // Sum of uniforms: good enough for noise.
        (0..4).map(|_| self.f32()).sum::<f32>() - 2.0
    }
}

impl Series {
    pub fn new(index: usize, chart: usize, points: usize) -> Self {
        // One unit per chart (CPU, memory or network of several components).
        let kind = match chart % 3 {
            0 => Kind::Cpu,
            1 => Kind::Memory,
            _ => Kind::Network,
        };
        let name = match kind {
            Kind::Cpu => format!("cpu {index}"),
            Kind::Memory => format!("mem {index}"),
            Kind::Network => format!("net {index}"),
        };
        let mut s = Series {
            name,
            t: Vec::with_capacity(points + 4096),
            v: Vec::with_capacity(points + 4096),
            color: HUES[index % HUES.len()],
            kind,
            rng: Rng::new((chart * 31 + index * 7 + 1) as u64),
            state: 0.3,
            phase: index as f64 * 4321.0,
            outage_period: 2160 + (index * 37 + chart * 11) % 300,
        };
        for _ in 0..points {
            s.push_next();
        }
        s
    }

    /// Appends the next sample (one per STEP), as the live view does on auto refresh.
    pub fn push_next(&mut self) {
        let i = self.t.len();
        let t = i as f64 * STEP;
        // Gaps: a 40-minute outage every ~9 hours (shifted per series), and single lost samples.
        let outage = {
            let phase = (i + 700 * self.outage_period % 2000) % self.outage_period;
            phase >= 1500 && phase < 1660
        };
        let v = if outage || self.rng.f32() < 0.002 {
            f32::NAN
        } else {
            self.value(t)
        };
        self.t.push(t);
        self.v.push(v);
    }

    fn value(&mut self, t: f64) -> f32 {
        let t = t + self.phase;
        let day = (t / 86400.0 * std::f64::consts::TAU).sin() as f32;
        match self.kind {
            Kind::Cpu => {
                // AR(1) noise around a daily pattern, busy periods and one-sample spikes.
                let base = 0.18 + 0.08 * day;
                self.state = 0.85 * self.state + 0.15 * base + 0.03 * self.rng.normal();
                let mut v = self.state;
                if ((t / 3600.0) as u64).wrapping_mul(2654435761) % 11 == 0 {
                    v += 0.45;
                }
                if self.rng.f32() < 0.003 {
                    v = 0.92 + 0.08 * self.rng.f32();
                }
                (v * 100.0).clamp(0.0, 100.0)
            }
            Kind::Memory => {
                // Slow leak, restart every ~11 h back to the baseline.
                let cycle = (t % 39600.0) / 39600.0;
                let v = 420.0 + 900.0 * cycle as f32 + 6.0 * self.rng.normal();
                v.max(0.0)
            }
            Kind::Network => {
                let burst = if self.rng.f32() < 0.02 {
                    40.0 * self.rng.f32()
                } else {
                    0.0
                };
                self.state = 0.7 * self.state + 0.3 * (2.0 + 1.5 * day + burst);
                (self.state + 0.4 * self.rng.normal()).max(0.0)
            }
        }
    }

    pub fn range(&self) -> (f32, f32) {
        match self.kind {
            Kind::Cpu => (0.0, 100.0),
            Kind::Memory => (0.0, 1400.0),
            Kind::Network => (0.0, 30.0),
        }
    }

    pub fn unit(&self) -> &'static str {
        match self.kind {
            Kind::Cpu => "%",
            Kind::Memory => " MB",
            Kind::Network => " MB/s",
        }
    }

    /// Index of the first sample at or after `t`.
    pub fn index_at(&self, t: f64) -> usize {
        self.t.partition_point(|&x| x < t)
    }
}
