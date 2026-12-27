//! Every rule sees a defect and stays silent once it is fixed: a rule
//! which always fires, or never does, fails here.

use oneiroi_rgp::{
    capture::{self, Barrier, Capture, Checks, Waves},
    counters::{Counter, Counters, Unit},
    marker::{Api, Caches, Reason, Waits},
    pipeline::{Limits, Pipeline, Stage},
};

use crate::{
    compare::{Doubt, Verdict, compare, verdict},
    record::Record,
    report::{comparison, report},
    rules::{Analysis, Confidence, Evidence, Finding, Missing, Rule, Unchecked, analyze},
    run::{self, Basis, Clocks, Run},
    times::Times,
};

/// A compute stage with nothing wrong with it.
fn stage() -> Stage {
    Stage {
        name: "cs".into(),
        vgprs: 24,
        sgprs: 16,
        lds: 0,
        scratch: 0,
        wave_size: 64,
        wgp_mode: false,
        threads: Some([64, 1, 1]),
    }
}

/// `v_add_nc_u32`, `s_waitcnt`.
const CODE: [u32; 2] = [0x4A00_0081, 0xBF89_FFF0];

/// A frame of `Prepass`, then `Draw Pass`, 100 µs each without a gap, on a
/// GPU of one engine with 40 SIMDs. Only the prepass has a pipeline, and it
/// runs 4 waves per SIMD.
fn frame(stage: Stage) -> Capture {
    let event = |api: Api, label: usize, span: (f64, f64)| capture::Event {
        queue: (0, 0),
        api: api.name(),
        kind: api,
        issued: span.0,
        label,
        threads: None,
        pipeline: None,
        dispatches: 1,
        waves: 1000,
        span: Some(span),
        wave_time: 4.0 * 40.0 * (span.1 - span.0),
        approximate: false,
        traced_waves: 0,
        instructions: Vec::new(),
    };
    let mut prepass = event(Api::DISPATCH, 0, (0.0, 100.0));
    prepass.pipeline = Some(0);
    Capture {
        device: "test".into(),
        shader_engines: 1,
        events: vec![
            // Without waves: it has no row in the record.
            capture::Event {
                span: None,
                waves: 0,
                ..event(Api::DISPATCH, 0, (0.0, 0.0))
            },
            prepass,
            event(Api::DRAW_MESH_TASKS, 1, (100.0, 200.0)),
        ],
        labels: vec![vec!["Prepass".into()], vec!["Draw Pass".into()]],
        busy: vec![(0.0, 200.0)],
        pipelines: vec![Pipeline {
            api_hash: 0xabc,
            stages: vec![stage],
            entries: Vec::new(),
            text: CODE.iter().flat_map(|word| word.to_le_bytes()).collect(),
            elf: Vec::new(),
        }],
        limits: Limits::default(),
        checks: Checks::default(),
        counters: None,
        barriers: Vec::new(),
        waves: Waves::default(),
        clock_mhz: 2000.0,
    }
}

fn run(capture: &Capture) -> (Record, Analysis) {
    let record = Record::new("frame", capture);
    let analysis = analyze(&record);
    (record, analysis)
}

fn of(analysis: &Analysis, rule: Rule) -> Vec<&Finding> {
    let findings = analysis.findings.iter();
    findings.filter(|f| f.evidence.rule() == rule).collect()
}

fn near(a: f64, b: f64) {
    assert!((a - b).abs() < 1e-9, "{a} is not {b}");
}

/// Moves the draw `by` µs later, handed over `issued` µs after the prepass.
fn with_gap(by: f64, issued: f64) -> Capture {
    let mut capture = frame(stage());
    capture.events[2].span = Some((100.0 + by, 200.0 + by));
    capture.events[2].issued = 100.0 + issued;
    capture.busy = vec![(0.0, 100.0), (100.0 + by, 200.0 + by)];
    capture
}

#[test]
fn a_frame_without_a_problem_has_no_findings() {
    let (_, analysis) = run(&frame(stage()));
    assert_eq!(analysis.findings, []);
}

#[test]
fn an_idle_gpu_is_starved_or_held_back_by_when_the_next_work_came() {
    // Handed over after 880 of 893 µs, as with a submit of its own.
    let (record, analysis) = run(&with_gap(893.0, 880.0));
    let [starved] = of(&analysis, Rule::Starved)[..] else {
        panic!("{analysis:?}")
    };
    near(starved.at_stake, 893.0);
    assert_eq!(starved.confidence, Confidence::Measured);
    // Events are numbered anew without those which ran no waves: a wrong
    // number would name another pass here.
    let after = Some(1);
    assert_eq!(starved.evidence, Evidence::Starved { gaps: 1, after });
    assert_eq!(starved.pass, Some(0));
    assert_eq!(record.passes[1].path, ["Draw Pass"]);
    assert!(of(&analysis, Rule::HeldBack).is_empty());

    // The same gap with the work there from the start.
    let (_, analysis) = run(&with_gap(893.0, 1.0));
    assert!(of(&analysis, Rule::Starved).is_empty());
    let [held] = of(&analysis, Rule::HeldBack)[..] else {
        panic!("{analysis:?}")
    };
    near(held.at_stake, 893.0);
}

#[test]
fn spilled_registers_are_found_by_their_scratch() {
    let spilling = Stage {
        scratch: 128,
        vgprs: 84,
        ..stage()
    };
    let (_, analysis) = run(&frame(spilling));
    let [spill] = of(&analysis, Rule::Spill)[..] else {
        panic!("{analysis:?}")
    };
    // At most the whole dispatch, and not the draw.
    near(spill.at_stake, 100.0);
    assert_eq!((spill.pass, spill.pipeline), (Some(0), Some(0)));
}

#[test]
fn occupancy_counts_only_where_the_waves_reach_what_fits() {
    // 180 VGPRs are 360 for wave64, 15 steps of 24: 1536 / 360 = 4 fit,
    // and 4 run. A fifth needs 307 / 2 = 153, in steps of 24: 144.
    let wide = Stage {
        vgprs: 180,
        ..stage()
    };
    let (record, analysis) = run(&frame(wide.clone()));
    let [limited] = of(&analysis, Rule::Occupancy)[..] else {
        panic!("{analysis:?}")
    };
    let Evidence::Occupancy {
        waves,
        most,
        vgprs,
        needed,
    } = limited.evidence
    else {
        unreachable!()
    };
    near(waves, 4.0);
    assert_eq!((most, vgprs, needed), (4, 180, Some(144)));
    // Going from 4 waves to 5 saves a fifth.
    near(limited.at_stake, 20.0);
    // What the finding promises holds: with that many, 5 fit.
    let saved = Stage {
        vgprs: 144,
        ..wide.clone()
    };
    assert_eq!(saved.occupancy(&record.limits), 5);

    // The same shader with one wave per SIMD: more room would not help.
    let mut sparse = frame(wide);
    sparse.events[1].wave_time /= 4.0;
    let (_, analysis) = run(&sparse);
    assert!(of(&analysis, Rule::Occupancy).is_empty(), "{analysis:?}");
}

#[test]
fn occupancy_held_back_by_lds_does_not_blame_registers() {
    // 32 KiB per group: 2 groups of one wave64 per CU, one per SIMD.
    let hungry = Stage {
        lds: 32 * 1024,
        ..stage()
    };
    let (_, analysis) = run(&frame(hungry));
    let [limited] = of(&analysis, Rule::Occupancy)[..] else {
        panic!("{analysis:?}")
    };
    assert!(matches!(
        limited.evidence,
        Evidence::Occupancy {
            most: 1,
            needed: None,
            ..
        }
    ));
}

#[test]
fn workgroups_which_do_not_fill_their_waves_waste_the_rest() {
    let threads = |threads| Stage {
        threads: Some(threads),
        ..stage()
    };
    // 80 threads take two waves of 64: 48 of 128 lanes are empty.
    let (_, analysis) = run(&frame(threads([10, 8, 1])));
    let [empty] = of(&analysis, Rule::EmptyLanes)[..] else {
        panic!("{analysis:?}")
    };
    near(empty.at_stake, 37.5);
    let (_, analysis) = run(&frame(threads([16, 8, 1])));
    assert!(of(&analysis, Rule::EmptyLanes).is_empty());
}

/// Counters sampled every 2 µs, each a percentage which is `values` over
/// the prepass and 0 over the draw.
fn with_counters(names: [&str; 3], values: [f64; 3]) -> Capture {
    let mut capture = frame(stage());
    let samples: Vec<f64> = (1..=100).map(|i| 2.0 * i as f64).collect();
    let prepass = |value: f64| -> Vec<f64> {
        let at = samples.iter();
        at.map(|&s| if s <= 100.0 { value } else { 0.0 }).collect()
    };
    let counter = |name: &str, unit, components, values| Counter {
        name: name.into(),
        description: String::new(),
        unit: Some(unit),
        components,
        values,
    };
    let mut counters = vec![counter("Time", Unit::Cycles, vec![], vec![100.0; 100])];
    for (name, value) in names.into_iter().zip(values) {
        let part = counters.len();
        // The parts have the name too, as in GPUPerfAPI, and come first.
        counters.push(counter(name, Unit::Cycles, vec![], prepass(value)));
        counters.push(counter(name, Unit::Percent, vec![0, part], vec![]));
    }
    capture.counters = Some(Counters {
        samples,
        counters,
        groups: Vec::new(),
    });
    capture
}

const NAMES: [&str; 3] = [
    "Memory unit busy",
    "Memory unit stalled",
    "LDS bank conflict",
];

#[test]
fn a_pass_is_bound_by_memory_when_its_unit_is_busy_or_stalled() {
    for (values, stake) in [
        // An RX 7800 XT showed these for Lod Look, Lod Sort and the draw,
        // of which the draw was bound by its triangles instead.
        ([82.1, 3.0, 0.0], Some(82.1)),
        ([78.5, 74.0, 0.0], Some(78.5)),
        ([47.3, 1.0, 0.0], None),
        // Stalled much of the time it is busy, which is not all the time.
        ([50.0, 40.0, 0.0], Some(50.0)),
    ] {
        let (_, analysis) = run(&with_counters(NAMES, values));
        let found = of(&analysis, Rule::Memory);
        assert_eq!(found.len(), stake.iter().len(), "{values:?}");
        if let Some(stake) = stake {
            near(found[0].at_stake, stake);
            assert_eq!(found[0].pass, Some(0));
        }
        assert!(of(&analysis, Rule::LdsConflicts).is_empty());
    }
}

#[test]
fn lds_conflicts_are_found_under_the_names_of_gpuperfapi_too() {
    let names = ["MemUnitBusy", "MemUnitStalled", "CSLDSBankConflict"];
    let (_, analysis) = run(&with_counters(names, [82.0, 3.0, 30.0]));
    let [conflicts] = of(&analysis, Rule::LdsConflicts)[..] else {
        panic!("{analysis:?}")
    };
    near(conflicts.at_stake, 30.0);
    assert_eq!(of(&analysis, Rule::Memory).len(), 1);
}

#[test]
fn passes_shorter_than_the_samples_of_counters_are_not_judged() {
    let mut capture = with_counters(NAMES, [100.0, 100.0, 100.0]);
    // 6 µs are 3 samples of 2 µs.
    capture.events[1].span = Some((0.0, 6.0));
    let (_, analysis) = run(&capture);
    assert!(of(&analysis, Rule::Memory).is_empty());
    assert!(analysis.unchecked.contains(&Unchecked {
        rule: Rule::Memory,
        missing: Missing::ShortPasses(1)
    }));
}

/// The prepass with `waves` traced, which took `wait` of 1000 clocks on
/// the `s_waitcnt` and the rest spread thinly.
fn with_trace(waves: u32, wait: u64) -> Capture {
    let mut capture = frame(stage());
    let instruction = |offset, cycles| capture::Instruction {
        stage: "cs",
        offset,
        hits: 10,
        cycles,
    };
    let event = &mut capture.events[1];
    event.traced_waves = waves;
    event.instructions = vec![instruction(4, wait)];
    let thin = (1000 - wait) / 10;
    event
        .instructions
        .extend((0..10).map(|_| instruction(0, thin)));
    capture
}

#[test]
fn one_instruction_with_much_of_the_clocks_is_a_hotspot() {
    let (_, analysis) = run(&with_trace(100, 400));
    let [hot] = of(&analysis, Rule::Hotspot)[..] else {
        panic!("{analysis:?}")
    };
    near(hot.at_stake, 40.0);
    assert!(matches!(
        &hot.evidence,
        Evidence::Hotspot { kind, offset: 4, .. } if kind == "wait"
    ));
    // Spread evenly, or from too few waves to say.
    for capture in [with_trace(100, 100), with_trace(3, 400)] {
        let (_, analysis) = run(&capture);
        assert!(of(&analysis, Rule::Hotspot).is_empty());
    }
}

#[test]
fn what_a_capture_lacks_is_said_and_not_passed_over() {
    let missing = |analysis: &Analysis, rule| -> Vec<Missing> {
        let all = analysis.unchecked.iter();
        all.filter(|u| u.rule == rule)
            .map(|u| u.missing.clone())
            .collect()
    };
    let (_, analysis) = run(&frame(stage()));
    assert_eq!(missing(&analysis, Rule::Memory), [Missing::Counters]);
    assert_eq!(missing(&analysis, Rule::LdsConflicts), [Missing::Counters]);
    assert_eq!(missing(&analysis, Rule::Hotspot), [Missing::Instructions]);
    // The draw has no pipeline in the capture.
    assert_eq!(missing(&analysis, Rule::Spill), [Missing::Pipelines(1)]);

    let names = ["Memory unit busy", "Memory unit stalled", "Something new"];
    let (_, analysis) = run(&with_counters(names, [0.0; 3]));
    assert!(matches!(
        missing(&analysis, Rule::LdsConflicts)[..],
        [Missing::Counter(_)]
    ));
    assert_eq!(missing(&analysis, Rule::Memory), []);
}

#[test]
fn events_of_one_pipeline_in_a_pass_are_one_finding_and_the_biggest_comes_first() {
    let spilling = Stage {
        scratch: 128,
        ..stage()
    };
    let mut capture = frame(spilling);
    // The dispatch in halves, then a gap longer than either half and
    // shorter than both.
    let mut second = frame(stage()).events.remove(1);
    capture.events[1].span = Some((0.0, 50.0));
    second.span = Some((50.0, 100.0));
    second.issued = 50.0;
    capture.events.insert(2, second);
    capture.events[3].span = Some((170.0, 270.0));
    capture.events[3].issued = 101.0;
    capture.busy = vec![(0.0, 100.0), (170.0, 270.0)];
    let (_, analysis) = run(&capture);
    let list: Vec<(Rule, u32)> = analysis
        .findings
        .iter()
        .map(|f| (f.evidence.rule(), f.events))
        .collect();
    assert_eq!(list, [(Rule::Spill, 2), (Rule::HeldBack, 0)]);
    near(analysis.findings[0].at_stake, 100.0);
}

#[test]
fn a_saved_record_gives_the_same_findings_and_other_versions_are_refused() {
    let mut capture = with_counters(NAMES, [82.0, 3.0, 30.0]);
    capture.events[1].traced_waves = 100;
    let (record, analysis) = run(&capture);
    let json = serde_json::to_string(&record).unwrap();
    let loaded = Record::load(&json).unwrap();
    assert_eq!(loaded, record);
    assert_eq!(analyze(&loaded), analysis);

    let other = json.replacen("\"version\":2", "\"version\":999", 1);
    assert!(Record::load(&other).unwrap_err().contains("999"));
}

#[test]
fn the_report_counts_what_it_hides_and_warns_of_a_doubtful_capture() {
    let mut capture = with_gap(893.0, 880.0);
    let (record, analysis) = run(&capture);
    let text = report(&record, &analysis, 10.0);
    assert!(
        text.contains("| 893.0 | measured | after Prepass |"),
        "{text}"
    );
    assert!(!text.contains("did not decode"));
    let text = report(&record, &analysis, 1000.0);
    assert!(!text.contains("893.0 |"), "{text}");
    assert!(text.contains("1 more with less than 1000.0 µs"), "{text}");

    capture.checks.lost_packets = 1;
    let (record, analysis) = run(&capture);
    assert!(report(&record, &analysis, 10.0).contains("did not decode"));
}

/// Waves of the prepass, `(start, end, engine)` in µs.
fn with_waves(waves: &[(f32, f32, u8)]) -> Capture {
    let mut capture = frame(stage());
    capture.waves = Waves {
        start: waves.iter().map(|w| w.0).collect(),
        end: waves.iter().map(|w| w.1).collect(),
        // The prepass is the second event of the capture.
        event: vec![1; waves.len()],
        engine: waves.iter().map(|w| w.2).collect(),
    };
    capture
}

#[test]
fn a_pass_whose_last_waves_run_alone_leaves_the_gpu_empty() {
    // 40 SIMDs: 40 waves for 60 µs, of which 4 run on to 100.
    let tail: Vec<_> = (0..40)
        .map(|i| (0.0, if i < 4 { 100.0 } else { 60.0 }, 0))
        .collect();
    let (_, analysis) = run(&with_waves(&tail));
    let [few] = of(&analysis, Rule::FewWaves)[..] else {
        panic!("{analysis:?}")
    };
    assert_eq!(few.pass, Some(0));
    let Evidence::FewWaves { time, waves, simds } = few.evidence else {
        unreachable!()
    };
    near(time, 40.0);
    near(waves, 4.0);
    assert_eq!(simds, 40);
    // At one wave per SIMD those 40 µs would be 4.
    near(few.at_stake, 36.0);

    // All done at once, in two rounds. The time between them without any
    // wave is a gap, and not this.
    let even: Vec<_> = (0..80)
        .map(|i| {
            if i < 40 {
                (0.0, 40.0, 0)
            } else {
                (60.0, 100.0, 0)
            }
        })
        .collect();
    let (_, analysis) = run(&with_waves(&even));
    assert!(of(&analysis, Rule::FewWaves).is_empty(), "{analysis:?}");
}

#[test]
fn shader_engines_which_wait_for_another_are_uneven() {
    let ends = |second: f32, waves: usize| {
        let of = |engine: u8, end: f32| {
            // The last wave to start is not the last to end.
            (0..waves).map(move |i| (0.0, end - (i % 7) as f32, engine))
        };
        let waves: Vec<_> = of(0, 100.0).chain(of(1, second)).collect();
        let mut capture = with_waves(&waves);
        capture.shader_engines = 2;
        capture.events[1].waves = waves.len() as u64;
        run(&capture).1
    };
    // One is done after 40 of 100 µs: evenly, both would after 70.
    let analysis = ends(40.0, 100);
    let [uneven] = of(&analysis, Rule::Uneven)[..] else {
        panic!("{analysis:?}")
    };
    near(uneven.at_stake, 30.0);
    let apart = Evidence::Uneven {
        apart: 60.0,
        engines: 2,
    };
    assert_eq!(uneven.evidence, apart);
    // Close to each other, or too few waves to spread.
    assert!(of(&ends(95.0, 100), Rule::Uneven).is_empty());
    assert!(of(&ends(40.0, 4), Rule::Uneven).is_empty());
}

fn barrier(at: f64, reason: Reason, rewrites: u32) -> Barrier {
    Barrier {
        queue: (0, 0),
        start: at,
        end: at + 5.0,
        label: 0,
        reason,
        waits: Waits::default(),
        caches: Caches::default(),
        transitions: rewrites,
        rewrites,
    }
}

#[test]
fn only_barriers_which_do_more_than_was_asked_are_costly() {
    let mut capture = frame(stage());
    // wgpu's own are everywhere: no news.
    capture.barriers = vec![barrier(1.0, Reason::Program, 0); 20];
    let (_, analysis) = run(&capture);
    assert!(of(&analysis, Rule::CostlyBarriers).is_empty());

    capture.barriers.extend([
        barrier(10.0, Reason::Driver, 0),
        barrier(20.0, Reason::Program, 1),
        barrier(30.0, Reason::Driver, 2),
    ]);
    let (_, analysis) = run(&capture);
    let [costly] = of(&analysis, Rule::CostlyBarriers)[..] else {
        panic!("{analysis:?}")
    };
    // While they wait for work which still runs, they cost nothing.
    near(costly.at_stake, 0.0);
    let evidence = Evidence::CostlyBarriers {
        driver: 2,
        rewriting: 2,
    };
    assert_eq!((costly.pass, &costly.evidence), (Some(0), &evidence));
    // Of the second, 20 to 25, the GPU has no waves from 22 on.
    capture.busy = vec![(0.0, 22.0), (28.0, 200.0)];
    let (_, analysis) = run(&capture);
    near(of(&analysis, Rule::CostlyBarriers)[0].at_stake, 3.0);
}

#[test]
fn long_passes_without_a_finding_are_named() {
    let (record, analysis) = run(&frame(stage()));
    let passes = |record: &Record, analysis: &Analysis| -> Vec<usize> {
        let list = crate::rules::unexplained(record, analysis);
        list.iter().map(|u| u.pass).collect()
    };
    assert_eq!(passes(&record, &analysis), [0, 1]);
    // Events of the frame have 4 waves on each of its SIMDs.
    near(crate::rules::unexplained(&record, &analysis)[0].waves, 4.0);
    let report = crate::report::report(&record, &analysis, 1.0);
    assert!(
        report.contains("Nothing found explains Draw Pass"),
        "{report}"
    );

    // Its spilling may well be why the prepass takes so long.
    let spilling = Stage {
        scratch: 128,
        ..stage()
    };
    let (record, mut analysis) = run(&frame(spilling));
    assert_eq!(passes(&record, &analysis), [1]);
    // 5 of 100 µs are no explanation.
    analysis.findings[0].at_stake = 5.0;
    assert_eq!(passes(&record, &analysis), [0, 1]);
}

/// Frames of `Prepass` and `Draw Pass`: how long the first takes, how long
/// nothing happens, how long the second takes.
fn times(frames: &[(f64, f64, f64)]) -> Times {
    let mut times = Times::default();
    for (prepass, idle, draw) in frames {
        let draw_at = prepass + idle;
        times.push([
            ("Prepass", 0.0, *prepass),
            ("Draw Pass", draw_at, draw_at + draw),
        ]);
    }
    times
}

fn run_of(times: impl IntoIterator<Item = Times>, captures: &[Capture]) -> Run {
    Run {
        version: run::VERSION,
        benchmark: "test".into(),
        commit: "abc".into(),
        clocks: Clocks::Stable,
        times: times.into_iter().collect(),
        captures: captures
            .iter()
            .map(|capture| Record::new("frame", capture))
            .collect(),
    }
}

#[test]
fn times_take_the_median_frame_and_add_up_a_pass_run_twice() {
    let mut times = times(&[(10.0, 1.0, 5.0), (90.0, 9.0, 5.0), (20.0, 3.0, 5.0)]);
    assert_eq!(times.length("Prepass"), Some(20.0));
    assert_eq!(times.idle_before("Draw Pass"), Some(3.0));
    // Nothing is before the first pass, and nothing known of others.
    assert_eq!(times.idle_before("Prepass"), None);
    assert_eq!(times.length("Shadow"), None);
    // Right after each other it is one with what is between them, but not if others ran there.
    times.push([
        ("Shadow", 0.0, 2.0),
        ("Shadow", 3.0, 5.0),
        ("Prepass", 5.0, 6.0),
        ("Shadow", 10.0, 12.0),
    ]);
    assert_eq!(times.length("Shadow"), Some(7.0));
    // One of four frames has it.
    assert!(times.is_usual("Prepass") && !times.is_usual("Shadow"));
    let kept = crate::history::Kept::of(&run_of([times], &[])).unwrap();
    assert!(kept.passes.contains_key("Prepass") && !kept.passes.contains_key("Shadow"));
    // Only after all before it are done is the device idle.
    let mut overlapping = Times::default();
    overlapping.push([("A", 0.0, 9.0), ("B", 1.0, 2.0), ("C", 10.0, 11.0)]);
    assert_eq!(overlapping.idle_before("C"), Some(1.0));
}

#[test]
fn a_gap_the_profiler_stretched_is_weighed_by_the_timestamps() {
    // The gap before the draw of 17 December 2026: 893 µs in the capture,
    // 105 without the profiler. A spill of 200 real µs is worse.
    let spilling = Stage {
        scratch: 128,
        ..stage()
    };
    let mut capture = with_gap(893.0, 880.0);
    capture.pipelines[0].stages = vec![spilling];
    let first = |times: Option<Times>| {
        let summary = run_of(times, std::slice::from_ref(&capture)).summarize();
        let found = &summary.findings[0];
        (found.finding.evidence.rule(), found.at_stake, found.basis)
    };
    assert_eq!(first(None), (Rule::Starved, 893.0, Basis::Capture));
    let real = times(&[(200.0, 105.0, 100.0)]);
    assert_eq!(
        first(Some(real.clone())),
        (Rule::Spill, 200.0, Basis::Timestamps)
    );
    let summary = run_of(Some(real), &[capture]).summarize();
    near(summary.findings[1].at_stake, 105.0);
}

#[test]
fn a_run_counts_the_captures_which_agree_and_takes_their_median() {
    let captures = [
        with_gap(30.0, 29.0),
        with_gap(500.0, 499.0),
        with_gap(40.0, 39.0),
        frame(stage()),
        with_gap(20.0, 19.0),
    ];
    let summary = run_of(None, &captures).summarize();
    let [starved] = &summary.findings[..] else {
        panic!("{summary:?}")
    };
    assert_eq!((starved.seen, starved.of), (4, 5));
    near(starved.at_stake, 35.0);
}

#[test]
fn a_traced_capture_only_counts_for_what_needs_it() {
    let traced = || {
        let mut traced = with_trace(100, 400);
        traced.pipelines[0].stages[0].scratch = 128;
        traced
    };
    let plain = || with_counters(NAMES, [82.1, 3.0, 0.0]);
    let summary = run_of(None, &[plain(), plain(), traced()]).summarize();
    let found: Vec<(Rule, u32, u32)> = summary
        .findings
        .iter()
        .map(|f| (f.finding.evidence.rule(), f.seen, f.of))
        .collect();
    // Its spill is not looked at, as the others are there for that.
    assert_eq!(found, [(Rule::Memory, 2, 2), (Rule::Hotspot, 1, 1)]);
    // Nothing is missing which another capture has.
    assert!(
        !summary
            .unchecked
            .iter()
            .any(|u| matches!(u.missing, Missing::Counters | Missing::Instructions))
    );
    // On its own it is looked at for everything.
    let summary = run_of(None, &[traced()]).summarize();
    assert_eq!(summary.findings[0].finding.evidence.rule(), Rule::Spill);
}

#[test]
fn a_label_two_passes_share_is_not_weighed_by_timestamps() {
    let mut capture = frame(Stage {
        scratch: 128,
        ..stage()
    });
    // The draw is a `Prepass` too, inside of something else.
    capture.labels[1] = vec!["Shadow".into(), "Prepass".into()];
    let real = times(&[(10.0, 0.0, 10.0)]);
    let summary = run_of(Some(real), &[capture]).summarize();
    let spill = &summary.findings[0];
    assert_eq!((spill.at_stake, spill.basis), (100.0, Basis::Capture));
}

#[test]
fn a_change_needs_every_start_on_one_side_and_enough_of_them() {
    let steady = [100.0, 101.0, 99.0, 100.0, 102.0];
    let slower = [106.0, 107.0, 105.0, 106.0, 108.0];
    assert_eq!(verdict(&steady, &slower), Verdict::Slower);
    assert_eq!(verdict(&slower, &steady), Verdict::Faster);
    assert_eq!(verdict(&steady, &steady), Verdict::Same);
    // One start among those of the other: this can be chance.
    let mixed = [106.0, 107.0, 101.5, 106.0, 108.0];
    assert_eq!(verdict(&steady, &mixed), Verdict::Unsteady);
    // Clearly apart, but too small to matter: 1% and 0.2 µs.
    assert_eq!(verdict(&[100.0; 5], &[101.0; 5]), Verdict::Same);
    assert_eq!(verdict(&[1.0; 5], &[1.2; 5]), Verdict::Same);
    // Three starts each are all on one side by chance 1 time in 10.
    assert_eq!(verdict(&steady[..3], &slower[..3]), Verdict::Unknown);
    assert_eq!(verdict(&steady, &[]), Verdict::Only);
}

/// A run of 5 starts whose prepass takes about `prepass` µs, after
/// `idle` µs of nothing before the draw, captured with `stage`.
fn build(prepass: f64, idle: f64, stage: Stage, waves: u64) -> Run {
    let starts = (0..5).map(|i| times(&[(prepass + 0.2 * i as f64, idle, 100.0)]));
    let capture = || {
        let mut capture = with_counters(NAMES, [40.0, 3.0, 0.0]);
        capture.pipelines[0].stages = vec![stage.clone()];
        capture.events[1].waves = waves;
        capture
    };
    run_of(starts, &[capture(), capture()])
}

#[test]
fn a_slower_pass_is_listed_with_what_else_changed_about_it() {
    let before = build(100.0, 2.0, stage(), 1000);
    let spilling = Stage {
        vgprs: 84,
        scratch: 128,
        ..stage()
    };
    let after = build(120.0, 2.0, spilling, 1000);
    let changes = compare(&before, &after);
    assert_eq!(changes.doubts, []);
    let verdicts: Vec<(Option<&str>, Verdict)> = changes
        .passes
        .iter()
        .map(|pass| (pass.label.as_deref(), pass.verdict))
        .collect();
    assert_eq!(
        verdicts,
        [
            (None, Verdict::Slower),
            (Some("Prepass"), Verdict::Slower),
            (Some("Draw Pass"), Verdict::Same),
        ]
    );
    // Not the waves, the counters or the idle time, which are the same.
    let beside: Vec<(&str, f64, f64)> = changes.passes[1]
        .beside
        .iter()
        .map(|b| (b.what.as_str(), b.before, b.after))
        .collect();
    assert_eq!(
        beside,
        [
            ("cs VGPRs", 24.0, 84.0),
            // 24 registers: the 16 there are at most. 84 take 192: 8.
            ("cs waves that fit on a SIMD", 16.0, 9.0),
            ("cs scratch bytes per thread", 0.0, 128.0),
        ]
    );
    let problems = |list: &[crate::compare::Problem]| -> Vec<Rule> {
        list.iter().map(|problem| problem.rule).collect()
    };
    assert_eq!(problems(&changes.new), [Rule::Spill]);
    assert_eq!(problems(&changes.gone), []);
    let text = comparison(&before, &after, &changes);
    assert!(
        text.contains("| Prepass | 100.4 | 120.4 | +19.9% | **slower** |"),
        "{text}"
    );
    assert!(text.contains("- cs VGPRs: 24 -> 84"), "{text}");
    // The other way round it is an improvement.
    let back = compare(&after, &before);
    assert_eq!(back.passes[1].verdict, Verdict::Faster);
    assert_eq!(problems(&back.gone), [Rule::Spill]);
}

#[test]
fn more_work_and_longer_waits_are_told_apart() {
    let before = build(100.0, 2.0, stage(), 1000);
    let more = compare(&before, &build(120.0, 2.0, stage(), 1200));
    let beside = &more.passes[1].beside;
    assert_eq!(beside.len(), 1, "{beside:?}");
    assert_eq!((beside[0].before, beside[0].after), (1000.0, 1200.0));

    let mut empty = build(120.0, 2.0, stage(), 1000);
    for record in &mut empty.captures {
        record.passes[0].few_time = 20.0;
        let pass = Some(0);
        let start = 1.0;
        record.barriers = vec![crate::record::Barrier {
            start,
            end: start,
            pass,
            reason: Reason::Program,
            waits: Waits::default(),
            caches: Caches::default(),
            rewrites: 0,
        }];
    }
    let empty = compare(&before, &empty);
    let beside: Vec<(&str, f64)> = empty.passes[1]
        .beside
        .iter()
        .map(|b| (b.what.as_str(), b.after))
        .collect();
    assert_eq!(
        beside,
        [("µs with a mostly empty GPU", 20.0), ("barriers", 1.0)]
    );

    // Only the wait grew: the frame is slower, no pass of it is.
    let waiting = compare(&before, &build(100.0, 50.0, stage(), 1000));
    let slower: Vec<_> = waiting
        .passes
        .iter()
        .filter(|pass| pass.verdict != Verdict::Same)
        .map(|pass| pass.label.as_deref())
        .collect();
    assert_eq!(slower, [None]);
    let waits = &waiting.passes[0].beside;
    assert_eq!(waits.len(), 1, "{waits:?}");
    assert_eq!(waits[0].what, "µs idle before Draw Pass");
    assert_eq!((waits[0].before, waits[0].after), (2.0, 50.0));
}

#[test]
fn a_run_against_itself_changed_nothing() {
    let run = build(100.0, 2.0, stage(), 1000);
    let changes = compare(&run, &run);
    assert!(changes.passes.iter().all(|p| p.verdict == Verdict::Same));
    assert_eq!((changes.new, changes.gone), (vec![], vec![]));
}

#[test]
fn runs_of_different_setups_are_doubted() {
    let run = build(100.0, 2.0, stage(), 1000);
    let mut other = run.clone();
    other.clocks = Clocks::Normal;
    other.captures[0].device = "another".into();
    other.benchmark = "another".into();
    other.times.clear();
    for capture in &mut other.captures {
        capture.clock_mhz = 2200.0;
    }
    let changes = compare(&run, &other);
    assert_eq!(
        changes.doubts,
        [
            Doubt::Device,
            Doubt::Clocks,
            Doubt::Benchmark,
            Doubt::NoTimestamps,
            Doubt::Speed
        ]
    );
    // Captures against captures, never against timestamps: the captured
    // prepass takes 100 µs in both.
    let prepass = &changes.passes[1];
    assert_eq!((prepass.before, prepass.after), (Some(100.0), Some(100.0)));
    assert_eq!(prepass.verdict, Verdict::Unknown);
}

/// Stand-ins for the panel and a benchmark: shell scripts which log how
/// they were called.
#[cfg(unix)]
mod driving {
    use std::{
        path::{Path, PathBuf},
        process::Command,
        time::Duration,
    };

    use crate::{
        check::{self, Checked, Side, check_case},
        drive::{self, Held, Job},
        history::History,
        record::Record,
        run::Clocks,
        times::Times,
    };

    /// Written by a shell: a process which another test starts would inherit
    /// the file while it is open here, and a file open for writing can't run.
    fn script(path: &Path, body: &str) {
        let status = Command::new("sh")
            .args(["-c", r#"printf '%s' "$1" > "$0" && chmod +x "$0""#])
            .arg(path)
            .arg(format!("#!/bin/sh\n{body}\n"))
            .status()
            .unwrap();
        assert!(status.success());
    }

    /// A directory of its own for test `name`, with both scripts.
    fn job(name: &str, panel: &str) -> (Job, PathBuf) {
        let root = std::env::temp_dir().join(format!("oneiroi-perf-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let log = root.join("log");
        let logged = |body: &str| format!("LOG='{}'\n{body}", log.display());
        script(&root.join("panel"), &logged(panel));
        script(
            &root.join("bench"),
            &logged(
                r#"echo "bench $* times=${ONEIROI_PERF_TIMES:+yes} hold=${ONEIROI_PERF_HOLD:+yes} labels=$WGPU_DEBUG" >> "$LOG"
[ -n "$ONEIROI_PERF_TIMES" ] && echo times > "$ONEIROI_PERF_TIMES" && exit 0
exec sleep "$ONEIROI_PERF_HOLD""#,
            ),
        );
        let job = Job {
            benchmark: root.join("bench"),
            args: vec!["--case".into(), "1000".into()],
            panel: root.join("panel"),
            out: root.join("out"),
            starts: 1,
            captures: 1,
            dispatches: 100,
            warm: Some(Duration::from_millis(100)),
            patience: Duration::from_secs(20),
        };
        (job, log)
    }

    #[test]
    fn a_run_measures_then_captures_and_gives_the_clocks_back() {
        // Holds the clocks for as long as it lives, and writes captures in
        // two parts, staying around after.
        let (job, log) = job(
            "whole",
            r#"echo "panel $*" >> "$LOG"
case "$*" in
  *system-info*) printf '  Drivers (3):\n      GPUs (2):\n'; exit 0;;
  *normal*) exit 0;;
  *clocks*) exec sleep 60;;
esac
while [ "$1" != "-o" ]; do shift; done
sleep 1; echo "panel ready" >> "$LOG"; echo "Capture API initialized successfully"
printf half > "$2"; sleep 1; printf whole >> "$2"
exec sleep 60"#,
        );
        let held = Held::stable(&job.panel).unwrap();
        assert_eq!(Held::clocks(&held), Clocks::Stable);
        let timed = drive::time(std::slice::from_ref(&job)).unwrap().remove(0);
        assert_eq!(timed.times.len(), 1);
        let captures = drive::capture(&job, timed.took, &|_| Ok(0)).unwrap();
        drop(held);
        assert_eq!(captures.len(), 2);
        for capture in &captures {
            assert_eq!(std::fs::read_to_string(capture).unwrap(), "halfwhole");
        }
        let log = std::fs::read_to_string(log).unwrap();
        let lines: Vec<&str> = log.lines().collect();
        // The clocks of both GPUs, before anything is measured and after
        // everything is.
        let clocks = |mode: &str, gpu| format!("--clock-mode {mode} --gpu-index {gpu}");
        assert_eq!(lines[0], "panel --system-info");
        assert!(lines[1].contains(&clocks("stable", 0)), "{log}");
        assert!(lines[2].contains(&clocks("stable", 1)), "{log}");
        assert_eq!(lines[3], "bench --case 1000 times=yes hold= labels=");
        let [.., first, second] = lines[..] else {
            panic!("{log}");
        };
        assert!(first.contains(&clocks("normal", 0)), "{log}");
        assert!(second.contains(&clocks("normal", 1)), "{log}");
        // A panel does not find a benchmark which was there before it was
        // ready.
        let captured = lines[4..lines.len() - 2].chunks(3);
        for capture in captured {
            assert!(capture[0].contains("-m profiling"), "{log}");
            assert_eq!(
                capture[1..],
                ["panel ready", "bench --case 1000 times= hold=yes labels=1"]
            );
        }
        let count = |what: &str| lines.iter().filter(|line| line.contains(what)).count();
        assert_eq!(
            count("bench --case 1000 times= hold=yes labels=1"),
            2,
            "{log}"
        );
        assert_eq!(count("--rgp-counter-collection"), 1, "{log}");
        assert_eq!(count("--rgp-instruction-tracing"), 1, "{log}");
    }

    #[test]
    fn the_starts_of_two_builds_take_turns_there_and_back() {
        let (mut first, log) = job(
            "turns",
            r#"case "$*" in *clocks*) exit 0;; esac
while [ "$1" != "-o" ]; do shift; done
echo capture > "$2""#,
        );
        first.starts = 3;
        let second = Job {
            benchmark: first.benchmark.clone(),
            args: vec!["other".into()],
            panel: first.panel.clone(),
            out: first.out.join("against"),
            ..first
        };
        let timed = drive::time(&[first, second]).unwrap();
        assert_eq!(timed[0].times.len(), 3);
        assert_ne!(timed[0].times, timed[1].times);
        let log = std::fs::read_to_string(log).unwrap();
        let order: Vec<bool> = log
            .lines()
            .filter(|line| line.contains("times=yes"))
            .map(|line| line.contains("other"))
            .collect();
        assert_eq!(order, [false, true, true, false, false, true]);
    }

    #[test]
    fn a_panel_which_gives_up_ends_the_run_and_still_frees_the_clocks() {
        let (job, log) = job(
            "gives-up",
            r#"echo "panel $*" >> "$LOG"
case "$*" in *clocks*) exit 0;; esac
exit 0"#,
        );
        // Those of an earlier run must not pass for new ones.
        std::fs::create_dir_all(&job.out).unwrap();
        for capture in ["capture-0.rgp", "capture-1.rgp"] {
            std::fs::write(job.out.join(capture), "stale").unwrap();
        }
        let held = Held::stable(&job.panel).unwrap();
        let why = drive::capture(&job, Duration::ZERO, &|_| Ok(0)).unwrap_err();
        drop(held);
        assert!(why.contains("without a capture"), "{why}");
        let log = std::fs::read_to_string(log).unwrap();
        assert!(log.lines().last().unwrap().contains("normal"), "{log}");
    }

    /// A panel which logs what it is asked for, and captures right away.
    const PANEL: &str = r#"echo "panel $*" >> "$LOG"
while [ "$1" != "-o" ]; do shift; done
echo capture > "$2""#;

    /// The dispatches of every capture the panel was asked for.
    fn dispatches(log: &Path) -> Vec<u32> {
        let log = std::fs::read_to_string(log).unwrap_or_default();
        log.lines()
            .filter_map(|line| line.split_once("dispatch:1:"))
            .map(|(_, rest)| rest.split(' ').next().unwrap().parse().unwrap())
            .collect()
    }

    #[test]
    fn a_capture_grows_until_a_whole_frame_fits() {
        let (job, log) = job("grows", PANEL);
        let lacks = std::cell::RefCell::new(vec![0, 0, 1, 3]);
        let missing = |_: &Path| Ok(lacks.borrow_mut().pop().unwrap());
        let captures = drive::capture(&job, Duration::ZERO, &missing).unwrap();
        assert_eq!(captures.len(), 2);
        // The second one starts with what the first one took.
        assert_eq!(dispatches(&log), [100, 200, 400, 400]);
    }

    #[test]
    fn a_pass_which_is_never_captured_is_not_waited_for() {
        let (job, log) = job("never", PANEL);
        drive::capture(&job, Duration::ZERO, &|_| Ok(1)).unwrap();
        // Twice as much brought nothing new, and the next one knows.
        assert_eq!(dispatches(&log), [100, 200, 200]);
    }

    #[test]
    fn a_benchmark_is_captured_after_twice_the_time_it_took() {
        let (mut job, log) = job("warm", PANEL);
        job.warm = None;
        drive::capture(&job, Duration::from_secs(7), &|_| Ok(0)).unwrap();
        drive::capture(&job, Duration::ZERO, &|_| Ok(0)).unwrap();
        let log = std::fs::read_to_string(log).unwrap();
        let count = |delay: &str| log.matches(&format!("capture-delay {delay} ")).count();
        assert_eq!((count("14000"), count("3000")), (2, 2), "{log}");
    }

    #[test]
    fn a_benchmark_which_had_not_settled_is_captured_again_later() {
        let (mut job, log) = job("settles", PANEL);
        job.warm = Some(Duration::from_millis(100));
        // Says how far it is, and takes a second.
        job.benchmark = job.benchmark.with_file_name("slow");
        script(
            &job.benchmark,
            r#"echo settling > "$ONEIROI_PERF_STATE"; sleep 1
printf settled > "$ONEIROI_PERF_STATE"; exec sleep "$ONEIROI_PERF_HOLD""#,
        );
        drive::capture(&job, Duration::ZERO, &|_| Ok(0)).unwrap();
        // The first one was too early, those after it are not.
        assert_eq!(dispatches(&log), [100, 100, 100]);
        let log = std::fs::read_to_string(log).unwrap();
        let delays: Vec<u64> = log
            .lines()
            .filter_map(|line| line.split_once("capture-delay "))
            .map(|(_, rest)| rest.split(' ').next().unwrap().parse().unwrap())
            .collect();
        assert_eq!(delays[0], 100);
        assert!((1500..10_000).contains(&delays[1]), "{delays:?}");
        assert_eq!(delays[2], delays[1]);
    }

    /// Checks a case whose pass `Prepass` takes 100 µs before, and each of
    /// `after` in turn after, and how many captures that took.
    fn check(name: &str, after: &[f64], clocks: Clocks) -> (Checked, usize) {
        let (mut before, log) = job(&format!("{name}-before"), PANEL);
        let (mut slower, _) = job(&format!("{name}-after"), PANEL);
        slower.panel = before.panel.clone();
        let bench = |job: &mut Job, lengths: &[f64]| {
            let root = job.benchmark.parent().unwrap().to_path_buf();
            for (start, length) in lengths.iter().enumerate() {
                let mut times = Times {
                    device: "Test GPU".into(),
                    ..Times::default()
                };
                times.push([("Prepass", 0.0, *length), ("Draw Pass", 200.0, 300.0)]);
                times.save(&root.join(format!("start-{start}"))).unwrap();
            }
            job.benchmark = root.join("timed");
            script(
                &job.benchmark,
                &format!(
                    r#"cd '{}'
[ -z "$ONEIROI_PERF_TIMES" ] && exec sleep "$ONEIROI_PERF_HOLD"
start=$(cat count 2> /dev/null || echo 0)
echo $((start + 1)) > count
cp "start-$start" "$ONEIROI_PERF_TIMES""#,
                    root.display()
                ),
            );
            job.starts = 5;
        };
        bench(&mut before, &[100.0, 101.0, 99.0, 100.0, 100.0].repeat(2));
        bench(&mut slower, after);
        let [before, after] = [(&before, "a"), (&slower, "b")];
        let side = |(job, commit)| Side { job, commit };
        // What the capture says does not matter here, only that it is there.
        let decode = |_: &Path| Ok(Record::new("capture", &super::frame(super::stage())));
        let checked = check_case(
            "case",
            Some(side(before)),
            side(after),
            clocks,
            true,
            &decode,
        )
        .unwrap();
        (checked, dispatches(&log).len())
    }

    #[test]
    fn only_a_pass_slower_in_both_rounds_is_captured_on_both_builds() {
        let slow = [120.0, 121.0, 119.0, 120.0, 122.0];
        let same = [100.0, 99.0, 101.0, 100.0, 100.0];

        let (checked, captures) = check("same", &same, Clocks::Stable);
        assert!(!checked.slower());
        assert_eq!((checked.passing.len(), captures), (0, 0));

        // Slower once is chance, and nothing is captured for it.
        let (checked, captures) = check("once", &[slow, same].concat(), Clocks::Stable);
        assert!(!checked.slower());
        assert_eq!(
            (checked.passing.as_slice(), captures),
            (&["Prepass".to_string()][..], 0)
        );

        // Counters and instructions, for each build.
        let (checked, captures) = check("twice", &[slow, slow].concat(), Clocks::Stable);
        let changes = checked.changes.as_ref().unwrap();
        let slower: Vec<_> = changes.slower().map(|p| p.label.as_deref()).collect();
        assert_eq!((slower, captures), (vec![Some("Prepass")], 4));
        assert_eq!(checked.before.unwrap().captures.len(), 2);
        assert_eq!(checked.after.captures.len(), 2);

        // Faster is no reason either.
        let fast = [80.0, 81.0, 79.0, 80.0, 80.0];
        let (checked, captures) = check("faster", &fast, Clocks::Stable);
        assert!(!checked.slower());
        assert_eq!(captures, 0);
    }

    #[test]
    fn a_frame_which_may_be_slower_is_not_passed_over() {
        // The prepass ends after the draw in all starts but one, so the
        // frame, which takes 300 µs before, is longer in all but that one.
        let spread = [250.0, 330.0, 332.0, 331.0, 330.0];
        let (checked, _) = check("spread", &spread.repeat(2), Clocks::Stable);
        let text = crate::report::check(&[checked]);
        assert!(text.contains("**case may be slower**"), "{text}");

        let (checked, _) = check("steady", &[100.0; 5], Clocks::Stable);
        let text = crate::report::check(&[checked]);
        assert!(!text.contains("may be slower"), "{text}");
    }

    #[test]
    fn only_times_at_held_clocks_are_kept_next_to_those_of_other_cases() {
        let root = std::env::temp_dir().join(format!("oneiroi-perf-kept-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let same = [100.0, 99.0, 101.04, 100.0, 100.0];
        let (mut checked, _) = check("kept", &same, Clocks::Stable);
        let path = check::keep(&root, std::slice::from_ref(&checked))
            .unwrap()
            .unwrap();
        assert_eq!(path, root.join("test-gpu.json"));

        checked.case = "other".into();
        checked.after.clocks = Clocks::Normal;
        assert_eq!(
            check::keep(&root, std::slice::from_ref(&checked)).unwrap(),
            None
        );
        checked.after.clocks = Clocks::Stable;
        checked.after.commit = "b-dirty".into();
        assert_eq!(
            check::keep(&root, std::slice::from_ref(&checked)).unwrap(),
            None
        );
        checked.after.commit = "b".into();
        check::keep(&root, &[checked]).unwrap();
        let history = History::load(&root, "Test GPU").unwrap();
        assert_eq!(history.cases.keys().collect::<Vec<_>>(), ["case", "other"]);
        let kept = &history.cases["case"];
        assert_eq!((kept.commit.as_str(), kept.frame), ("b", 300.0));
        assert_eq!(kept.passes["Prepass"], 100.0);
    }

    #[test]
    fn a_capture_lacks_the_passes_it_does_not_hold() {
        let record = Record::new("capture", &super::frame(super::stage()));
        let labels = ["Prepass", "Draw Pass", "Shadow Pass"].map(String::from);
        assert_eq!(record.missing(&labels), 1);
        assert_eq!(record.missing(&labels[..2]), 0);
    }
}

#[test]
fn worktrees_share_the_build_of_the_base() {
    use crate::build::Place;
    let root = std::env::temp_dir().join(format!("oneiroi-perf-shared-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let git = |at: &str, args: &[&str]| {
        let mut git = std::process::Command::new("git");
        git.arg("-C").arg(root.join(at)).args(args);
        assert!(git.output().unwrap().status.success(), "{args:?}");
    };
    std::fs::create_dir_all(root.join("first")).unwrap();
    // Links in the path of the temporary directory are resolved by git.
    let first = std::fs::canonicalize(root.join("first")).unwrap();
    git("first", &["init", "--quiet"]);
    let empty = ["commit", "--quiet", "--allow-empty", "-m", "a"];
    let name = ["-c", "user.name=a", "-c", "user.email=a"];
    git("first", &[&name[..], &empty].concat());
    git(
        "first",
        &["worktree", "add", "--quiet", "--detach", "../second"],
    );

    for checkout in ["first", "second"] {
        let Place(shared) = Place::of(&root.join(checkout)).unwrap();
        std::fs::create_dir_all(&shared).unwrap();
        let shared = std::fs::canonicalize(shared).unwrap();
        assert_eq!(shared, first.join("target").join("perf"), "{checkout}");
    }
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn checks_build_together_and_measure_alone() {
    use crate::build::{Turn, lock};
    let root = std::env::temp_dir().join(format!("oneiroi-perf-turns-{}", std::process::id()));
    let path = root.join("quiet.lock");
    let building = lock(&path, Turn::Together).unwrap();
    // Would never return if the first kept it out.
    let (send, receive) = std::sync::mpsc::channel();
    let wait = std::time::Duration::from_secs(20);
    std::thread::scope(|scope| {
        let other = send.clone();
        let path = &path;
        scope.spawn(move || {
            let _building = lock(path, Turn::Together).unwrap();
            other.send(Turn::Together).unwrap();
        });
        let next = receive.recv_timeout(wait);
        scope.spawn(move || {
            let _measuring = lock(path, Turn::Alone).unwrap();
            send.send(Turn::Alone).unwrap();
        });
        let early = receive.recv_timeout(std::time::Duration::from_millis(200));
        drop(building);
        assert_eq!(next, Ok(Turn::Together));
        assert!(early.is_err(), "measured next to a build");
        assert_eq!(receive.recv_timeout(wait), Ok(Turn::Alone));
    });
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn a_commit_of_the_base_is_built_once() {
    use crate::build::{Kind, Program, keep_built};
    let root = std::env::temp_dir().join(format!("oneiroi-perf-built-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    // Two cases of one benchmark, and one of another.
    let program = |name| Program {
        kind: Kind::Bin,
        name,
    };
    let cases = [program("one"), program("one"), program("other")];
    let output = root.join("output");
    let builds = std::cell::Cell::new(0);
    let check = |commit: &str, has: usize| {
        let build = &mut || {
            builds.set(builds.get() + 1);
            std::fs::write(&output, commit).unwrap();
            Ok((0..3)
                .map(|at| (at < has).then(|| output.clone()))
                .collect())
        };
        keep_built(&root.join(commit), &cases[..], build).unwrap()
    };
    let (a, b) = (check("a", 3), check("b", 3));
    assert_eq!(check("a", 3), a);
    assert_eq!(builds.get(), 2);
    // What was built later in the same place replaced nothing which another
    // check may still be measuring.
    let read = |path: &Option<_>| std::fs::read_to_string(path.as_ref().unwrap()).unwrap();
    assert_eq!(a.iter().map(read).collect::<Vec<_>>(), ["a"; 3]);
    assert_eq!(b.iter().map(read).collect::<Vec<_>>(), ["b"; 3]);
    // One which the commit does not have is no copy of another.
    let c = check("c", 2);
    assert_eq!((read(&c[1]), &c[2]), ("c".into(), &None));
    std::fs::remove_dir_all(&root).unwrap();
}

/// Shell scripts are the commands.
#[cfg(unix)]
#[test]
fn a_command_runs_alone_and_is_told_so() {
    use crate::build::{Place, Turn, lock};
    let root = std::env::temp_dir().join(format!("oneiroi-perf-command-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let place = Place(root.clone());
    let building = place.turn(Turn::Together).unwrap();
    let begun = root.join("begun");
    let script = r#"touch "$0/begun"; test "$ONEIROI_PERF_HAS_TURN" = 1 || exit 1; exit 7"#;
    std::thread::scope(|scope| {
        let ended = scope.spawn(|| {
            let mut command = std::process::Command::new("sh");
            place.alone(command.args(["-c", script]).arg(&root))
        });
        std::thread::sleep(std::time::Duration::from_millis(200));
        let early = begun.exists();
        drop(building);
        assert_eq!(ended.join().unwrap(), Ok(7));
        assert!(!early, "ran next to a build");
    });
    // Its turn ended with it. Would never return otherwise.
    drop(lock(&root.join("quiet.lock"), Turn::Alone).unwrap());
    std::fs::remove_dir_all(&root).unwrap();
}
