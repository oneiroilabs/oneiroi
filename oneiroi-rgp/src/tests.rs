//! Streams and files built bit by bit from the layouts in
//! rocprof-trace-decoder (`gfx10token.h`), Mesa (`ac_sqtt.h`) and the RDF
//! specification, read back.

use crate::{
    capture,
    marker::{self, Api, Kind},
    rdf,
    sqtt::{Token, Tokens, field},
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
