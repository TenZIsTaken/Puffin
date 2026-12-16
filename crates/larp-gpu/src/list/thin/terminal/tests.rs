use super::*;
use crate::list::thin::{CLOSE, RESET, TABLE, UPLOAD, state_run};

fn encode(op: u64, args: &[u64]) -> Vec<u64> {
    let mut v = vec![op | (args.len() as u64) << 16];
    v.extend_from_slice(args);
    v
}

#[test]
fn live_arguments_including_base_vertex_and_thread_dimensions() {
    let cases = [
        (Plain::DRAW, vec![0, 1, 3, 4], Command::Draw(0, 1, 3, 4)),
        (
            Plain::DRAW_INDEXED,
            vec![1, 2, 3, (-17i32).word(), 4],
            Command::Indexed(1, 2, 3, -17, 4),
        ),
        (
            Plain::DISPATCH,
            vec![9, 8, 7],
            Command::Dispatch(9, 8, 7, false),
        ),
        (
            Plain::DISPATCH_X,
            vec![9, 8, 7, 0x8000],
            Command::Dispatch(9, 8, 7, false),
        ),
        (
            Plain::DISPATCH_X,
            vec![9, 8, 7, 0x8000 | USE_THREAD_DIMENSIONS as u64],
            Command::Dispatch(9, 8, 7, true),
        ),
        (
            Plain::DISPATCH_MESH,
            vec![0x10000, 1, 1],
            Command::Mesh(0x10000),
        ),
        (Plain::DISPATCH_MESH_X, vec![17, 0, 0, 0], Command::Mesh(17)),
    ];
    for (op, args, expected) in cases {
        let op = op as u64;
        let mut words = encode(op, &args);
        let rest = encode(Plain::DRAW as u64, &[9; 4]);
        words.extend_from_slice(&rest);
        let mut stream = Commands(&words);
        let mut calls = 62;
        let pending = work::Pending::new(true);
        let mut producer = pending.meter();
        let mut retired = pending.meter();
        producer.note(op);
        pending.publish(&mut producer);
        assert_eq!(pending.estimate(0), work::BONUS as u64);
        assert_eq!(take(&mut stream, &mut calls, &mut retired), Some(expected));
        assert_eq!(calls, 63);
        assert_eq!(stream.0, rest);
        pending.retire(&mut retired);
        assert_eq!(pending.estimate(0), 0);
    }
}

fn refuse(words: &[u64], before: u64) {
    let mut stream = Commands(words);
    let mut calls = before;
    let pending = work::Pending::new(true);
    let mut retired = pending.meter();
    let mut producer = pending.meter();
    producer.note(Plain::DRAW as u64);
    pending.publish(&mut producer);
    assert_eq!(take(&mut stream, &mut calls, &mut retired), None);
    assert_eq!(calls, before);
    assert_eq!(stream.0, words);
    pending.retire(&mut retired);
    assert_eq!(pending.estimate(0), work::BONUS as u64);
}

#[test]
fn refuses_boundaries_and_unknown_or_malformed_arguments_before_advancing() {
    for op in [
        RESET,
        CLOSE,
        UPLOAD,
        TABLE,
        Plain::SET_PIPELINE as u64,
        Plain::EXECUTE_INDIRECT as u64,
    ] {
        refuse(&encode(op, &[Plain::DRAW as u64 | 4 << 16, 1, 1, 1]), 2);
    }
    for args in [[1, 1, 0, 0], [1, 0, 9, 0], [1, 0, 0, 7]] {
        refuse(&encode(Plain::DISPATCH_MESH_X as u64, &args), 2);
    }
    refuse(&encode(Plain::DISPATCH_MESH as u64, &[1, 2, 1]), 2);
    refuse(&encode(Plain::DRAW as u64, &[1, 2, 3, 4, 5]), 2);
    let draw = encode(Plain::DRAW as u64, &[1, 2, 3, 4]);
    for n in 0..draw.len() {
        refuse(&draw[..n], 2);
    }
    for calls in [63, 127, 191, 255, u64::MAX] {
        refuse(&draw, calls);
    }
}

#[test]
fn every_poll_and_stream_boundary_agrees_with_unfused_decode() {
    // Include setter runs crossing several polls and opcode-shaped data.
    let draw = encode(Plain::DRAW as u64, &[4, 2, 3, 1]);
    for count in 1..=193 {
        let mut words = Vec::new();
        for i in 0..count {
            words.extend(encode(TABLE, &[i, draw[0], 0]));
        }
        words.extend_from_slice(&draw);
        words.push(CLOSE);
        let mut rest = Commands(&words);
        let mut calls = 0;
        let mut setters = 0;
        let mut polls = Vec::new();
        let mut draws = 0;
        let mut fused = false;
        while let Some((op, args)) = rest.next() {
            calls += 1;
            if calls % 64 == 0 {
                polls.push(calls);
            }
            if op == TABLE {
                state_run((op, args), &mut rest, &mut calls, |_, a| {
                    assert_eq!(a, &[setters, draw[0], 0]);
                    setters += 1;
                });
                if let Some(cmd) = take(&mut rest, &mut calls, &mut work::Meter::default()) {
                    assert_eq!(cmd, Command::Draw(4, 2, 3, 1));
                    fused = true;
                    draws += 1;
                }
            } else if op == Plain::DRAW as u64 {
                assert_eq!(args, &draw[1..]);
                draws += 1;
            } else {
                assert_eq!(op, CLOSE);
                assert!(rest.0.is_empty());
            }
        }
        assert_eq!((calls, setters, draws), (count + 2, count, 1));
        assert_eq!(fused, (count + 1) % 64 != 0);
        assert_eq!(polls, (64..=count + 2).step_by(64).collect::<Vec<_>>());
    }
}
