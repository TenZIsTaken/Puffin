//! Emit independent inputs to scripts/native/packed/fixture.cpp --compiler.
//! All branches and scalar address guards are built before optimization.
//! The compute wrapper exposes every selected DWORD to the CPU oracle.
use crate::emit::{
    self,
    bitcode::{Attr, Bin, Cast, Module, Term, V, opt::MODULE, pred},
    shader::Shader,
    validator::Validator,
};
use std::{fs, io::Write, path::PathBuf};

fn literal(s: &mut Shader, b: usize, op: Bin, v: V, k: u32) -> V {
    let k = s.m.i32(k);
    s.m.bin(b, op, v, k)
}

fn shifted(s: &mut Shader, b: usize, off: V, bias: V) -> V {
    let sum = s.m.bin(b, Bin::Add, off, bias);
    // As in the translated code, UMax prevents wrapping into the view.
    // Shader::op applies the outer 2 GiB guard on the actual access.
    s.op(b, "binary.i32", Attr::ReadNone, s.t.i32, 39, &[off, sum])
}

fn read(s: &mut Shader, b: usize, h: V, at: V, mask: u8, floats: bool) -> V {
    let (name, ty) = if floats {
        ("rawBufferLoad.f32", s.t.res_ret)
    } else {
        let ty = s.m.named_struct("dx.types.ResRet.i32", vec![s.t.i32; 5]);
        ("rawBufferLoad.i32", ty)
    };
    let undef = s.m.undef(s.t.i32);
    let mask = s.m.i8(mask);
    let align = s.m.i32(4);
    s.op(
        b,
        name,
        Attr::ReadOnly,
        ty,
        139,
        &[h, at, undef, mask, align],
    )
}

fn write(s: &mut Shader, b: usize, out: V, at: V, v: V) {
    let undef = s.m.undef(s.t.i32);
    let mask = s.m.i8(1);
    let align = s.m.i32(4);
    s.op(
        b,
        "rawBufferStore.i32",
        Attr::NoUnwind,
        s.t.void,
        140,
        &[out, at, undef, v, undef, undef, undef, mask, align],
    );
}

fn decode(s: &mut Shader, b: usize, indices: V, origin: V, bias: V, index: V) -> V {
    let sign = literal(s, b, Bin::AShr, index, 31);
    let adjust = literal(s, b, Bin::LShr, sign, 30);
    let corrected = s.m.bin(b, Bin::Add, index, adjust);
    let aligned = literal(s, b, Bin::And, corrected, !3);
    let off = s.m.bin(b, Bin::Add, origin, aligned);
    let at = shifted(s, b, off, bias);
    let words = read(s, b, indices, at, 1, false);
    let word = s.m.extract(b, words, 0);

    let multiple = literal(s, b, Bin::And, corrected, 0x1fff_fffc);
    let rem = s.m.bin(b, Bin::Sub, index, multiple);
    let bits = literal(s, b, Bin::Shl, rem, 3);
    let code = literal(s, b, Bin::Or, bits, 8 << 16);
    let shift = literal(s, b, Bin::And, code, 31);
    let data = s.m.bin(b, Bin::LShr, word, shift);
    let sixteen = s.m.i32(16);
    let [width, narrow] = [7, 5].map(|n| {
        let n = s.m.i32(n);
        s.op(
            b,
            "tertiary.i32",
            Attr::ReadNone,
            s.t.i32,
            52,
            &[n, sixteen, code],
        )
    });
    let full = s.m.i32(32);
    let large = s.m.cmp(b, pred::IUGE, width, full);
    let one = s.m.i32(1);
    let all = s.m.i32(u32::MAX);
    let power = s.m.bin(b, Bin::Shl, one, narrow);
    let small = s.m.bin(b, Bin::Sub, power, one);
    let mask = s.m.select(b, large, all, small);
    s.m.bin(b, Bin::And, data, mask)
}

struct Visit {
    records: V,
    base: V,
    bias: V,
    output: V,
    dst: V,
}

impl Visit {
    fn field(&self, s: &mut Shader, b: usize, field: u32) -> V {
        let off = literal(s, b, Bin::Add, self.base, 4 * field);
        let at = shifted(s, b, off, self.bias);
        let result = read(s, b, self.records, at, 1, true);
        let value = s.m.extract(b, result, 0);
        s.m.cast(b, Cast::Bitcast, value, s.t.i32)
    }

    fn fields<const N: usize>(&self, s: &mut Shader, b: usize, fields: [u32; N]) {
        // Keep trace writes outside each contiguous group of candidate reads.
        let values = fields.map(|f| self.field(s, b, f));
        for (f, v) in fields.into_iter().zip(values) {
            let dst = literal(s, b, Bin::Add, self.dst, 4 * (1 + f));
            write(s, b, self.output, dst, v);
        }
    }
}

fn kernel() -> Shader {
    let mut s = Shader::new(false);
    s.threads = Some([128, 1, 1]);
    let e = s.entry;
    let indices = s.table_srv_handle(0, (11, 0));
    let records = s.table_srv_handle(1, (11, 0));
    let jobs = s.table_srv_handle(2, (11, 0));
    let output = s.root_uav_handle(0);
    let lane = s.op(
        e,
        "flattenedThreadIdInGroup.i32",
        Attr::ReadNone,
        s.t.i32,
        96,
        &[],
    );
    let at = literal(&mut s, e, Bin::Shl, lane, 4);
    let job = read(&mut s, e, jobs, at, 15, false);
    let [origin, bias, stop, mode] = [0, 1, 2, 3].map(|i| s.m.extract(e, job, i));
    let index_bias = literal(&mut s, e, Bin::And, origin, 12);
    let origin = literal(&mut s, e, Bin::And, origin, !15);
    let bias = literal(&mut s, e, Bin::And, bias, 12);
    let row = literal(&mut s, e, Bin::Shl, lane, 8);
    let zero = s.m.i32(0);
    let two = s.m.i32(2);
    let active = literal(&mut s, e, Bin::And, mode, 1);
    let second = literal(&mut s, e, Bin::And, mode, 2);
    let active = s.m.cmp(e, pred::NE, active, zero);
    let second = s.m.cmp(e, pred::NE, second, zero);
    let [head, path_a, more, tail, gate_b, path_b, latch, exit] =
        std::array::from_fn(|_| s.m.new_block());
    s.m.terminate(e, Term::CondBr(active, head, exit));
    let index = s.m.phi(head, s.t.i32);
    let watchdog = s.m.phi(head, s.t.i32);
    let id = decode(&mut s, head, indices, origin, index_bias, index);
    let base = literal(&mut s, head, Bin::Mul, id, 60);
    let visit = s.m.bin(head, Bin::Add, row, index);
    let dst = literal(&mut s, head, Bin::Shl, visit, 6);
    let r = Visit {
        records,
        base,
        bias,
        output,
        dst,
    };
    let flags = r.field(&mut s, head, 14);
    write(&mut s, head, output, dst, id);
    let last = literal(&mut s, head, Bin::Add, dst, 60);
    write(&mut s, head, output, last, flags);
    s.m.terminate(head, Term::CondBr(second, gate_b, path_a));

    r.fields(&mut s, path_a, [0, 1, 2]);
    let bits = literal(&mut s, path_a, Bin::And, flags, 3);
    let take_more = s.m.cmp(path_a, pred::NE, bits, two);
    s.m.terminate(path_a, Term::CondBr(take_more, more, latch));
    r.fields(&mut s, more, [3, 4, 5, 6, 11, 12]);
    let bit = literal(&mut s, more, Bin::And, flags, 1);
    let take_tail = s.m.cmp(more, pred::NE, bit, zero);
    s.m.terminate(more, Term::CondBr(take_tail, tail, latch));
    r.fields(&mut s, tail, [7]);
    s.m.terminate(tail, Term::Br(latch));

    let bit = literal(&mut s, gate_b, Bin::And, flags, 2);
    let take_b = s.m.cmp(gate_b, pred::EQ, bit, zero);
    s.m.terminate(gate_b, Term::CondBr(take_b, path_b, latch));
    r.fields(&mut s, path_b, [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 13]);
    s.m.terminate(path_b, Term::Br(latch));

    let next = literal(&mut s, latch, Bin::Add, index, 1);
    let tick = literal(&mut s, latch, Bin::Add, watchdog, 1);
    s.m.set_phi(index, vec![(zero, e), (next, latch)]);
    s.m.set_phi(watchdog, vec![(zero, e), (tick, latch)]);
    let limit = s.m.i32(256);
    let finished = s.m.cmp(latch, pred::EQ, next, stop);
    let expired = s.m.cmp(latch, pred::IUGE, tick, limit);
    let leave = s.m.bin(latch, Bin::Or, finished, expired);
    s.m.terminate(latch, Term::CondBr(leave, exit, head));
    s.m.terminate(exit, Term::Ret);
    s
}

fn loads(m: &Module) -> [usize; 4] {
    let mut by_width = [0; 4];
    for block in &m.blocks {
        for &id in &block.body {
            if let Some((_, args, _)) = m.raw_srv_load(id) {
                let (8, mask @ (1 | 3 | 7 | 15)) = m.int_k(args[4]).unwrap() else {
                    panic!("noncontiguous raw read");
                };
                assert_eq!(m.int_k(args[5]), Some((32, 4)));
                by_width[mask.count_ones() as usize - 1] += 1;
            }
        }
    }
    by_width
}

#[test]
#[ignore = "writes paired synthetic DXIL to a fresh LARP_TEST_PACKED_DEVICE directory using the Windows SDK"]
fn packed_record_device_programs() {
    let dir = PathBuf::from(std::env::var_os("LARP_TEST_PACKED_DEVICE").unwrap());
    assert!(dir.is_absolute() && !dir.exists());
    let sdk = Validator::default_path().unwrap();
    let mut check = Validator::load(Some(&sdk)).unwrap();
    emit::set_host_nvidia(true);
    emit::set_host_max_wave(32);
    assert!(kernel().m.simplify_packed_indices());
    let [(base, before), (packed, after)] = [false, true].map(|enabled| {
        let mut shader = kernel();
        // Production enables this optimizer flag only on mesh programs.
        // Exercise the normal optimizer with both settings on identical IR.
        // Both finish calls then get the same ordinary compute cleanup.
        shader.m.packed_records = enabled;
        shader.m.optimise(MODULE);
        let widths = loads(&shader.m);
        let calls = widths.iter().sum::<usize>();
        let words = widths
            .iter()
            .enumerate()
            .map(|(i, n)| (i + 1) * n)
            .sum::<usize>();
        eprintln!("packed={enabled} raw_read_widths={widths:?} calls={calls} words={words}");
        // Four job words, one index word and 22 record fields across the CFG.
        assert_eq!(words, 27);
        let mut code = shader.finish();
        check.validate(&mut code).unwrap();
        (code, calls)
    });
    assert!(after < before, "unexercised record vectorization");
    assert!(base != packed);
    fs::create_dir(&dir).unwrap();
    for (file, bytes) in [("base.dxil", base), ("packed.dxil", packed)] {
        fs::File::create_new(dir.join(file))
            .unwrap()
            .write_all(&bytes)
            .unwrap();
    }
}
