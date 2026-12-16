"""Verify one private PFTW01 command-shape trace and compare deterministic cuts.

Requires the existing blake3 package. This reports instrumented wall-clock
observations for the actual partition only, never a modeled frame time.
"""
import argparse
from collections import Counter, defaultdict
from dataclasses import dataclass, field
from hashlib import sha256
import json
from pathlib import Path
import re
import struct

from blake3 import blake3

HEADER = struct.Struct("<8s5Q6I")
EVENT = struct.Struct("<2Q5I")
LIMIT = 65536
TAGS = 2097152
MAX_BYTES = HEADER.size + LIMIT * EVENT.size + TAGS * 4 + 32
MODE = ("words", "weighted")
BEGIN, PUBLISH, EXECUTE, SUBMIT, EXTERNAL = range(1, 6)
NAMES = ("", "reset", "close", "draw", "draw_indexed", "dispatch", "dispatch_x",
         "dispatch_mesh", "dispatch_mesh_x", "execute_indirect", "table", "other_setter",
         "set_pipeline", "barrier", "upload", "other")
# Includes the one-word header. Classes 11, 13 and 15 have variable widths.
WIDTHS = (0, 2, 1, 5, 6, 4, 5, 4, 5, 7, 4, None, 2, None, 2, None)
MASK = (1 << 28) - 1
# Plain arguments are one u64 each, including u32 values. The total length
# above counts the header too. MeshX carries an unobserved indirect field.
DIRECT_ARGS = {3:4, 4:5, 5:3, 6:4, 7:3, 8:4}


def require(ok, why):
    if not ok:
        raise ValueError(why)


@dataclass
class Recording:
    born: int
    phase: int
    published: list = field(default_factory=list)
    executed: list = field(default_factory=list)
    submit: list = field(default_factory=list)
    external: list = field(default_factory=list)
    tags: list = field(default_factory=list)
    ends: list = field(default_factory=list)


def decode(blob, mode, pan, after):
    """Reserve order across threads isn't clock order. Check per-record causal edges."""
    require(HEADER.size + 32 <= len(blob) <= MAX_BYTES, "trace length")
    require(blake3(blob[:-32]).digest() == blob[-32:], "incomplete or corrupted trace")
    magic, anchor, offset, first, end, seal, weighted, words, low, bonus, n, nt = HEADER.unpack_from(blob)
    require(magic == b"PFTW01\0\0" and weighted in (0, 1) and MODE[weighted] == mode
            and (words, low, bonus) == (384, 192, 32), "policy mismatch")
    require(anchor == pan > 0 and offset == after > 0 and first == anchor + offset
            and end == first + 4 and seal == first + 12, "wrong cohort")
    require(0 < n <= LIMIT and 0 < nt <= TAGS
            and len(blob) == HEADER.size + EVENT.size * n + nt * 4 + 32, "counts or trailing bytes")
    cursor, stop = HEADER.size, len(blob) - 32
    jobs = {}
    lanes = defaultdict(list)
    for index in range(1, n + 1):
        require(cursor + EVENT.size <= stop, "truncated event")
        ns, duration, key, ordinal, kind, flag, count = EVENT.unpack_from(blob, cursor)
        cursor += EVENT.size
        require(ns + duration < 2**64 and 0 < key <= index and ordinal > 0, "event bounds")
        require((kind == EXECUTE and 1 <= count <= 384) or (kind != EXECUTE and count == duration == 0),
                "unexpected payload")
        if kind == BEGIN:
            require(key == index and flag == 0 and ordinal <= 4, "record identity or phase")
            jobs[key] = Recording(ns, ordinal)
            continue
        require(key in jobs and ns >= jobs[key].born, "event before begin")
        j = jobs[key]
        if kind == PUBLISH:
            require(flag <= 7 and flag & 3 != 3 and ordinal == len(j.published) + 1
                    and not j.submit and (not j.published or
                        (ns >= j.published[-1][0] and not j.published[-1][1] & 2)),
                    "reordered, repeated or contradictory publication")
            j.published.append((ns, flag))
        elif kind == EXECUTE:
            require(ordinal == len(j.executed) + 1 <= len(j.published)
                    and ns >= j.published[ordinal-1][0]
                    and (not j.executed or ns >= j.executed[-1][0] + j.executed[-1][1]),
                    "unpublished, overlapping or reordered chunk")
            lane = flag >> 8
            require(lane <= 32 and flag & 0xf0 == 0 and (not flag & 4 or flag & 8)
                    and bool(flag & 1) == bool(j.published[ordinal-1][1] & 2), "invalid execution flags")
            require(cursor + count * 4 <= stop, "truncated shape")
            part = struct.unpack_from(f"<{count}I", blob, cursor)
            cursor += 4 * count
            for idx, tag in enumerate(part):
                k, width = tag >> 28, tag & MASK
                require(k and (width == WIDTHS[k] if WIDTHS[k] else width >= 2), "invalid command width")
                require((k == 1) == (ordinal == 1 and idx == 0) and
                        (k == 2) == (bool(flag & 1) and idx + 1 == count), "wrong reset or close position")
            j.executed.append((ns, duration, flag))
            j.tags.extend(part)
            j.ends.append(len(j.tags))
            if lane:
                lanes[lane].append((ns, ns + duration))
        elif kind == EXTERNAL:
            require(flag == 0 and ordinal == len(j.published) and ns >= j.published[-1][0],
                    "unknown external prefix")
            j.external.append((ordinal, ns))
        elif kind == SUBMIT:
            require(flag <= 3 and ordinal == len(j.published) and j.published[-1][1] & 2
                    and ns >= j.published[-1][0], "submit before close or after abandonment")
            if flag & 1:
                require(ordinal == len(j.executed) and ns >= sum(j.executed[-1][:2]),
                        "premature done observation")
            j.submit.append((ns,flag))
        else:
            raise ValueError("unknown event type")
    require(cursor == stop and sum(len(j.tags) for j in jobs.values()) == nt, "event payload mismatch")
    for intervals in lanes.values():
        intervals.sort()
        require(all(a[1] <= b[0] for a,b in zip(intervals,intervals[1:])), "overlapping worker samples")
    meta = dict(mode=mode, pan_queue=anchor, after=offset, first=first, end=end, seal=seal,
                events=n, tags=nt, bytes=len(blob), recordings=len(jobs), blake3=blob[-32:].hex())
    return jobs,meta


def partition(tags, boundaries, weighted):
    """The unconditional check happens after every whole command.

    The charge is applied before deciding whether a costly command can
    hand off. An external call following an *already* empty flush remains
    a boundary even if the other policy has a pending chunk there.
    """
    words = costly = 0
    for index,tag in enumerate(tags,1):
        op = tag >> 28
        words += tag & MASK
        site = 3 <= op <= 9
        costly += int(site)
        if op == 2:
            reason = "close"
        elif words >= 384:
            reason = "threshold"
        elif weighted and site and words >= 192 and words + 32 * costly >= 384:
            reason = "early"
        elif index in boundaries:
            reason = "external"
        else:
            continue
        yield index,reason,words,costly
        words = costly = 0
    require(words == 0, "unreconstructable final chunk")


def dist(values):
    seq = sorted(values)
    n = len(seq)
    return (dict(n=n, total=sum(seq), min=seq[0], max=seq[-1],
                 **{f"p{p}":seq[(p*n-1)//100] for p in (50,95,99)}) if n else None)


def terminal_sites(tags, chunks, boundaries, counts):
    """Upper bound on terminals after adjacent setters in one submitted recording.

    The 64-call poll clock starts over in translate(), including RESET. Only
    the direct call's ordinal controls whether it crosses a poll. A setter
    immediately after a poll can start a new run. External endpoints denote
    the *number* of preceding commands, including a possible empty flush.
    """
    start = 0
    sites = set()
    for end,_,_,_ in chunks:
        require(start<end<=len(tags), "bad terminal chunk")
        for i in range(start,end):
            op = tags[i]>>28
            if op not in DIRECT_ARGS:
                continue
            require((tags[i]&MASK)==1+DIRECT_ARGS[op], "terminal argument width")
            counts["direct_forms"] += 1
            prev = tags[i-1]>>28 if i else 0
            if prev not in (10,11):
                counts["no_immediate_setter"] += 1
            elif i in boundaries:
                counts["external_boundary"] += 1
            elif i == start:
                counts["chunk_boundary"] += 1
            elif (i-start+1)%64 == 0:
                counts["abandonment_poll"] += 1
            else:
                counts[op] += 1
                counts["after_table" if prev==10 else "after_other_setter"] += 1
                sites.add(i)
        start = end
    require(start==len(tags), "terminal coverage")
    return sites


def terminal_summary(counts, commands):
    by_op = {NAMES[op]:counts[op] for op in DIRECT_ARGS}
    blocked = {k:counts[k] for k in ("no_immediate_setter","external_boundary",
                                      "chunk_boundary","abandonment_poll")}
    eligible = sum(by_op.values())
    require(counts["direct_forms"]==sum(commands[k] for k in by_op)==eligible+sum(blocked.values())
            and eligible==counts["after_table"]+counts["after_other_setter"], "terminal accounting")
    return dict(direct_forms=counts["direct_forms"], opportunity_upper_bound=eligible,
                by_opcode_upper_bound=by_op, non_mesh_upper_bound=sum(counts[k] for k in (3,4,5,6)),
                after_table=counts["after_table"],after_other_setter=counts["after_other_setter"],
                excluded=blocked)


def comparison(jobs,meta):
    actual = meta["mode"]
    counts, by_phase, reasons = Counter(),Counter(),Counter()
    cuts = {k:[] for k in MODE}
    terminals = {k:Counter() for k in MODE}
    same_site = Counter()
    publish_delay, elapsed, workers, sizes = [],[],Counter(),[]
    hashes = []
    changed = ext = forced_empty = terminal = ready = 0
    for j in jobs.values():
        require(len(j.published) == len(j.executed), "missing execution at trace seal")
        boundaries = [j.ends[i-1] for i,_ in j.external]
        forced = set(boundaries)
        require(all(not flags & 1 or j.ends[k] in forced
                    for k,(_,flags) in enumerate(j.published)), "missing external handoff")
        observed = [(idx,"external" if flags & 1 else "close" if flags & 2 else "automatic")
                    for idx,(_,flags) in zip(j.ends,j.published)]
        original = list(partition(j.tags,forced,actual=="weighted"))
        require([(i,r if r in ("external","close") else "automatic") for i,r,_,_ in original]==observed,
                "actual chunking differs from recorded policy")
        if any(flags & 12 for _,_,flags in j.executed):
            require(not j.submit, "submitted abandoned recording")
            reasons["abandoned"] += 1
        elif not j.submit:
            reasons["closed_without_submit" if j.published and j.published[-1][1]&2 else "open_without_submit"] += 1
        else:
            by_phase[j.phase] += 1
            ext += len(boundaries)
            forced_empty += sum(not j.published[i-1][1] & 1 for i,_ in j.external)
            terminal += len(j.submit)
            ready += int(bool(j.submit[0][1] & 1))
            sizes.append(len(j.tags))
            counts.update(NAMES[x>>28] for x in j.tags)
            hashes.append(sha256(struct.pack("<II",len(j.tags),len(boundaries))+
                          b"".join(struct.pack("<I",x) for seq in (j.tags,boundaries) for x in seq)).digest())
            alternative = list(partition(j.tags,forced,actual!="weighted"))
            changed += int([c[0] for c in original] != [c[0] for c in alternative])
            sites = {}
            for name,version in ((actual,original),(MODE[1-MODE.index(actual)],alternative)):
                require(sum(c[2] for c in version)==sum(t & MASK for t in j.tags)
                        and sum(c[3] for c in version)==sum(3<=t>>28<=9 for t in j.tags)
                        and forced.issubset({c[0] for c in version})
                        and version[-1][0]==len(j.tags) and version[-1][1]=="close", "partition lost work")
                cuts[name].extend(version)
                sites[name] = terminal_sites(j.tags,version,forced,terminals[name])
            same_site["both"] += len(sites["words"] & sites["weighted"])
            same_site["words_only"] += len(sites["words"] - sites["weighted"])
            same_site["weighted_only"] += len(sites["weighted"] - sites["words"])
            for (at,_),(start,duration,flag) in zip(j.published,j.executed):
                publish_delay.append(start-at)
                elapsed.append(duration)
                workers["worker" if flag>>8 else "inline"] += 1
                workers["required_at_entry" if flag&2 else "not_required_at_entry"] += 1
    require(len(hashes)+sum(reasons.values())==meta["recordings"] and hashes, "no complete submissions")
    desc = {}
    for policy,chunks in cuts.items():
        summary = terminal_summary(terminals[policy],counts)
        require(summary["opportunity_upper_bound"]==same_site["both"]+same_site[policy+"_only"],
                "unmatched terminal sites")
        desc[policy] = dict(chunks=len(chunks), reasons=dict(Counter(x[1] for x in chunks)),
                            words=dist(x[2] for x in chunks), costly_sites=dist(x[3] for x in chunks),
                            setter_terminal=summary)
    require(desc["words"]["costly_sites"]["total"]>0, "no candidate opcode sites")
    return dict(score=False,trace=meta,submitted_recordings=len(hashes),submitted_by_phase=dict(by_phase),
                excluded_recordings=dict(reasons),submission_markers=terminal,done_at_first_marker=ready,
                commands=dist(sizes),command_classes=dict(counts),external_markers=ext,
                external_after_automatic_or_close=forced_empty,recordings_with_changed_cuts=changed,
                submitted_multiset_sha256=sha256(b"".join(sorted(hashes))).hexdigest(),policies=desc,
                setter_terminal_same_trace=dict(same_site),
                setter_terminal_scope="Shape upper bounds within this trace only. Classes 10/11 immediately "
                    "before 3..8 in one chunk, excluding each 64th command as a terminal. No ExecuteIndirect. "
                    "DispatchMesh y/z and DispatchMeshX indirect, flags and payload are unknown. MeshX may "
                    "return before taking the state lock. DispatchX flags, masks, dimensions, actual host "
                    "and pipeline readiness are unobserved. No claim of lock reuse, issued work or speed.",
                observed=dict(mode=actual,flags=dict(workers),publish_to_translate_ns=dist(publish_delay),
                              translate_elapsed_ns=dist(elapsed)),
                scope="Submitted recordings begun in the four sampled cohorts only. No cross-trace workload "
                      "equivalence. The second policy "
                      "changes boundaries offline. No alternative scheduling times, CPU work saved, "
                      "full-frame coverage, graphical equivalence or native comparison.")


def audit(blob,mode,pan,after):
    return comparison(*decode(blob,mode,pan,after))


def read_pinned(path,pin,cap):
    require(path.is_file() and path.stat().st_size<=cap and not (path.parent/"INVALID.txt").exists(),
            "missing, oversized or explicitly excluded evidence")
    data = path.read_bytes()
    require(sha256(data).hexdigest()==pin, "SHA-256 mismatch")
    return data


def report(trace,sha,log,log_sha,mode,after):
    raw = read_pinned(trace,sha,MAX_BYTES)
    lines = read_pinned(log,log_sha,128<<20).decode("utf-8-sig").splitlines()
    anchor, = [s for s in lines if "capture window anchored to scripted pan" in s]
    complete, = [s for s in lines if "thin work trace complete" in s]
    mark = re.search(r"capture window anchored to scripted pan metered=(\d+) queue=(\d+)$",anchor)
    require(mark and int(mark[1])>0 and not any("thin work trace refused" in s or " ERROR " in s for s in lines),
            "missing anchor or rejected capture")
    result = audit(raw,mode,int(mark[2]),after)
    t = result["trace"]
    text = (f"thin work trace complete first={t['first']} weighted={str(mode=='weighted').lower()} "
            f"events={t['events']} bytes={t['bytes']}")
    require(complete.endswith(text) and lines.index(anchor)<lines.index(complete), "contradictory trace receipt")
    result.update(trace_sha256=sha,launcher_log_sha256=log_sha)
    return result


if __name__=="__main__":
    parser = argparse.ArgumentParser(description=__doc__,allow_abbrev=False)
    parser.add_argument("trace",type=Path)
    parser.add_argument("--sha",required=True)
    parser.add_argument("--log",required=True,type=Path)
    parser.add_argument("--log-sha",required=True)
    parser.add_argument("--mode",required=True,choices=MODE)
    parser.add_argument("--after",required=True,type=int)
    try:
        print(json.dumps(report(**vars(parser.parse_args())),indent=2))
    except (OSError, ValueError, struct.error) as e:
        parser.error(str(e))
