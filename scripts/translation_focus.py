"""Read-only startup gate for an isolated 4K Puffin run.

Record the first presentation window and several consecutive foreground
observations well before the route. Losing an established foreground or
changing the target after confirmation invalidates the run. The launcher
also applies the original full route and monitor checks separately.
"""
from datetime import datetime
from math import isfinite

PRIMARY = [0, 0, 3840, 2160]
DEADLINE = 45
HOLD = 1.0


class Guard:
    def __init__(self):
        self.first = None
        self.focus = None
        self.confirmed = None
        self.last = None
        self.count = 0

    def observe(self, elapsed, windows, markers):
        if not isfinite(elapsed) or elapsed < 0 or (self.last is not None and elapsed <= self.last):
            raise ValueError("invalid startup clock")
        self.last = elapsed
        self.count += 1
        if len(windows) > 1:
            raise ValueError("ambiguous primary window")
        if windows:
            hwnd, *rect, active = windows[0]
            if not self.first:
                self.first = (elapsed, hwnd)
            if not hwnd or hwnd != self.first[1]:
                raise ValueError("presentation window changed")
        else:
            active = False
            rect = []
        if self.confirmed is not None:
            if markers < 6 and (not active or rect != PRIMARY):
                raise ValueError("lost established foreground before route end")
            return
        if markers or elapsed >= DEADLINE:
            raise ValueError("no early foreground confirmation")
        if not active or rect != PRIMARY:
            if self.focus is not None:
                raise ValueError("lost focus while confirming presentation")
            return
        if self.focus is None:
            self.focus = elapsed
        if elapsed - self.focus >= HOLD:
            self.confirmed = dict(hwnd=hwnd, appeared=self.first[0], active=self.focus,
                                  confirmed=elapsed, observations=self.count)


def check(receipt, monitor, first_mark, last_mark):
    if (type(receipt) is not dict or set(receipt) != {"hwnd", "appeared", "active", "confirmed", "observations"}
            or type(receipt["hwnd"]) is not int or receipt["hwnd"] <= 0
            or any(type(receipt[k]) not in (int, float) or not isfinite(receipt[k])
                   for k in ("appeared", "active", "confirmed"))
            or not 0 <= receipt["appeared"] <= receipt["active"] < receipt["confirmed"] < DEADLINE
            or receipt["confirmed"]-receipt["active"] < HOLD):
        raise ValueError("late or incomplete startup receipt")
    count = receipt["observations"]
    if type(count) is not int or not 2 <= count <= len(monitor):
        raise ValueError("invalid startup monitor index")
    times = [datetime.fromisoformat(row[0]) for row in monitor]
    if any(t.tzinfo is None for t in times) or any(b <= a for a, b in zip(times, times[1:])):
        raise ValueError("invalid monitor clock")
    at = times[count-1]
    if not at < first_mark < last_mark or times[-1] < last_mark:
        raise ValueError("incomplete foreground coverage")
    target = [[receipt["hwnd"], *PRIMARY, True]]
    first = count-1
    while first > 0 and monitor[first-1][1] == target:
        first -= 1
    if any(len(row[1]) > 1 or (row[1] and row[1][0][0] != receipt["hwnd"])
           for row in monitor[:first]):
        raise ValueError("inconsistent startup window")
    if (at-times[first]).total_seconds() < HOLD-0.05:
        raise ValueError("no sustained confirmation")
    for t, row in zip(times[first:], monitor[first:]):
        if t <= last_mark and row[1] != target:
            raise ValueError("foreground mismatch")
