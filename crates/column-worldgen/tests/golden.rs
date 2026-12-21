//! Сверка с эталонными значениями из настоящей ванили (снимаются `tools/oracle/run.sh`).

use column_worldgen::noise::{ImprovedNoise, NormalNoise, PerlinNoise};
use column_worldgen::random::*;
use std::collections::BTreeMap;

fn load(file: &str) -> BTreeMap<String, Vec<i64>> {
    let path = format!("{}/tests/golden/{file}", env!("CARGO_MANIFEST_DIR"));
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
    text.lines()
        .map(|line| {
            let (head, vals) = line.split_once(" :").expect("формат строки");
            let vals = vals
                .split_whitespace()
                .map(|v| v.parse::<i64>().unwrap())
                .collect();
            (head.to_string(), vals)
        })
        .collect()
}

fn check(name: &str, got: &[i64], want: &[i64]) {
    assert_eq!(got.len(), want.len(), "{name}: длина");
    for (i, (g, w)) in got.iter().zip(want).enumerate() {
        assert_eq!(
            g, w,
            "{name}: расхождение в позиции {i} (получено {g:#x}, ожидалось {w:#x})"
        );
    }
}

fn fbits(d: f64) -> i64 {
    d.to_bits() as i64
}

fn script<R: Random>(r: &mut R, seed: i64) -> Vec<i64> {
    const BOUNDS: [i32; 13] = [
        1,
        2,
        3,
        5,
        10,
        16,
        100,
        255,
        256,
        1000,
        65536,
        1 << 30,
        i32::MAX,
    ];
    let mut out = Vec::new();
    for _ in 0..8 {
        out.push(r.next_int() as i64);
    }
    for b in BOUNDS {
        for _ in 0..4 {
            out.push(r.next_int_bounded(b) as i64);
        }
    }
    for _ in 0..4 {
        out.push(r.next_long());
    }
    for _ in 0..8 {
        out.push(r.next_bool() as i64);
    }
    for _ in 0..6 {
        out.push(r.next_float().to_bits() as i64);
    }
    for _ in 0..6 {
        out.push(fbits(r.next_double()));
    }
    for _ in 0..6 {
        out.push(fbits(r.next_gaussian()));
    }
    for _ in 0..3 {
        out.push(r.next_int_between_inclusive(-5, 17) as i64);
    }
    for _ in 0..3 {
        out.push(r.next_int_range(3, 9) as i64);
    }
    out.push(fbits(r.triangle(1.5, 2.5)));
    out.push(r.triangle_f32(1.5, 2.5).to_bits() as i64);
    r.consume_count(5);
    out.push(r.next_long());
    let mut f = r.fork();
    for _ in 0..4 {
        out.push(f.next_long());
    }
    let pf = r.fork_positional();
    out.push(pf.at(1, 2, 3).next_long());
    out.push(pf.at(-5, 64, 100000).next_long());
    out.push(pf.at(i32::MAX, i32::MIN, -1).next_long());
    out.push(pf.named("minecraft:test").next_long());
    out.push(pf.named("octave_-7").next_long());
    out.push(pf.named("é漢😀").next_long());
    out.push(pf.seeded(42).next_long());
    r.set_seed(seed.wrapping_add(1));
    for _ in 0..4 {
        out.push(r.next_long());
    }
    out
}

#[test]
fn random_scripts() {
    let g = load("random.txt");
    for (head, want) in &g {
        let mut it = head.split(' ');
        let kind = it.next().unwrap();
        let Some(seed) = it.next().and_then(|s| s.parse::<i64>().ok()) else {
            continue;
        };
        let got = match kind {
            "legacy" => script(&mut LegacyRandom::new(seed), seed),
            "xoro" => script(&mut XoroshiroRandom::new(seed), seed),
            "wgl" => script(&mut WorldgenRandom::new(LegacyRandom::new(seed)), seed),
            "wgx" => script(&mut WorldgenRandom::new(XoroshiroRandom::new(seed)), seed),
            _ => continue,
        };
        check(head, &got, want);
    }
}

fn worldgen_script<R: Random>(make: impl Fn() -> R, seed: i64) -> Vec<i64> {
    let chunks = [
        (0, 0),
        (1, -1),
        (-17, 23),
        (1875, -1234567),
        (i32::MIN, i32::MAX),
    ];
    let mut v = Vec::new();
    for (cx, cz) in chunks {
        let mut w = WorldgenRandom::new(make());
        v.push(w.set_decoration_seed(seed, cx, cz));
        v.push(w.next_long());
        w.set_feature_seed(seed, 17, 3);
        v.push(w.next_long());
        w.set_large_feature_seed(seed, cx, cz);
        v.push(w.next_long());
        w.set_large_feature_with_salt(seed, cx, cz, 10387312);
        v.push(w.next_long());
        v.push(w.next_int_bounded(1000) as i64);
        v.push(w.next_int_bounded(16) as i64);
        v.push(fbits(w.next_double()));
        v.push(Seed128::from_hash_of(&format!("x{cx}")).lo);
        v.push(LegacyRandom::new(slime_chunk_seed(cx, cz, seed, 987234911)).next_long());
    }
    v
}

#[test]
fn worldgen_seeds() {
    let g = load("random.txt");
    for (head, want) in &g {
        let mut it = head.split(' ');
        let kind = it.next().unwrap();
        let Some(seed) = it.next().and_then(|s| s.parse::<i64>().ok()) else {
            continue;
        };
        let got = match kind {
            "worldgen0" => worldgen_script(|| LegacyRandom::new(0), seed),
            "worldgen1" => worldgen_script(|| XoroshiroRandom::new(0), seed),
            _ => continue,
        };
        check(head, &got, want);
    }
}

#[test]
fn seeds_and_hashes() {
    let g = load("random.txt");
    let coords = [
        0,
        1,
        -1,
        7,
        -7,
        1000,
        -1000,
        3129871,
        116129781,
        i32::MAX,
        i32::MIN,
    ];
    let mut got = Vec::new();
    for &x in &coords {
        for &y in &coords {
            for z in [0, -3, 99999, i32::MIN] {
                got.push(get_seed(x, y, z));
            }
        }
    }
    check("getseed", &got, &g["getseed"]);

    let mut got = Vec::new();
    for s in [
        "",
        "a",
        "minecraft:continentalness",
        "octave_-9",
        "é漢😀",
        "The quick brown fox",
    ] {
        let h = Seed128::from_hash_of(s);
        got.push(h.lo);
        got.push(h.hi);
    }
    for seed in [
        0i64,
        1,
        -1,
        42,
        12345678901234567,
        i64::MIN,
        i64::MAX,
        25214903917,
    ] {
        let u = Seed128::upgrade(seed);
        got.push(u.lo);
        got.push(u.hi);
    }
    check("hashes", &got, &g["hashes"]);
}

/// `ln` не требует побитового совпадения (в генерации мира не используется): интринсик HotSpot
/// совпадает с glibc примерно в 99,9% случаев, остальное отличается на 1 ulp. Страхуем от грубых ошибок.
#[test]
fn ln_is_within_one_ulp_of_jdk() {
    let g = load("random.txt");
    let want = &g["lnsamples"];
    let mut r = XoroshiroRandom::new(777);
    let mut mismatches = 0;
    for (i, &w) in want.iter().enumerate() {
        let x = if i % 4 == 0 {
            r.next_double() * 1e-3
        } else {
            r.next_double()
        };
        if x == 0.0 {
            continue;
        }
        let got = column_worldgen::ln(x).to_bits() as i64;
        let ulps = (got - w).abs();
        assert!(ulps <= 1, "ln({x}) отличается от JDK на {ulps} ulp");
        mismatches += (ulps != 0) as usize;
    }
    assert!(
        mismatches <= want.len() / 100,
        "слишком много расхождений с JDK: {mismatches}"
    );
}

fn points(g: &BTreeMap<String, Vec<i64>>) -> Vec<[f64; 3]> {
    g["points"]
        .chunks_exact(3)
        .map(|c| {
            [
                f64::from_bits(c[0] as u64),
                f64::from_bits(c[1] as u64),
                f64::from_bits(c[2] as u64),
            ]
        })
        .collect()
}

#[test]
fn improved_noise() {
    let g = load("noise.txt");
    let pts = points(&g);
    for (head, want) in &g {
        let mut it = head.split(' ');
        let kind = it.next().unwrap();
        if kind != "improved0" && kind != "improved1" {
            continue;
        }
        let seed: i64 = it.next().unwrap().parse().unwrap();
        let n = if kind == "improved0" {
            ImprovedNoise::new(&mut XoroshiroRandom::new(seed))
        } else {
            ImprovedNoise::new(&mut LegacyRandom::new(seed))
        };
        let mut got = vec![fbits(n.xo), fbits(n.yo), fbits(n.zo)];
        got.extend(pts.iter().map(|p| fbits(n.noise(p[0], p[1], p[2]))));
        got.extend(
            pts.iter()
                .map(|p| fbits(n.noise_scaled(p[0], p[1], p[2], 0.125, 0.05))),
        );
        check(head, &got, want);
    }
}

#[test]
fn perlin_and_normal_noise() {
    let g = load("noise.txt");
    let pts = points(&g);
    for (head, want) in &g {
        let mut it = head.split(' ');
        let kind = it.next().unwrap();
        if kind != "normal" && kind != "perlin" {
            continue;
        }
        let seed: i64 = it.next().unwrap().parse().unwrap();
        let first: i32 = it.next().unwrap().parse().unwrap();
        let amps: Vec<f64> = it
            .map(|s| f64::from_bits(s.parse::<i64>().unwrap() as u64))
            .collect();
        let mut r = XoroshiroRandom::new(seed);
        let got: Vec<i64> = if kind == "normal" {
            let n = NormalNoise::create(&mut r, first, &amps);
            std::iter::once(fbits(n.max_value()))
                .chain(pts.iter().map(|p| fbits(n.get_value(p[0], p[1], p[2]))))
                .collect()
        } else {
            let n = PerlinNoise::create(&mut r, first, &amps);
            pts.iter()
                .map(|p| fbits(n.get_value(p[0], p[1], p[2])))
                .collect()
        };
        check(head, &got, want);
    }
}
