//! cargo run --release -p crisp-ui --example spike345
//! One immutable fixture, three rotating buffers, one full redraw oracle.
//! Timed region includes state changes, CPUI layout, damage, buffer repair and paint.
use cpui::{Context, MappedOffscreen, Theme};
use crisp_ui::overlay::Overlay;
use std::time::Instant;

fn advance(scene: &mut Overlay, n: usize) {
    let t = n as f32;
    scene.select((128., 96.), (4223. + 3. * t, 2399. + 2. * t));
    let point = |i: f32| (440. + 6. * i, 850. + (i * 0.17).sin() * 75.);
    scene.segment(point(t - 1.), point(t));
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut scene = Overlay::fixture()?;
    let mut reference = scene.clone();
    let mut partial = MappedOffscreen::new(5120, 2880, 3)?;
    let mut whole = MappedOffscreen::new(5120, 2880, 1)?;
    let mut ctx = Context::new(Theme::dark());
    let mut oracle = Context::new(Theme::dark());
    let mut times = Vec::new();
    const FRAMES: usize = 120;
    let mut initial = 0;
    for i in 0..FRAMES + 3 {
        let start = Instant::now();
        advance(&mut scene, i);
        let drawn = partial.frame(&mut ctx, &mut scene);
        let elapsed = start.elapsed().as_secs_f64() * 1000.;
        assert!(drawn.drawn);
        if i >= 3 {
            times.push(elapsed);
        } else {
            initial = scene.full_draws();
        }
        advance(&mut reference, i);
        whole.invalidate();
        assert!(whole.frame(&mut oracle, &mut reference).drawn);
        if let Some(k) = partial
            .pixels()
            .iter()
            .zip(whole.pixels())
            .position(|(a, b)| a != b)
        {
            panic!(
                "frame {i} at ({},{}) partial={:08x} full={:08x}",
                k % 5120,
                k / 5120,
                partial.pixels()[k],
                whole.pixels()[k]
            );
        }
    }
    let full = scene.full_draws() - initial;
    times.sort_by(f64::total_cmp);
    let p95 = times[(FRAMES * 95).div_ceil(100) - 1];
    let median = (times[FRAMES / 2] + times[FRAMES / 2 - 1]) / 2.;
    let misses = |hz: f64| times.iter().filter(|t| **t > 1000. / hz).count();
    println!(
        "5120x2880 buffers=3 initial_full={initial} frames={FRAMES} full={full} equivalent={} median={median:.6}ms p95={p95:.6}ms max={:.6}ms misses_120={} misses_60={}",
        reference.full_draws(),
        times[FRAMES - 1],
        misses(120.),
        misses(60.)
    );
    assert_eq!(initial, 3);
    assert_eq!(reference.full_draws(), FRAMES + 3);
    assert_eq!(full, 0);
    assert!(p95 <= 6. && misses(120.) * 100 <= FRAMES);
    Ok(())
}
