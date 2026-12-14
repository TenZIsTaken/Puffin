"""Size worker pools from the native CPU layout. macOS schedules the threads."""
import subprocess


def worker_defaults() -> dict:
    # Keep the preview's existing limits when the core classes are unknown.
    # Without an override the list translator sizes itself under Wine.
    workers = {"LARP_PIPELINE_WORKERS": "4", "LARP_IN_WORLD_PIPELINE_WORKERS": "2",
               "LARP_DSTORAGE_WORKERS": "4"}
    keys = [f"hw.perflevel{i}.{field}" for i in range(3) for field in ("name", "physicalcpu")]
    try:
        # -i skips the absent third level on two-class Macs.
        output = subprocess.check_output(
            ["/usr/sbin/sysctl", "-i", "hw.physicalcpu", "hw.nperflevels", *keys],
            text=True, stderr=subprocess.DEVNULL, timeout=2)
        values = dict(line.split(": ", 1) for line in output.splitlines())
        total = int(values["hw.physicalcpu"])
        levels = int(values["hw.nperflevels"])
        if levels not in (2, 3):
            return workers
        cores = {values[f"hw.perflevel{i}.name"]: int(values[f"hw.perflevel{i}.physicalcpu"])
                 for i in range(levels)}
    except (OSError, subprocess.SubprocessError, KeyError, ValueError):
        return workers

    expected = {"Performance", "Efficiency"}
    if levels == 3:
        expected.add("Super")
    if cores.keys() != expected or min(cores.values()) < 1 or sum(cores.values()) != total:
        return workers

    fast = cores.get("Super", 0) + cores["Performance"]
    layout = ", ".join(f"{count} {name}" for name, count in cores.items())
    if total <= 8 or fast < 4:
        print(f"Mac CPU ({layout}), keeping standard worker defaults", flush=True)
        return workers

    # Limit list translation to half the machine and reserve room for the
    # title's five recording threads. Storage and compilation can overlap.
    workers["LARP_THIN_THREADS"] = str(min(8, fast, total // 2))
    # Reads and decompression need to keep up with driving. Wine exposes
    # no dedicated efficiency-core pool, so keep the 16 GiB storage limit.
    print(f"Mac CPU ({layout}), worker defaults for lists {workers['LARP_THIN_THREADS']}, "
          f"pipelines {workers['LARP_PIPELINE_WORKERS']} loading / {workers['LARP_IN_WORLD_PIPELINE_WORKERS']} "
          f"in play, storage {workers['LARP_DSTORAGE_WORKERS']}", flush=True)
    return workers
