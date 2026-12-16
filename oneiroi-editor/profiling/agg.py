"""Aggregates sampled stacks of one process out of an xperf dump.

usage: agg.py dump.txt process_name [focus_regex ...]
"""
import re
import sys
from collections import Counter, defaultdict

path, proc = sys.argv[1], sys.argv[2]
focus = [re.compile(f) for f in sys.argv[3:]]

samples = {}  # (ts, tid) -> thread start
stacks = defaultdict(list)  # (ts, tid) -> [(no, frame)]
threads = {}

with open(path, encoding="utf-8", errors="replace") as f:
    for line in f:
        s = line.lstrip()
        if s.startswith("SampledProfile,"):
            parts = [p.strip() for p in s.split(",")]
            if not parts[2].startswith(proc):
                continue
            ts, tid = int(parts[1]), int(parts[3])
            samples[(ts, tid)] = parts[6]
        elif s.startswith("Stack,"):
            parts = [p.strip() for p in s.split(",", 5)]
            try:
                ts, tid, no = int(parts[1]), int(parts[2]), int(parts[3])
            except ValueError:
                continue
            key = (ts, tid)
            if key in samples:
                stacks[key].append((no, parts[5]))

# Only the phase: between the spins which mark its start and end.
def marked(name):
    return [k[0] for k, fr in stacks.items() if any(name in f for _, f in fr)]
starts, ends = marked("sampled_phase_start"), marked("sampled_phase_end")
if starts and ends:
    lo, hi = max(starts), min(ends)
    samples = {k: v for k, v in samples.items() if lo < k[0] < hi}
    print(f"phase window {lo/1e6:.2f} s .. {hi/1e6:.2f} s")
else:
    print("no phase markers, whole trace")

def clean(frame):
    # Generic hashes and addresses only split what is the same function.
    frame = re.sub(r"::h[0-9a-f]{16}$", "", frame)
    if "!0x" in frame:
        frame = frame.split("!")[0] + "!?"
    return frame

total = len(samples)
ts_all = sorted(ts for ts, _ in samples)
span = (ts_all[-1] - ts_all[0]) / 1e6 if ts_all else 0
print(f"samples {total}, over {span:.2f} s")

by_thread = Counter()
for (ts, tid), start in samples.items():
    by_thread[(tid, start)] += 1
print("\n== by thread ==")
for (tid, start), n in by_thread.most_common(15):
    print(f"{n:7d} {100*n/total:5.1f}%  {tid:6d} {start}")

def report(keys, title, top=60):
    n = len(keys)
    if n == 0:
        return
    incl, excl, mods = Counter(), Counter(), Counter()
    for key in keys:
        frames = [clean(fr) for _, fr in sorted(stacks.get(key, []))]
        if not frames:
            excl["<no stack>"] += 1
            continue
        excl[frames[0]] += 1
        mods[frames[0].split("!")[0]] += 1
        for fr in set(frames):
            incl[fr] += 1
    print(f"\n==== {title}: {n} samples ====")
    print("-- leaf module --")
    for m, c in mods.most_common(15):
        print(f"{c:7d} {100*c/n:5.1f}%  {m}")
    print("-- exclusive --")
    for fr, c in excl.most_common(top // 2):
        print(f"{c:7d} {100*c/n:5.1f}%  {fr[:160]}")
    print("-- inclusive --")
    for fr, c in incl.most_common(top):
        print(f"{c:7d} {100*c/n:5.1f}%  {fr[:160]}")

# The busiest thread is the one which runs the event loop.
main_tid = by_thread.most_common(1)[0][0][0]
report([k for k in samples if k[1] == main_tid], f"main thread {main_tid}", 140)
report(list(samples), "all threads", 60)

for rx in focus:
    keys = [k for k in samples if any(rx.search(fr) for _, fr in stacks.get(k, []))]
    sub = Counter()
    # What the matching frame calls: the frame right below it, nearer the leaf.
    for key in keys:
        frames = [clean(fr) for _, fr in sorted(stacks[key])]
        for i, fr in enumerate(frames):
            if rx.search(fr):
                sub[frames[i - 1] if i > 0 else "<self>"] += 1
                break
    print(f"\n==== callees of /{rx.pattern}/: {len(keys)} samples ====")
    for fr, c in sub.most_common(40):
        print(f"{c:7d} {100*c/max(1,len(keys)):5.1f}%  {fr[:160]}")

# Top-down tree of the main thread, nodes of at least 0.8 %.
import os
if os.environ.get("TREE"):
    keys = [k for k in samples if k[1] == main_tid]
    n = len(keys)
    root = {}
    def short(fr):
        fr = re.sub(r"<.*", "", fr)  # generics off
        return fr.replace("oneiroi-editor.exe!", "")
    for key in keys:
        frames = [short(clean(fr)) for _, fr in sorted(stacks.get(key, []), reverse=True)]
        node = root
        for fr in frames:
            child = node.setdefault(fr, [0, {}])
            child[0] += 1
            node = child[1]
    thr = float(os.environ.get("TREE")) / 100 * n
    def walk(node, depth, out):
        for fr, (c, kids) in sorted(node.items(), key=lambda kv: -kv[1][0]):
            if c < thr:
                continue
            # Collapse chains of one child.
            out.append(f"{'  '*depth}{100*c/n:5.1f}% {fr[:150]}")
            walk(kids, depth + 1, out)
    out = []
    walk(root, 0, out)
    print("\n==== tree ====")
    print("\n".join(out))
