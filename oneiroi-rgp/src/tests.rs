//! Streams and files built bit by bit from the layouts in
//! rocprof-trace-decoder (`gfx10token.h`), Mesa (`ac_sqtt.h`) and the RDF
//! specification, read back.

use crate::{
    capture::{self, Step},
    isa::{self, Class},
    marker::{self, Api, Caches, Kind, Reason, Waits},
    pipeline::{self, Limits, msgpack},
    rdf,
    sqtt::{Issued, Token, Tokens, field},
};

/// Writes fields from the lowest bit up, as the thread trace does.
#[derive(Default)]
struct Bits {
    bits: Vec<bool>,
}

impl Bits {
    fn put(&mut self, value: u64, count: u32) -> &mut Self {
        for i in 0..count {
            self.bits.push(value >> i & 1 == 1);
        }
        self
    }

    fn bytes(&self) -> Vec<u8> {
        let mut out = vec![0u8; self.bits.len().div_ceil(8)];
        for (i, &bit) in self.bits.iter().enumerate() {
            out[i / 8] |= (bit as u8) << (i % 8);
        }
        out
    }

    fn nop(&mut self) -> &mut Self {
        self.put(0, 4)
    }

    /// The clock moves on by `delta + 4`.
    fn time(&mut self, delta: u64) -> &mut Self {
        self.put(0b1000, 4).put(delta, 4)
    }

    fn long_time(&mut self, delta: u64) -> &mut Self {
        self.put(0b0000001, 7).put(0, 5).put(delta, 36)
    }

    fn realtime(&mut self, stamp: u64) -> &mut Self {
        self.put(0b0000001, 7)
            .put(0, 1)
            .put(0, 1) // pl
            .put(1, 1) // rt
            .put(0, 2)
            .put(stamp, 36)
    }

    fn reg(&mut self, queue: (u64, u64), compute: bool, register: u64, value: u64) -> &mut Self {
        self.put(0b1001, 4)
            .put(0, 3)
            .put(queue.1, 2)
            .put(queue.0, 2)
            .put(0, 4)
            .put(compute as u64, 1)
            .put(register, 16)
            .put(value, 32)
    }

    fn markers(&mut self, dwords: &[u32]) -> &mut Self {
        for (i, &dword) in dwords.iter().enumerate() {
            let register = [marker::USERDATA_2, marker::USERDATA_3][i % 2];
            self.reg((0, 0), false, register as u64, dword as u64);
        }
        self
    }

    /// The command processor issues a dispatch on `queue`.
    fn issue(&mut self, queue: (u64, u64)) -> &mut Self {
        self.put(0b1110001, 7)
            .put(0, 3)
            .put(0, 4) // vmid
            .put(queue.1, 2)
            .put(queue.0, 2)
            .put(2, 2)
            .put(0x45, 32)
            .put(0, 12)
    }

    /// An engine launches the waves of the next dispatch.
    fn launch(&mut self) -> &mut Self {
        self.reg((0, 0), true, 0, 0x45)
    }

    fn wave_start(&mut self, slot: (u64, u64, u64, u64), stage: u64) -> &mut Self {
        let (sa, simd, wgp, wave) = slot;
        self.put(0b01100, 5)
            .put(0, 2)
            .put(sa, 1)
            .put(simd, 2)
            .put(wgp, 3)
            .put(wave, 5)
            .put(stage, 4) // queue and the low bit of pipe
            .put(0, 1)
            .put(0, 1) // me
            .put(1, 1)
            .put(0, 7)
    }

    fn wave_end(&mut self, slot: (u64, u64, u64, u64)) -> &mut Self {
        let (sa, simd, wgp, wave) = slot;
        self.put(0b10101, 5)
            .put(0, 3)
            .put(sa, 1)
            .put(simd, 2)
            .put(wgp, 3)
            .put(0, 1)
            .put(wave, 5)
    }

    /// Moves the clock to `clock`, from `now`.
    fn until(&mut self, now: &mut u64, clock: u64) -> &mut Self {
        self.long_time(clock - *now);
        *now = clock;
        self
    }
}

#[test]
fn tokens_keep_their_clock_and_fields_across_byte_boundaries() {
    let mut bits = Bits::default();
    // A nop first puts every later token off the byte grid.
    bits.nop()
        .time(3)
        .realtime(0x9_8765_4321)
        .long_time(1000)
        .wave_start((1, 2, 5, 17), 6)
        .nop()
        .wave_end((1, 2, 5, 17))
        .reg((0, 0), false, 0xc342, 0xdead_beef);
    let packets: Vec<_> = Tokens::new(&bits.bytes()).collect();
    let tokens: Vec<Token> = packets.iter().map(|p| p.token).collect();
    assert_eq!(
        tokens,
        [
            Token::Time,
            Token::Timestamp,
            Token::Timestamp,
            Token::WaveStart,
            Token::WaveEnd,
            Token::Reg
        ]
    );
    assert_eq!(packets[0].clock, 7);
    assert_eq!(packets[1].realtime(), Some(0x9_8765_4321));
    assert_eq!(
        packets[1].clock, 7,
        "a sample of the timestamp takes no time"
    );
    assert_eq!(packets[2].realtime(), None);
    assert_eq!(packets[2].clock, 1007);
    let start = packets[3].bits;
    let end = packets[4].bits;
    assert_eq!(field::wave_start_slot(start), field::wave_end_slot(end));
    assert_eq!(field::wave_start_slot(start), 1 | 2 << 1 | 5 << 3 | 17 << 6);
    assert_eq!(field::wave_start_stage(start), 6);
    assert_eq!(
        field::reg(packets[5].bits),
        ((0, 0), false, 0xc342, 0xdead_beef)
    );
}

#[test]
fn markers_take_their_own_size_so_the_next_one_reads_right() {
    let name = b"Oneiroi Lod Look";
    let mut dwords = vec![
        // A dispatch with thread dimensions: 6 dwords.
        6 << 7 | 1 << 31,
        7,
        3,
        64,
        1,
        1,
        // Push a label: header, length, then the string padded to dwords.
        5 | 2 << 12,
        name.len() as u32,
    ];
    dwords.extend(name.chunks(4).map(|c| {
        let mut word = [0u8; 4];
        word[..c.len()].copy_from_slice(c);
        u32::from_le_bytes(word)
    }));
    dwords.extend([
        // Bind a compute pipeline.
        0xc | 1 << 7,
        0x89ab_cdef,
        0x0123_4567,
        // A draw without dimensions: 3 dwords.
        43 << 7,
        7,
        4,
        // Pop: one dword.
        5 | 1 << 12,
    ]);
    let clocked: Vec<(u64, u32)> = dwords.iter().map(|&d| (0, d)).collect();
    let kinds: Vec<Kind> = marker::parse(&clocked)
        .into_iter()
        .map(|m| m.kind)
        .collect();
    assert_eq!(
        kinds,
        [
            Kind::Event {
                api: Api::DISPATCH,
                command_buffer: 7,
                command: 3,
                threads: Some([64, 1, 1]),
            },
            Kind::Push("Oneiroi Lod Look".into()),
            Kind::Bind {
                compute: true,
                hash: 0x0123_4567_89ab_cdef,
            },
            Kind::Event {
                api: Api(43),
                command_buffer: 7,
                command: 4,
                threads: None,
            },
            Kind::Pop,
        ]
    );
}

/// An RDF file of the chunks given.
fn rdf_file(chunks: &[(&str, Vec<u8>)]) -> Vec<u8> {
    let mut file = vec![0u8; 32];
    let mut entries = Vec::new();
    for (id, data) in chunks {
        let at = file.len() as i64;
        file.extend_from_slice(data);
        let mut entry = [0u8; 64];
        entry[..id.len()].copy_from_slice(id.as_bytes());
        entry[20..24].copy_from_slice(&1u32.to_le_bytes());
        for (i, value) in [at, 0, at, data.len() as i64, 0].into_iter().enumerate() {
            entry[24 + 8 * i..32 + 8 * i].copy_from_slice(&value.to_le_bytes());
        }
        entries.extend_from_slice(&entry);
    }
    let index = file.len() as i64;
    file.extend_from_slice(&entries);
    file[..8].copy_from_slice(b"AMD_RDF ");
    file[8..12].copy_from_slice(&3u32.to_le_bytes());
    file[16..24].copy_from_slice(&index.to_le_bytes());
    file[24..32].copy_from_slice(&(entries.len() as i64).to_le_bytes());
    file
}

#[test]
fn rdf_lists_chunks_and_refuses_what_it_cant_read() {
    let file = rdf_file(&[("AsicInfo", vec![1, 2, 3]), ("SqttData", vec![4, 5])]);
    let chunks = rdf::chunks(&file).unwrap();
    assert_eq!(chunks.len(), 2);
    assert_eq!(chunks[1].id, "SqttData");
    assert_eq!(&file[chunks[1].data.clone()], &[4, 5]);

    let mut compressed = file.clone();
    let index = rdf::u64_at(&file, 16) as usize;
    compressed[index + 16] = 1;
    assert!(matches!(
        rdf::chunks(&compressed),
        Err(rdf::Error::Compressed(id)) if id == "AsicInfo"
    ));
    assert!(matches!(
        rdf::chunks(&file[..file.len() - 1]),
        Err(rdf::Error::Truncated)
    ));
    assert!(matches!(rdf::chunks(b"B00P...."), Err(rdf::Error::NotRdf)));
}

/// One frame on two shader engines: two dispatches in a pass, then a draw.
/// Engine 0 runs at 200 MHz and has the markers; engine 1 has its own clock.
fn two_engine_capture() -> Vec<u8> {
    let pass = b"Pass";
    let draw = b"Draw";
    let label = |name: &[u8; 4]| [5 | 2 << 12, 4, u32::from_le_bytes(*name)];
    let dispatch = |command: u32| [6 << 7, 1, command];
    let a = (0, 0, 0, 1);
    let b = (0, 1, 0, 2);
    let c = (1, 0, 3, 4);

    let mut e0 = Bits::default();
    let mut now = 0;
    e0.realtime(1000); // clock 0 is 10 µs
    e0.markers(&label(pass)).markers(&dispatch(0));
    e0.until(&mut now, 50).issue((0, 0)).launch();
    e0.until(&mut now, 100).wave_start(a, 6);
    e0.until(&mut now, 200).markers(&dispatch(1)).issue((0, 0));
    // Issued but not launched yet: a late wave of the first dispatch.
    e0.until(&mut now, 230).wave_start(b, 6);
    e0.until(&mut now, 260).launch();
    e0.until(&mut now, 270).wave_start(c, 6); // the second dispatch's
    e0.until(&mut now, 300).wave_end(a);
    e0.until(&mut now, 400).wave_end(b);
    e0.until(&mut now, 450).wave_end(c);
    e0.markers(&[5 | 1 << 12])
        .markers(&label(draw))
        .markers(&[0, 1, 2]);
    e0.until(&mut now, 600).wave_start(a, 0);
    e0.until(&mut now, 1500).wave_end(a);
    e0.markers(&[5 | 1 << 12]);
    e0.until(&mut now, 2000).realtime(2000); // 2000 clocks are 10 µs

    let mut e1 = Bits::default();
    let mut now = 0;
    e1.realtime(1100); // clock 0 is 11 µs here
    e1.until(&mut now, 40).issue((0, 0)).launch();
    e1.until(&mut now, 60).issue((0, 0)).launch();
    e1.until(&mut now, 100).wave_start(a, 6); // the second dispatch's
    e1.until(&mut now, 1000).wave_end(a);
    e1.until(&mut now, 2000).realtime(2100);

    rdf_file(&[("SqttData", e0.bytes()), ("SqttData", e1.bytes())])
}

#[test]
fn waves_go_to_the_dispatch_launched_before_them_on_their_engine() {
    let capture = capture::read(&two_engine_capture()).unwrap();
    assert!(capture.checks.clean(), "{:?}", capture.checks);
    assert_eq!(capture.shader_engines, 2);
    let summary: Vec<_> = capture
        .events
        .iter()
        .map(|e| {
            (
                e.api,
                capture.labels[e.label].join("/"),
                e.dispatches,
                e.waves,
            )
        })
        .collect();
    assert_eq!(
        summary,
        [
            ("Dispatch", "Pass".to_string(), 1, 2),
            ("Dispatch", "Pass".to_string(), 1, 2),
            ("Draw", "Draw".to_string(), 0, 1),
        ]
    );
    // Times count from the first wave, at clock 100 of engine 0 (10.5 µs).
    let near = |a: f64, b: f64| (a - b).abs() < 1e-9;
    let span = |i: usize| capture.events[i].span.unwrap();
    // The first dispatch: clocks 100 to 400 of engine 0, with wave `b`
    // which started after the second was issued but before it launched.
    assert!(
        near(span(0).0, 0.0) && near(span(0).1, 1.5),
        "{:?}",
        span(0)
    );
    // The second: from clock 270 of engine 0 (11.35 µs) to clock 1000 of
    // engine 1, which is 11 + 1000 × 0.005 = 16 µs.
    assert!(
        near(span(1).0, 0.85) && near(span(1).1, 5.5),
        "{:?}",
        span(1)
    );
    assert!(
        near(span(2).0, 2.5) && near(span(2).1, 7.0),
        "{:?}",
        span(2)
    );
    assert!(capture.events[2].approximate && !capture.events[0].approximate);
}

#[test]
fn an_engine_which_launches_fewer_dispatches_than_were_issued_is_reported() {
    let mut e0 = Bits::default();
    e0.realtime(0)
        .markers(&[6 << 7, 1, 0])
        .issue((0, 0))
        .launch()
        .markers(&[6 << 7, 1, 1])
        .issue((0, 0))
        .long_time(100)
        .realtime(100);
    let file = rdf_file(&[("SqttData", e0.bytes())]);
    let capture = capture::read(&file).unwrap();
    assert_eq!(capture.checks.dispatch_mismatches, [(0, 1, 2)]);
    assert!(!capture.checks.clean());
}

#[test]
fn waves_and_the_clock_are_kept_on_the_time_line() {
    let capture = capture::read(&two_engine_capture()).unwrap();
    // 2000 clocks in 10 µs.
    assert!((capture.clock_mhz - 200.0).abs() < 1e-9);
    let waves = &capture.waves;
    let all: Vec<(u32, u8)> = waves
        .event
        .iter()
        .copied()
        .zip(waves.engine.iter().copied())
        .collect();
    // In the order they started: the first dispatch's two waves, the
    // second's on engine 0 (11.35 µs) and on engine 1 (11.5), the draw's.
    assert_eq!(all, [(0, 0), (0, 0), (1, 0), (1, 1), (2, 0)]);
    assert_eq!((waves.start[0], waves.end[0]), (0.0, 1.0));
    // They are what the events were summed from.
    for (index, event) in capture.events.iter().enumerate() {
        let own = (0..waves.len()).filter(|&w| waves.event[w] == index as u32);
        let time: f32 = own.map(|w| waves.end[w] - waves.start[w]).sum();
        assert!((time as f64 - event.wave_time).abs() < 1e-5);
    }
}

#[test]
fn barriers_keep_who_asked_and_what_they_did() {
    let mut e0 = Bits::default();
    let mut now = 0;
    e0.realtime(0);
    // An end whose start came before the capture.
    e0.markers(&[4, 0]);
    // Label `Pass`, then a barrier of the program: waits for compute
    // (bit 30), drops L0 and writes back L2 (bits 1, 4 of the second).
    e0.markers(&[5 | 2 << 12, 4, u32::from_le_bytes(*b"Pass")]);
    e0.markers(&[3, 1]);
    e0.until(&mut now, 200)
        .markers(&[4 | 1 << 30, 1 << 1 | 1 << 4]);
    // One of the driver, with two transitions, one of which decompresses.
    e0.markers(&[3, 0xc000_0001, 9 | 1 << 10, 0, 9 | 1 << 14, 0]);
    e0.until(&mut now, 300).markers(&[4 | 1 << 29, 2 << 10]);
    // Another end without a start: not a barrier of its own.
    e0.markers(&[4, 0]);
    // A wave, for the time line to start at: clock 400.
    e0.markers(&[6 << 7, 1, 0]).issue((0, 0)).launch();
    e0.until(&mut now, 400).wave_start((0, 0, 0, 1), 6);
    e0.until(&mut now, 500).wave_end((0, 0, 0, 1));
    e0.until(&mut now, 2000).realtime(1000);
    let capture = capture::read(&rdf_file(&[("SqttData", e0.bytes())])).unwrap();
    assert!(capture.checks.clean(), "{:?}", capture.checks);
    let [program, driver] = &capture.barriers[..] else {
        panic!("{:?}", capture.barriers)
    };
    // 200 clocks are a µs.
    assert!((program.start + 2.0).abs() < 1e-9 && (program.end + 1.0).abs() < 1e-9);
    assert_eq!(capture.labels[program.label], ["Pass"]);
    assert_eq!(program.reason, Reason::Program);
    let compute = Waits {
        compute: true,
        ..Waits::default()
    };
    assert_eq!(program.waits, compute);
    let both = Caches {
        flushed: true,
        invalidated: true,
    };
    assert_eq!(program.caches, both);
    assert_eq!(driver.reason, Reason::Driver);
    assert!(driver.waits.pixel && !driver.waits.compute);
    assert_eq!(driver.caches, Caches::default());
    assert_eq!((driver.transitions, driver.rewrites), (2, 1));
}

/// Code from dwords, as the ELF stores it.
fn code(dwords: &[u32]) -> Vec<u8> {
    dwords.iter().flat_map(|d| d.to_le_bytes()).collect()
}

#[test]
fn instructions_have_the_size_and_class_llvm_gives_them() {
    // Encodings and meanings from llvm-objdump / llvm-mc (gfx1101).
    let cases: &[(&[u32], usize, Class)] = &[
        // s_mov_b32 m0, s9
        (&[0xBEFD0009], 4, Class::Salu),
        // s_mul_i32 s4, s2, 0x480: a literal
        (&[0x9604FF02, 0x00000480], 8, Class::Salu),
        // s_load_b256
        (&[0xF4080F04, 0xF80000B0], 8, Class::Smem),
        // v_add_nc_u32_e32 v1, 32, v1 / with a literal
        (&[0x4A0202A0], 4, Class::Valu),
        (&[0x4A0200FF, 0x0000020C], 8, Class::Valu),
        // v_mad_u32_u24 (VOP3)
        (&[0xD60B0000, 0x0011490A], 8, Class::Valu),
        // ds_load_b32, lds_param_load
        (&[0xD8D80000, 0x0200000B], 8, Class::Lds),
        (&[0xCE0F0802], 4, Class::Lds),
        // scratch_load_b32
        (&[0xDC510000, 0x007C0000], 8, Class::Vmem),
        // image_sample_d v[0:3], v[0:5], s[0:7], s[8:11], 2D
        (&[0xF0700F04, 0x08000000], 8, Class::Vmem),
        // image_load v[0:3], [v7, v3], s[0:7], 2D: the second address follows
        (&[0xF0000F05, 0x00000007, 0x00000003], 12, Class::Vmem),
        // exp prim: its token names no wave
        (&[0xF8002941, 0x00000002], 8, Class::Silent),
        // s_delay_alu
        (&[0xBF870499], 4, Class::Silent),
        // s_waitcnt, s_waitcnt_vscnt, s_waitcnt_depctr
        (&[0xBF89FC07], 4, Class::Wait),
        (&[0xBC7C0000], 4, Class::Wait),
        (&[0xBF88FFFE], 4, Class::Wait),
        // s_endpgm, s_version
        (&[0xBFB00000], 4, Class::Immediate),
        (&[0xB0800000], 4, Class::Immediate),
        // s_call_b64, s_setpc_b64
        (&[0xBA000004], 4, Class::Indirect),
        (&[0xBE804800], 4, Class::Indirect),
    ];
    for (dwords, length, class) in cases {
        let bytes = code(dwords);
        assert_eq!(isa::length(&bytes), Some(*length), "{dwords:08x?}");
        assert_eq!(isa::class(&bytes, 0, *length), *class, "{dwords:08x?}");
        // Cut short, it has no length.
        assert_eq!(isa::length(&bytes[..length - 1]), None);
    }
    // s_branch 15 at 0x100, s_cbranch_execz -12 at 0x182c.
    let branch = code(&[0xBFA0000F]);
    assert_eq!(
        isa::class(&branch, 0x100, 4),
        Class::Branch {
            target: 0x100 + 4 + 15 * 4,
            conditional: false
        }
    );
    let back = code(&[0xBFA5FFF4]);
    assert_eq!(
        isa::class(&back, 0x182c, 4),
        Class::Branch {
            target: 0x1800,
            conditional: true
        }
    );
}

#[test]
fn inst_tokens_name_what_rocprof_trace_decoder_says() {
    assert_eq!(Issued::of_inst(0x00), Some(Issued::Salu));
    assert_eq!(Issued::of_inst(0x03), Some(Issued::Taken));
    assert_eq!(Issued::of_inst(0x04), Some(Issued::NotTaken));
    // "jump" is s_branch, a scalar instruction.
    assert_eq!(Issued::of_inst(0x05), Some(Issued::Salu));
    assert_eq!(Issued::of_inst(0x12), Some(Issued::Valu));
    assert_eq!(Issued::of_inst(0x29), Some(Issued::Lds));
    assert_eq!(Issued::of_inst(0x6f), Some(Issued::Lds));
    assert_eq!(Issued::of_inst(0x21), Some(Issued::Vmem));
    // Export requests and memory of other SIMDs belong to no traced wave.
    assert_eq!(Issued::of_inst(0x15), None);
    assert_eq!(Issued::of_inst(0x50), None);
}

/// The loop that writes a mesh shader's primitives.
fn export_loop() -> Vec<u8> {
    code(&[
        0xBF870499, // 0x00 s_delay_alu
        0x4A000081, // 0x04 v_add_nc_u32 v0, 1, v0
        0xF8002941, 0x00000002, // 0x08 exp prim v2
        0xBF89FFF0, // 0x10 s_waitcnt expcnt(0)
        0xBFA5FFFB, // 0x14 s_cbranch_execz 0x04
        0xBFB00000, // 0x18 s_endpgm
    ])
}

fn steps(list: &[(u64, Issued)]) -> Vec<Step> {
    list.iter()
        .map(|&(clock, issued)| Step { clock, issued })
        .collect()
}

fn walk(code: &[u8], list: &[(u64, Issued)]) -> (Vec<(u64, u64, u64)>, bool) {
    let mut found: Vec<(u64, u64, u64)> = Vec::new();
    let lost = capture::walk(code, 0, 0, &steps(list), |offset, cycles| {
        match found.iter_mut().find(|f| f.0 == offset) {
            Some(f) => {
                f.1 += 1;
                f.2 += cycles;
            }
            None => found.push((offset, 1, cycles)),
        }
    });
    found.sort();
    (found, lost)
}

#[test]
fn a_traced_wave_is_walked_through_its_code_token_by_token() {
    use Issued::*;
    let code = export_loop();
    // Twice round the loop: the export and s_delay_alu report nothing.
    let (found, lost) = walk(
        &code,
        &[
            (10, Valu),
            (20, Immediate),
            (25, Taken),
            (30, Valu),
            (100, Immediate),
            (101, NotTaken),
            (105, Immediate),
        ],
    );
    assert!(!lost);
    // (offset, hits, clocks waited since the step before)
    assert_eq!(
        found,
        [
            (0x04, 2, 10 + 5),
            (0x10, 2, 10 + 70),
            (0x14, 2, 5 + 1),
            (0x18, 1, 4)
        ]
    );
}

#[test]
fn a_walk_out_of_step_with_its_trace_says_so() {
    use Issued::*;
    let code = export_loop();
    // A second VALU token where the wait must report: out of step.
    let (found, lost) = walk(&code, &[(10, Valu), (20, Valu)]);
    assert!(lost);
    assert_eq!(found, [(0x04, 1, 10)]);
    // A conditional branch needs a branch token.
    let (_, lost) = walk(&code, &[(10, Valu), (20, Immediate), (25, Salu)]);
    assert!(lost);
    // An immediate the VALU took is owed back by the wait, which then takes
    // the VALU's token.
    let (found, lost) = walk(&code, &[(10, Immediate), (20, Valu), (25, NotTaken)]);
    assert!(!lost);
    assert_eq!(found, [(0x04, 1, 10), (0x10, 1, 10), (0x14, 1, 5)]);
    // s_branch reports as a scalar instruction and is followed.
    let jump = code_jumping_back();
    let (found, lost) = walk(&jump, &[(1, Valu), (2, Salu), (3, Valu)]);
    assert!(!lost);
    assert_eq!(found, [(0x00, 2, 2), (0x04, 1, 1)]);
}

/// v_add, then s_branch back to it.
fn code_jumping_back() -> Vec<u8> {
    code(&[0x4A000081, 0xBFA0FFFE])
}

/// MessagePack as PAL writes it, by hand.
mod pack {
    pub fn str(out: &mut Vec<u8>, s: &str) {
        out.push(0xa0 | s.len() as u8);
        out.extend(s.as_bytes());
    }
    pub fn map(out: &mut Vec<u8>, len: u8) {
        out.push(0x80 | len);
    }
    pub fn array(out: &mut Vec<u8>, len: u8) {
        out.push(0x90 | len);
    }
    /// As the smallest encoding, as msgpack writers do.
    pub fn uint(out: &mut Vec<u8>, n: u32) {
        match n {
            0..=0x7f => out.push(n as u8),
            0x80..=0xff => out.extend([0xcc, n as u8]),
            0x100..=0xffff => {
                out.push(0xcd);
                out.extend((n as u16).to_be_bytes());
            }
            _ => {
                out.push(0xce);
                out.extend(n.to_be_bytes());
            }
        }
    }
}

#[test]
fn pipeline_metadata_gives_each_stage_its_resources() {
    let mut m = Vec::new();
    pack::map(&mut m, 2);
    pack::str(&mut m, "amdpal.version");
    pack::array(&mut m, 2);
    pack::uint(&mut m, 3);
    pack::uint(&mut m, 0);
    pack::str(&mut m, "amdpal.pipelines");
    pack::array(&mut m, 1);
    pack::map(&mut m, 1);
    pack::str(&mut m, ".hardware_stages");
    pack::map(&mut m, 2);
    pack::str(&mut m, ".cs");
    pack::map(&mut m, 6);
    pack::str(&mut m, ".vgpr_count");
    pack::uint(&mut m, 84);
    pack::str(&mut m, ".sgpr_count");
    pack::uint(&mut m, 200);
    pack::str(&mut m, ".lds_size");
    pack::uint(&mut m, 32768);
    pack::str(&mut m, ".scratch_memory_size");
    pack::uint(&mut m, 70000);
    pack::str(&mut m, ".wgp_mode");
    m.push(0xc3);
    pack::str(&mut m, ".threadgroup_dimensions");
    pack::array(&mut m, 3);
    pack::uint(&mut m, 256);
    pack::uint(&mut m, 1);
    pack::uint(&mut m, 1);
    pack::str(&mut m, ".ps");
    pack::map(&mut m, 2);
    pack::str(&mut m, ".vgpr_count");
    pack::uint(&mut m, 11);
    pack::str(&mut m, ".wavefront_size");
    pack::uint(&mut m, 32);

    let value = msgpack::read(&m).unwrap();
    let stages = pipeline::stages_from_metadata(&value);
    assert_eq!(stages.len(), 2);
    let (cs, ps) = (&stages[0], &stages[1]);
    assert_eq!(cs.name, "cs");
    assert_eq!(
        (cs.vgprs, cs.sgprs, cs.lds, cs.scratch),
        (84, 200, 32768, 70000)
    );
    assert!(cs.wgp_mode);
    assert_eq!(cs.threads, Some([256, 1, 1]));
    // Wave size defaults to 64 when not given.
    assert_eq!(cs.wave_size, 64);
    assert_eq!((ps.name.as_str(), ps.vgprs, ps.wave_size), ("ps", 11, 32));
    assert!(!ps.wgp_mode);
    assert_eq!(ps.threads, None);
}

#[test]
fn occupancy_follows_registers_then_lds() {
    let limits = Limits::default();
    let mut stage = pipeline::Stage {
        name: "cs".into(),
        vgprs: 84,
        sgprs: 47,
        lds: 0,
        scratch: 0,
        wave_size: 64,
        wgp_mode: false,
        threads: Some([64, 1, 1]),
    };
    // 84 VGPRs are 168 for wave64, 7 steps of 24: 1536 / 168. A capture
    // of this shader has 8.8 waves on each SIMD on average.
    assert_eq!(stage.occupancy(&limits), 9);
    stage.wave_size = 32;
    assert_eq!(stage.occupancy(&limits), 16);
    // Below the minimum allocation, as if 24.
    stage.vgprs = 1;
    assert_eq!(stage.occupancy(&limits), 16);
    // 48 KiB of LDS: one group of 2 waves per CU, 1 per SIMD.
    stage.lds = 48 * 1024;
    assert_eq!(stage.occupancy(&limits), 1);
    // In WGP mode the group has twice the LDS and SIMDs.
    stage.wgp_mode = true;
    assert_eq!(stage.occupancy(&limits), 1);
    stage.lds = 16 * 1024;
    assert_eq!(stage.occupancy(&limits), 4);
}

/// Three events as in a capture of the scatter bench: the prepass, a short
/// wait for a barrier, and the draw handed over much later.
fn capture_with_gaps() -> capture::Capture {
    let event = |api: Api, issued: f64, span: (f64, f64)| capture::Event {
        queue: (0, 0),
        api: api.name(),
        kind: api,
        issued,
        label: 0,
        threads: None,
        pipeline: None,
        dispatches: 1,
        waves: 1,
        span: Some(span),
        wave_time: span.1 - span.0,
        approximate: false,
        traced_waves: 0,
        instructions: Vec::new(),
    };
    capture::Capture {
        device: "test".into(),
        shader_engines: 1,
        events: vec![
            event(Api::DISPATCH, 0.0, (0.0, 100.0)),
            event(Api::DISPATCH_INDIRECT, 101.0, (130.0, 500.0)),
            event(Api::DRAW_MESH_TASKS, 1400.0, (1420.0, 3000.0)),
        ],
        labels: vec![Vec::new()],
        busy: vec![(0.0, 100.0), (130.0, 500.0), (1420.0, 3000.0)],
        pipelines: Vec::new(),
        limits: Limits::default(),
        checks: capture::Checks::default(),
        counters: None,
        barriers: Vec::new(),
        waves: capture::Waves::default(),
        clock_mhz: 0.0,
    }
}

#[test]
fn gaps_name_the_events_around_them_and_whether_the_gpu_had_the_next() {
    let mut capture = capture_with_gaps();
    let gaps = crate::report::gaps(&capture, 10.0);
    assert_eq!(
        gaps,
        [
            crate::report::Gap {
                span: (100.0, 130.0),
                before: Some(0),
                after: Some(1),
            },
            crate::report::Gap {
                span: (500.0, 1420.0),
                before: Some(1),
                after: Some(2),
            },
        ]
    );
    // Issued 1 µs into a 30 µs gap: the GPU had it and held it back.
    assert_eq!(gaps[0].starved(&capture), Some(false));
    // Issued 900 µs into a 920 µs gap: nothing was handed over before.
    assert_eq!(gaps[1].starved(&capture), Some(true));

    // Issued only at its end, but with barriers all the way there.
    capture.events[1].issued = 129.0;
    assert_eq!(gaps[0].starved(&capture), Some(true));
    let barrier = |start: f64, end: f64| capture::Barrier {
        queue: (0, 0),
        start,
        end,
        label: 0,
        reason: marker::Reason::Program,
        waits: marker::Waits::default(),
        caches: marker::Caches::default(),
        transitions: 0,
        rewrites: 0,
    };
    capture.barriers = vec![
        barrier(90.0, 104.0),
        barrier(106.0, 127.0),
        // As at the start of the next submit: not what the GPU waited for.
        barrier(1390.0, 1399.0),
    ];
    assert_eq!(gaps[0].starved(&capture), Some(false));
    assert_eq!(gaps[1].starved(&capture), Some(true));
    // Shorter gaps than asked for are left out.
    assert_eq!(crate::report::gaps(&capture, 31.0).len(), 1);
}

/// An RDF file whose chunks have headers too.
fn rdf_file_with_headers(chunks: &[(&str, Vec<u8>, Vec<u8>)]) -> Vec<u8> {
    let mut file = vec![0u8; 32];
    let mut entries = Vec::new();
    for (id, header, data) in chunks {
        let header_at = file.len() as i64;
        file.extend_from_slice(header);
        let data_at = file.len() as i64;
        file.extend_from_slice(data);
        let mut entry = [0u8; 64];
        entry[..id.len()].copy_from_slice(id.as_bytes());
        entry[20..24].copy_from_slice(&1u32.to_le_bytes());
        let fields = [
            header_at,
            header.len() as i64,
            data_at,
            data.len() as i64,
            0,
        ];
        for (i, value) in fields.into_iter().enumerate() {
            entry[24 + 8 * i..32 + 8 * i].copy_from_slice(&value.to_le_bytes());
        }
        entries.extend_from_slice(&entry);
    }
    let index = file.len() as i64;
    file.extend_from_slice(&entries);
    file[..8].copy_from_slice(b"AMD_RDF ");
    file[16..24].copy_from_slice(&index.to_le_bytes());
    file[24..32].copy_from_slice(&(entries.len() as i64).to_le_bytes());
    file
}

fn words(values: &[u32]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_le_bytes()).collect()
}

/// A derived counter chunk as the Radeon Developer Panel writes it.
fn derived(
    index: u32,
    unit: u32,
    parts: &[u32],
    name: &str,
    values: &[f64],
) -> (&'static str, Vec<u8>, Vec<u8>) {
    let description = "what it counts";
    let header = words(&[
        0,
        index,
        parts.len() as u32,
        unit,
        name.len() as u32,
        description.len() as u32,
    ]);
    let mut data: Vec<u8> = values.iter().flat_map(|v| v.to_le_bytes()).collect();
    data.extend(words(parts));
    data.extend(name.as_bytes());
    data.extend(description.as_bytes());
    ("DerivedSpmCtr", header, data)
}

#[test]
fn counters_are_placed_on_the_trace_clock_and_summed_by_overlap() {
    // The trace's stamp sits 100 ticks below a wrap of its 36 bits; the
    // samples' full timestamps come every 160 ticks (1.6 µs at 100 MHz),
    // the later two past the wrap.
    let stamp = (1u64 << 36) - 100;
    let stamp_us = 1000.0;
    let stamps: Vec<u8> = (0..3u64)
        .flat_map(|k| ((7u64 << 36) + stamp + k * 160).to_le_bytes())
        .collect();
    let file = rdf_file_with_headers(&[
        ("SpmSession", words(&[0, 0, 4096, 3, 0]), stamps),
        // Out of order: indices, not places in the file, name counters.
        derived(2, 1, &[0, 1], "Hit", &[50.0, 100.0, 25.0]),
        derived(1, 5, &[], "Hits", &[5.0, 20.0, 10.0]),
        derived(0, 5, &[], "Requests", &[10.0, 20.0, 40.0]),
        derived(3, 9, &[], "Unknown", &[1.0, 1.0, 1.0]),
        ("DerivedSpmGroup", words(&[0, 0, 1, 5, 0]), {
            let mut data = words(&[2]);
            data.extend(b"Cache");
            data
        }),
    ]);
    let chunks = rdf::chunks(&file).unwrap();
    let counters = crate::counters::Counters::read(&file, &chunks, 1e8, (stamp, stamp_us)).unwrap();
    for (got, want) in counters.samples.iter().zip([1000.0, 1001.6, 1003.2]) {
        assert!((got - want).abs() < 1e-6, "{:?}", counters.samples);
    }
    let names: Vec<&str> = counters.counters.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, ["Requests", "Hits", "Hit", "Unknown"]);
    assert_eq!(counters.counters[2].components, [0, 1]);
    assert_eq!(counters.counters[2].description, "what it counts");
    assert_eq!(counters.counters[3].unit, None);
    assert_eq!(counters.groups[0].name, "Cache");
    assert_eq!(counters.groups[0].counters, [2]);

    // All of it: 100 × 35 hits / 70 requests.
    let all = (900.0, 1100.0);
    assert_eq!(counters.over(2, all), Some(50.0));
    assert_eq!(counters.over(0, all), Some(70.0));
    // The second sample (counted from 1000 to 1001.6) and half of the
    // third: 100 × (20 + 5) / (20 + 20), where summing the per-sample
    // percentages or taking samples whole would give something else.
    let part = (1000.0, 1002.4);
    let hit = counters.over(2, part).unwrap();
    assert!((hit - 62.5).abs() < 1e-9, "{hit}");
    // Nothing counted in a span before the first sample's time.
    assert_eq!(counters.over(2, (0.0, 10.0)), None);
}
