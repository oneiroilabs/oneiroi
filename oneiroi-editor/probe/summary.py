# Summarises a frame log of ONEIROI_FRAME_LOG: frame intervals, how long a
# redraw took to reach the preview, how long the preview prepared, and how
# far apart wheel events were. Only frames with wheel events in between.
import csv, statistics, sys
def q(xs, p):
    xs = sorted(xs); return xs[min(len(xs) - 1, round((len(xs) - 1) * p))] if xs else float('nan')
for path in sys.argv[1:]:
    rows = [{k: int(v) for k, v in r.items()} for r in csv.DictReader(open(path))]
    rows = [r for r in rows if r['redraw_us'] >= 0]
    ival, ui, prep, gap = [], [], [], []
    wheel_times = [r['last_wheel_us'] for r in rows if r['wheels'] > 0]
    for a, b in zip(rows, rows[1:]):
        if b['wheels'] == 0 and a['wheels'] == 0: continue
        d = (b['prepare_us'] - a['prepare_us']) / 1e3
        if d > 250: continue
        ival.append(d)
    for r in rows:
        if r['wheels'] == 0: continue
        ui.append((r['prepare_us'] - r['redraw_us']) / 1e3)
        prep.append((r['prepared_us'] - r['prepare_us']) / 1e3)
    wheels = [b - a for a, b in zip(wheel_times, wheel_times[1:])]
    wheels = [w / 1e3 for w in wheels if w < 250e3]
    print(path, f"frames {len(rows)}, with wheel {len(prep)}")
    for name, xs in [("frame interval", ival), ("redraw->prepare (iced)", ui), ("prepare (preview cpu)", prep), ("wheel->wheel (per frame)", wheels)]:
        print(f"  {name:26} p50 {q(xs,.5):7.2f}  p95 {q(xs,.95):7.2f}  max {max(xs, default=float('nan')):7.2f} ms  n={len(xs)}")
