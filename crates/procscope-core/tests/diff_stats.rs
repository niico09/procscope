use procscope_core::model::{Series, StatMetric};
use procscope_core::stats::{compare_runs, percentile};

fn series(rss: &[Option<u64>], gpu: &[Option<f64>]) -> Series {
    Series {
        t_ms: (0..rss.len() as u64).map(|index| index * 250).collect(),
        rss_bytes: rss.to_vec(),
        pss_bytes: vec![None; rss.len()],
        cpu_pct: vec![None; rss.len()],
        gpu_pct: gpu.to_vec(),
        vram_bytes: vec![None; rss.len()],
        threads: vec![None; rss.len()],
        fds: vec![None; rss.len()],
    }
}

#[test]
fn public_percentile_and_comparison_contract_is_deterministic() {
    assert_eq!(percentile(&[40.0, 10.0, 30.0, 20.0], 50.0), Some(25.0));
    assert_eq!(percentile(&[40.0, 10.0, 30.0, 20.0], 95.0), Some(38.5));
    assert_eq!(percentile(&[], 50.0), None);

    let a = series(&[Some(0), Some(100), Some(200)], &[None, None, None]);
    let b = series(&[Some(0), Some(200), Some(400)], &[None, None, None]);
    let rows = compare_runs(&a, &b, &[1, 2], &[2, 4]);
    assert_eq!(
        rows.iter().map(|row| row.metric).collect::<Vec<_>>(),
        StatMetric::ALL
    );
    assert_eq!(rows[0].a.p50, Some(100.0));
    assert_eq!(rows[0].b.p50, Some(200.0));
    assert_eq!(rows[0].delta_pct.p50, Some(100.0));
    assert_eq!(rows[0].delta_pct.max, Some(100.0));
    assert_eq!(rows[3].a.p50, None);
    assert_eq!(rows[3].delta_pct.p50, None);

    let zero_a = series(&[Some(0)], &[None]);
    let zero_b = series(&[Some(10)], &[None]);
    let zero_rows = compare_runs(&zero_a, &zero_b, &[0], &[1]);
    assert_eq!(zero_rows[0].delta_pct.p50, None);
    assert_eq!(zero_rows[5].delta_pct.p50, None);
}
