//! C# `System.Random`（seed 付き。subtract 式の互換実装）の正確な移植。
//!
//! .NET は seed 付き `new Random(seed)` では歴史的な Knuth の減算式ジェネレータを使う
//! （.NET 6 以降も seed 指定ではこの互換実装のまま）。合成録画の信号を C# 版と
//! ビット単位で一致させるため、内部状態の更新順・範囲補正・`Sample` の
//! 係数（1.0 / Int32.MaxValue）まで同じにしてある。

/// C# `System.Random` と同じ内部状態（`SeedArray`・`inext`・`inextp`）。
pub struct DotNetRandom {
    seed_array: [i32; 56],
    inext: usize,
    inextp: usize,
}

const MBIG: i32 = i32::MAX; // 2147483647
const MSEED: i32 = 161_803_398;

impl DotNetRandom {
    /// `new Random(seed)` と同じ初期化。
    pub fn new(seed: i32) -> Self {
        let mut seed_array = [0i32; 56];
        let subtraction = if seed == i32::MIN {
            i32::MAX
        } else {
            seed.abs()
        };
        let mut mj = MSEED - subtraction;
        seed_array[55] = mj;
        let mut mk: i32 = 1;
        for i in 1..55usize {
            let ii = (21 * i) % 55;
            seed_array[ii] = mk;
            mk = mj - mk;
            if mk < 0 {
                mk += MBIG;
            }
            mj = seed_array[ii];
        }
        // 4 回捨てて初期値を拡散する（C# と同じ回数）。
        for _ in 0..4 {
            for i in 1..56usize {
                seed_array[i] -= seed_array[1 + (i + 30) % 55];
                if seed_array[i] < 0 {
                    seed_array[i] += MBIG;
                }
            }
        }

        Self {
            seed_array,
            inext: 0,
            inextp: 21,
        }
    }

    /// C# `InternalSample()`。
    fn internal_sample(&mut self) -> i32 {
        self.inext += 1;
        if self.inext >= 56 {
            self.inext = 1;
        }
        self.inextp += 1;
        if self.inextp >= 56 {
            self.inextp = 1;
        }

        let mut ret = self.seed_array[self.inext] - self.seed_array[self.inextp];
        if ret == MBIG {
            ret -= 1;
        }
        if ret < 0 {
            ret += MBIG;
        }
        self.seed_array[self.inext] = ret;
        ret
    }

    /// C# `Sample()` = `InternalSample() * (1.0 / MBIG)`。戻り値は [0, 1)。
    pub fn sample(&mut self) -> f64 {
        self.internal_sample() as f64 * (1.0 / MBIG as f64)
    }

    /// C# `Next()`。
    #[allow(dead_code)]
    pub fn next(&mut self) -> i32 {
        self.internal_sample()
    }

    /// C# `Next(maxValue)`。`Sample() * maxValue` を int へ切り捨て。
    pub fn next_max(&mut self, max_value: i32) -> i32 {
        (self.sample() * max_value as f64) as i32
    }

    /// C# `Next(minValue, maxValue)`（差が `int.MaxValue` 以下の経路）。
    pub fn next_range(&mut self, min_value: i32, max_value: i32) -> i32 {
        let range = max_value as i64 - min_value as i64;
        if range <= i32::MAX as i64 {
            (self.sample() * range as f64) as i32 + min_value
        } else {
            // 差が int.MaxValue を超える経路（C# は byte 配列を噛ませる）。
            // テスト素材では使わないので、念のため単純なスケールで代替する。
            min_value + (self.sample() * range as f64) as i32
        }
    }

    /// C# `NextDouble()` = `Sample()`。
    pub fn next_double(&mut self) -> f64 {
        self.sample()
    }
}
