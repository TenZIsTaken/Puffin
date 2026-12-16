# Trimming idle CPU texture read buffers

## Choice on 16 December 2026

[Archived host reports](windows-footprint.md) account for 321–326 MiB of
CPU-side source containers, counted DXIL and idle read buffers combined.
On B01 each route sample reported 188, 6 and 127 MiB respectively. The
first through last read-pool counters added 1,272 hits and zero misses.
The other three runs added 1,306–1,339 hits and two or three misses.
These ten-second samples cannot reveal the overlap of storage requests,
which size classes were used or how many idle buffers could be released.

We first evaluated lossless source compression. The original pipeline
seed contained 19,044 distinct records totaling 197,125,180 bytes. The
maximum measured payload saving from individually compressing each record
with Python zlib level 1 and retaining only wins was 14,555,532 bytes.
Restricting the candidate to 1–256 KiB records with at least 256 bytes
saved left 17,121 records and **14,156,211 bytes** saved, or 13.50 MiB.
These figures omit metadata, compressor scratch, unpacking cost and late
shader consumers. The active source set would further reduce the benefit.
The source store remains unchanged. Keeping its originals avoids a
dependence on mutable cache files when recovering a shed variant, linking
or falling back from a replacement.

The next candidate targets idle CPU buffers. `LARP_IDLE_READ_TRIM=1`
enables it on native Windows with pooled reads and an idle limit above
32 MiB. The default is off. No change to texture selection, detail levels,
formats, I/O requests, decoded contents or GPU resources is intended.

## Ownership and reuse

* The [existing pool](../crates/larp-gpu/src/mips.rs) owns a block only
  after the last `Arc<Memory>` drops. The transient-buffer map and each
  storage request keep their own references. A cache hit removes the
  newest idle block of its class. A miss still makes a zeroed allocation.
  A rejected return frees the allocation normally.
* The [policy](../crates/larp-gpu/src/mips/idle_read.rs) stores counts
  under the existing pool lock. A checkout increments the active count
  even on a miss. The final return decrements it even if the idle cap
  rejects the block. Four ten-tick windows track the highest simultaneous
  count in each class. The current overlap carries across every boundary.
  The history covers the most recent 30–40 successful meter ticks.
  A skipped lock acquisition delays aging.
* Voluntary trimming preserves the newest idle blocks up to the recent
  peak plus 25% rounded up, with at least one extra. A dormant class keeps
  its newest block. Only blocks idle for at least 30 ticks qualify. The
  pass removes oldest first, leaves at least 32 MiB in the pool and frees
  at most 32 blocks and 4 MiB per tick. Larger individual blocks stay.
  Deallocation uses the existing allocator outside the lock.
* The first miss after voluntary eviction in a class protects it from
  further voluntary eviction for the rest of the process. A single large
  returning burst can still miss on many requests. Once the original
  pressure guard fires, its independent 10-tick age rule and one-block
  minimum per class take priority. The original two grace ticks before
  that guard remain intact.

The disabled path adds an optional pointer and a branch at checkout
and return. Enabled tracking allocates a fixed table of 20 classes once,
under 1 KiB on x64, with no extra lock or per-read allocation. Releasing
blocks during the presentation meter can incur allocator work. Later
misses can add allocation, zero-fill and page fault cost on read threads.
The allocator can retain returned memory. Smaller idle capacity does
not guarantee a smaller private commitment or working set.

## Reproduction

To repeat the private seed estimate, use the lab Python environment with
`blake3`. Keep the binary and any data derived from its records private.

```powershell
@'
from pathlib import Path
import blake3, hashlib, zlib
p = Path.home() / "PuffinLab/seed/cache/pipelines/created-shaders.bin"
seen = set()
total = gross = selected = saved = 0
digest = hashlib.sha256()
with p.open("rb") as f:
    tag = f.read(8)
    assert tag == b"VICPSHD1"
    digest.update(tag)
    while field := f.read(4):
        assert len(field) == 4
        n = int.from_bytes(field, "little")
        data = f.read(n)
        assert len(data) == n
        digest.update(field)
        digest.update(data)
        key = blake3.blake3(data).digest()
        if key in seen:
            continue
        seen.add(key)
        total += n
        encoded = zlib.compress(data, 1)
        assert zlib.decompress(encoded) == data
        delta = n - len(encoded)
        gross += max(0, delta)
        if 1024 <= n <= 256 * 1024 and delta >= 256:
            selected += 1
            saved += delta
assert digest.hexdigest() == "e7556392d5ef314388fad77e2e75475a9a82b55d697adb670f226eb2e3721b22"
print(len(seen), total, gross, selected, saved)
'@ | & "$HOME\PuffinLab\venv\Scripts\python.exe" -IB -
```

The focused CPU checks use the configured Windows Rust and SDK shell.

```powershell
cargo test --locked -p larp-gpu --lib --features replay -- mips::read_pool_tests:: mips::idle_read:: runtime_changes_reuse_entries_but_description_inputs_do_not --test-threads=1 --nocapture
```

The 16 December debug replay build passed 13/13 checks in
`$HOME\PuffinLab\tests\idle-read-01.log`. Six [new cases](../crates/larp-gpu/src/mips/idle_read/tests.rs)
exercise production pool transitions with synthetic allocation tokens.
The others cover the previous pool behavior and manifest identity.

After a constructed burst of 64 simultaneous 2 MiB reads, the control
kept 128 MiB idle and the candidate retained 32 MiB by tick 63. Both
served the next eight overlapping reads on each of 90 ticks from the
same hot tail, for 720 hits. A second case demonstrates the regression
risk. After trimming to 16 blocks, a burst of 17 needed one allocation.
That class stopped voluntary trimming, another class continued and the
original pressure response still operated. The tests establish logical
idle retention and ownership on constructed sequences. They do not
measure physical release, allocator latency or the gameplay hit rate.

## Next grouped trial

At the next representative comparison, keep the pooled-read setting,
idle cap, route, cache and graphics settings fixed. Compare default and
opt-in, including a stream-heavy return after a quiet period. The
`LARP_MEM_LOG=1` reports retain the same hits, misses, idle capacity and
cumulative released counts. The extra `mip read pool idle trimming`
row reports meter ticks, cumulative voluntary bytes and classes protected
after a miss. Voluntary bytes are a subset of total released bytes. Track
private commit, working set, stream stalls, frame tails and exact imagery.
Do not promote a smaller idle cache that loses work or harms stability.
