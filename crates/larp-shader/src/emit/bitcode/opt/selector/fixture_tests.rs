//! CPU-only export hook for the ignored observed_bindings test. Supply
//! LARP_TEST_SELECTOR_DIR (fresh absolute directory) and the three sources
//! below in order. No archived instructions outside the proved selectors
//! are emitted. The two forms use the same dynamic input and output code.
use super::{Bin, Module, Op, Term, V, plan, pred, wave};
use crate::emit::{
    bitcode::{Attr, Const},
    lower,
    shader::{Shader, flags},
    validator::Validator,
};
use std::{
    cell::RefCell,
    collections::HashMap,
    fs,
    io::Write,
    path::{Path, PathBuf},
};

const FIRST: u64 = 0x5cf00dc39042edaf;
const SECOND: u64 = 0x940c2635dc1312f4;
const PAIRED: u64 = 0xbe6ce5d849d51127;
type Table = [u32; 32];

struct Pending {
    dir: PathBuf,
    table: Table,
    scalar: [Vec<u8>; 2],
    checked_second: bool,
}

thread_local! {
    // The source archive test translates exactly one ordered selection
    // on one thread. An incomplete selection never produces a fixture.
    static PENDING: RefCell<Option<Pending>> = const { RefCell::new(None) };
}

pub(super) fn capture(m: &Module, hash: u64) {
    let Some(path) = std::env::var_os("LARP_TEST_SELECTOR_DIR") else {
        return;
    };
    let dir = PathBuf::from(path);
    assert!(dir.is_absolute() && !dir.try_exists().unwrap());
    assert!(cfg!(windows) && !larp_core::host::on_wine());
    assert!(lower::host_nvidia() && lower::host_max_wave() == 32 && !m.pixel_stage);
    assert_eq!(lower::in_lane_pairs(), hash == PAIRED);
    PENDING.with_borrow_mut(|slot| match hash {
        FIRST => {
            assert!(slot.is_none());
            let p = plan(m).expect("missing original scalar selector");
            assert_eq!(p.cases, 26);
            let scalar = scalar_kernel(m, &p);
            *slot = Some(Pending {
                dir,
                table: p.table,
                scalar,
                checked_second: false,
            });
        }
        SECOND => {
            let prior = slot.as_mut().expect("second selector arrived before first");
            assert!(!prior.checked_second && prior.dir == dir);
            let p = plan(m).expect("missing second scalar selector");
            assert!(
                p.cases == 26 && p.table == prior.table,
                "scalar selector disagreement"
            );
            prior.checked_second = true;
        }
        PAIRED => {
            let prior = slot.take().expect("paired selector arrived before scalar");
            assert!(prior.checked_second && prior.dir == dir);
            let wave = paired_kernel(m, &prior.table);
            save(&dir, prior.table, prior.scalar, wave);
        }
        _ => panic!("unexpected source in selector export"),
    });
}

fn save(dir: &Path, table: Table, mut scalar: [Vec<u8>; 2], mut wave: [Vec<u8>; 2]) {
    // SDK validation signs these exact bytes. Emit only after all four
    // independent containers pass and every private lookup agrees.
    let mut sdk = Validator::load(Some(&Validator::default_path().unwrap())).unwrap();
    for pair in [&mut scalar, &mut wave] {
        for bytes in pair.iter_mut() {
            sdk.validate(bytes).expect("selector kernel SDK validation");
        }
        assert!(pair[0] != pair[1]);
    }
    fs::create_dir(dir).unwrap();
    let write = |file: &str, data: &[u8]| {
        let mut f = fs::File::create_new(dir.join(file)).unwrap();
        f.write_all(data).unwrap();
        f.sync_all().unwrap();
    };
    for (name, pair) in [("scalar", scalar), ("wave", wave)] {
        write(&format!("{name}.before.dxil"), &pair[0]);
        write(&format!("{name}.after.dxil"), &pair[1]);
    }
    write(
        "table.bin",
        &table
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect::<Vec<_>>(),
    );
    write("complete.txt", b"selector_fixture=1\n");
}

// Import only the in-scope integer DAG in original instruction order.
// External definitions have to be explicitly bound to dynamic inputs.
// No external load, store, handle, float arithmetic or other opcode can
// sneak into the timed body, even if the production proof grows later.
struct Import<'a> {
    source: &'a Module,
    map: HashMap<V, V>,
}

impl<'a> Import<'a> {
    fn new(source: &'a Module) -> Self {
        Self {
            source,
            map: HashMap::new(),
        }
    }

    fn bind(&mut self, original: V, local: V) {
        if let Some(previous) = self.map.insert(original, local) {
            assert_eq!(previous, local, "incompatible source aliases");
        }
    }

    fn operand(&self, s: &mut Shader, v: V) -> V {
        if let Some(&n) = self.map.get(&v) {
            return n;
        }
        match self.source.int_k(v) {
            Some((1, n)) => s.m.bool(n != 0),
            Some((32, n)) => s.m.i32(n as u32),
            _ => panic!("unaccounted external selector operand"),
        }
    }

    fn op(&mut self, s: &mut Shader, b: usize, id: u32) {
        let inst = &self.source.insts[id as usize];
        let mut val = |x| self.operand(s, x);
        let item = match &inst.op {
            &Op::Bin(op @ (Bin::And | Bin::Xor), x, y) => {
                let (a, bits) = (val(x), val(y));
                s.m.bin(b, op, a, bits)
            }
            &Op::Cmp(test @ (pred::NE | pred::EQ), x, y) => {
                let (a, bits) = (val(x), val(y));
                s.m.cmp(b, test, a, bits)
            }
            &Op::Select(c, x, y) => {
                let (cond, t, f) = (val(c), val(x), val(y));
                s.m.select(b, cond, t, f)
            }
            Op::Call(f, args) => {
                assert_eq!(self.source.funcs[*f as usize].name, "dx.op.waveAllTrue");
                let &[opcode, input] = args.as_slice() else {
                    panic!()
                };
                assert_eq!(self.source.int_k(opcode), Some((32, 114)));
                let c = val(input);
                s.op(b, "waveAllTrue", Attr::NoUnwind, s.t.i1, 114, &[c])
            }
            _ => panic!("unaccounted selector instruction"),
        };
        assert_eq!(
            self.source.int_bits(inst.ty),
            s.m.int_bits(s.m.type_of(item))
        );
        self.bind(V::Inst(id), item);
    }

    fn copy(
        &mut self,
        s: &mut Shader,
        mut b: usize,
        mut old: usize,
        end: usize,
        head_ops: &[u32],
        voted: bool,
    ) -> (usize, Vec<V>) {
        // The CFG of both matched selectors has 26 decisions. Every hit
        // uses its own empty edge block, followed by the same PHI join.
        // The sense of the hit edge differs between scalar and paired.
        let join = s.m.new_block();
        let mut incoming = HashMap::new();
        for turn in 0..=26 {
            let original = &self.source.blocks[old];
            let mut copied = 0;
            for &id in &original.body {
                if turn != 0 || head_ops.contains(&id) {
                    self.op(s, b, id);
                    copied += 1;
                }
            }
            if turn == 0 {
                assert_eq!(copied, head_ops.len());
            }
            if turn == 26 {
                assert!(matches!(original.term,Some(Term::Br(to)) if to==end));
                assert!(incoming.insert(old, b).is_none());
                s.m.terminate(b, Term::Br(join));
                break;
            }
            let Some(Term::CondBr(c, t, f)) = original.term else {
                panic!("missing selector branch")
            };
            let (hit, next) = if voted { (t, f) } else { (f, t) };
            let pad = &self.source.blocks[hit];
            assert!(pad.body.is_empty() && pad.phis.is_empty());
            assert!(matches!(pad.term,Some(Term::Br(to)) if to==end));
            let leaf = s.m.new_block();
            let cont = s.m.new_block();
            let (yes, no) = if voted { (leaf, cont) } else { (cont, leaf) };
            let test = self.operand(s, c);
            s.m.terminate(b, Term::CondBr(test, yes, no));
            s.m.terminate(leaf, Term::Br(join));
            assert!(incoming.insert(hit, leaf).is_none());
            b = cont;
            old = next;
        }
        let result = self.source.blocks[end]
            .phis
            .iter()
            .map(|&id| {
                let Op::Phi(edges) = &self.source.insts[id as usize].op else {
                    panic!()
                };
                assert_eq!(edges.len(), 27);
                let values = edges
                    .iter()
                    .map(|&(x, from)| (self.operand(s, x), incoming[&from]))
                    .collect();
                let p = s.m.phi(join, s.t.i32);
                s.m.set_phi(p, values);
                p
            })
            .collect();
        (join, result)
    }
}

// t0 and u0 are raw root descriptors, both in space 1. Dispatch only in
// x, using whole groups and root addresses at the first payload DWORD.
// Byte offsets stay below the ordinary 2 GiB raw buffer guard.
fn kernel() -> (Shader, V, V, V) {
    let mut s = Shader::new(false);
    s.threads = Some([64, 1, 1]);
    s.wave_size = Some(32);
    let input = s.root_srv_handle(0);
    let output = s.root_uav_handle(0);
    let zero = s.m.i32(0);
    let tid = s.op(
        s.entry,
        "threadId.i32",
        Attr::ReadNone,
        s.t.i32,
        93,
        &[zero],
    );
    (s, input, output, tid)
}

fn imm(s: &mut Shader, b: usize, op: Bin, x: V, n: u32) -> V {
    let k = s.m.i32(n);
    s.m.bin(b, op, x, k)
}

fn load(s: &mut Shader, input: V, addr: V, mask: u8) -> V {
    let result = s.m.named_struct("dx.types.ResRet.i32", vec![s.t.i32; 5]);
    let unused = s.m.undef(s.t.i32);
    let mask = s.m.i8(mask);
    let align = s.m.i32(4);
    s.op(
        s.entry,
        "rawBufferLoad.i32",
        Attr::ReadOnly,
        result,
        139,
        &[input, addr, unused, mask, align],
    )
}

fn store(s: &mut Shader, b: usize, output: V, addr: V, words: &[V]) {
    assert!(matches!(words.len(), 1 | 4));
    let unused = s.m.undef(s.t.i32);
    let mask = s.m.i8(if words.len() == 1 { 1 } else { 15 });
    let align = s.m.i32(4);
    let mut data = [unused; 4];
    data[..words.len()].copy_from_slice(words);
    s.op(
        b,
        "rawBufferStore.i32",
        Attr::NoUnwind,
        s.t.void,
        140,
        &[
            output, addr, unused, data[0], data[1], data[2], data[3], mask, align,
        ],
    );
}

fn finish(mut s: Shader, votes: usize) -> Vec<u8> {
    let actual =
        s.m.blocks
            .iter()
            .flat_map(|b| &b.body)
            .filter(|&&id| s.m.call_args(V::Inst(id), "dx.op.waveAllTrue").is_some())
            .count();
    assert_eq!(actual, votes);
    s.m.drop_unused_functions();
    if s.m.usage().wave_ops {
        s.flags |= flags::WAVE_OPS;
    }
    // Already post-optimization IR. No recursive Shader::finish() or
    // inherited optimization switches in this isolated translation.
    s.finish_resources(0)
}

fn table_matches(m: &Module, expected: &Table) {
    let [g] = m.globals.as_slice() else {
        panic!("expected exactly one private table")
    };
    let Const::Aggregate(fields) = &m.consts[g.init.unwrap() as usize].1 else {
        panic!()
    };
    assert_eq!(fields.len(), 32);
    assert!(
        fields
            .iter()
            .zip(expected)
            .all(|(&i, &n)| m.int_k(V::Const(i)) == Some((32, n.into()))),
        "selector output tables disagree"
    );
}

fn scalar_kernel(source: &Module, p: &super::Plan) -> [Vec<u8>; 2] {
    let (mut s, input, output, tid) = kernel();
    let b = s.entry;
    let addr = imm(&mut s, b, Bin::Mul, tid, 4);
    let data = load(&mut s, input, addr, 1);
    let raw = s.m.extract(b, data, 0);
    let key = imm(&mut s, b, Bin::And, raw, 31);
    let mut copy = Import::new(source);
    copy.bind(p.key, key);
    let cmp = *source.blocks[p.head].body.last().unwrap();
    let (join, words) = copy.copy(&mut s, b, p.head, p.join, &[cmp], false);
    store(&mut s, join, output, addr, &words);
    s.m.terminate(join, Term::Ret);
    let before = finish(s.clone(), 0);
    let admitted = plan(&s.m).expect("scalar kernel does not match original");
    assert!(admitted.table == p.table);
    admitted.apply(&mut s.m, false);
    table_matches(&s.m, &p.table);
    [before, finish(s, 0)]
}

fn paired_kernel(source: &Module, expected: &Table) -> [Vec<u8>; 2] {
    let (mut s, input, output, tid) = kernel();
    let entry = s.entry;
    let addr = imm(&mut s, entry, Bin::Mul, tid, 48);
    let dest = imm(&mut s, entry, Bin::Mul, tid, 32);
    // input words: raw0 A/B, enable0/1, raw1 A/B, carried key A/B,
    // carried primary A/B, carried auxiliary A/B. enable bit 31 of
    // enable0 skips both regions physically. Bits 0/1 enable A/B.
    let rows = [0, 16, 32].map(|offset| {
        let at = imm(&mut s, entry, Bin::Add, addr, offset);
        load(&mut s, input, at, 15)
    });
    let enable = [2, 3].map(|n| s.m.extract(entry, rows[0], n));
    let zero = s.m.i32(0);
    let skip = imm(&mut s, entry, Bin::And, enable[0], 1 << 31);
    let active = s.m.cmp(entry, pred::EQ, skip, zero);
    let exit = s.m.new_block();
    let mut head = s.m.new_block();
    s.m.terminate(entry, Term::CondBr(active, head, exit));
    let mut out = Vec::new();
    let regions = wave::fixture_regions(source).expect("missing original paired selectors");
    assert_eq!(regions.len(), 2);
    for (region, (old, end, ops, internal, lanes)) in regions.into_iter().enumerate() {
        assert_eq!(internal.len(), 52);
        let mut copy = Import::new(source);
        for (h, [en, k, primary, aux]) in lanes.into_iter().enumerate() {
            let i = h as u32;
            let bits = imm(&mut s, head, Bin::And, enable[region], 1 << i);
            let on = s.m.cmp(head, pred::NE, bits, zero);
            let raw = s.m.extract(head, rows[region], i);
            let masked = imm(&mut s, head, Bin::And, raw, 31);
            let (disabled, seed, carry) = if region == 0 {
                (zero, zero, zero)
            } else {
                let old_key = s.m.extract(head, rows[1], i + 2);
                let old_value = s.m.extract(head, rows[2], i);
                let seed = s.m.select(head, on, zero, old_value);
                (old_key, seed, s.m.extract(head, rows[2], i + 2))
            };
            let key = s.m.select(head, on, masked, disabled);
            copy.bind(en, on);
            copy.bind(k, key);
            copy.bind(primary, seed);
            copy.bind(aux, carry);
        }
        let (join, words) = copy.copy(&mut s, head, old, end, &ops, true);
        assert_eq!(words.len(), 4);
        out.extend(words);
        if region == 0 {
            head = s.m.new_block();
            s.m.terminate(join, Term::Br(head));
        } else {
            // Per region, output auxiliary A/B then primary A/B.
            store(&mut s, join, output, dest, &out[..4]);
            let dst = imm(&mut s, join, Bin::Add, dest, 16);
            store(&mut s, join, output, dst, &out[4..]);
            s.m.terminate(join, Term::Br(exit));
        }
    }
    s.m.terminate(exit, Term::Ret);
    let before = finish(s.clone(), 52);
    wave::run(&mut s.m);
    table_matches(&s.m, expected);
    [before, finish(s, 0)]
}
