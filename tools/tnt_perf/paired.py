"""Run a bounded, serial comparison. Reserve a quiet machine before starting.

From a Horizon checkout, using the same Python and environment as tnt_load:
  python paired.py run lab/path ref.exe test.exe abba --scene chain --side 10
  python paired.py summary lab/part1 lab/part2
The summary accepts separate AB and BA sessions. Only matching plain runs
qualify for a performance estimate. Review the per-run metrics and outcomes.
"""
import argparse
import ctypes
import json
from pathlib import Path
from statistics import median
import subprocess
import sys
import time

from compare import compare, read


def write(path, data):
    path.write_text(json.dumps(data, indent=2, allow_nan=False)+"\n",encoding="utf-8")


def host_times():
    i, k, u = (ctypes.c_ulonglong() for _ in range(3))
    if not ctypes.windll.kernel32.GetSystemTimes(ctypes.byref(i), ctypes.byref(k), ctypes.byref(u)):
        raise OSError("GetSystemTimes failed")
    return i.value, k.value + u.value


def check_host():
    if sys.platform != "win32":
        return {}
    ia, ta = host_times()
    time.sleep(1.5)
    ib, tb = host_times()
    cpu = 100 - 100*(ib-ia)/(tb-ta)
    if cpu > 30:
        raise RuntimeError(f"machine busy before launch ({cpu:.1f}% CPU). Ending the batch.")
    return {"background_cpu_before":round(cpu,1)}


def run(root, base, test, order, params):
    if "--client" in params or "--out" in params or any(p.startswith(("--client=", "--out=")) for p in params):
        raise ValueError("paired.py provides --client and --out")
    scene = params[params.index("--scene")+1]
    driver = Path("tools") / ("tnt_load.py" if scene in ("chain","live","burst") else "load_suite.py")
    a, b = base.resolve(strict=True), test.resolve(strict=True)
    root.mkdir(parents=True)
    manifest = dict(order=order, args=params, runs=[])
    write(root/"session.json",manifest)
    for index, key in enumerate(order, 1):
        if (root/"stop").exists():
            raise RuntimeError("batch stopped at world boundary")
        name = f"{index}{key}"
        run = dict(name=name, started_s=time.time(), **check_host())
        print(f"{root.name} {name} {run}",flush=True)
        cmd = [sys.executable,str(driver),"--client",str(a if key=="a" else b),"--out",str(root/name),*params]
        with (root/(name+".txt")).open("w",encoding="utf-8") as log:
            result = subprocess.run(cmd, stdout=log, stderr=subprocess.STDOUT)
        run.update(exit=result.returncode, finished_s=time.time())
        manifest["runs"].append(run)
        write(root/"session.json",manifest)
        result.check_returncode()
        r = read(root/name,"report.json")
        if not r.get("completed") or r["exit"]:
            raise RuntimeError(f"{name} did not shut down cleanly")
        print({k:r.get(k) for k in ("total_world_ms","observed_s","elapsed_s","rss_peak_mb","blasts")},flush=True)
        if not index % 2:
            pair = ordered(root,manifest["runs"][-2:])
            result = compare(*pair)
            write(root/f"check{index//2}.json",result)
            if not result["matched"]:
                raise RuntimeError(result["issues"])
    return summary([root])


def ordered(root, runs):
    if sorted(x["name"][-1] for x in runs) != ["a","b"]:
        raise ValueError("incomplete pair")
    return [root/x["name"] for x in sorted(runs,key=lambda x:x["name"][-1])]


def summary(roots):
    pairs, digests, orders, paths = [], set(), [], set()
    inputs = None
    ref = None
    for root in roots:
        manifest = read(root,"session.json")
        if inputs is None:
            inputs = manifest["args"]
        elif inputs != manifest["args"]:
            raise ValueError("workload arguments differ")
        runs = manifest["runs"]
        if not runs or len(runs) % 2:
            raise ValueError("unpaired run")
        for i in range(0,len(runs),2):
            pair = ordered(root, runs[i:i+2])
            for folder in pair:
                path = folder.resolve(strict=True)
                if path in paths:
                    raise ValueError("duplicate run")
                paths.add(path)
            digests.add(tuple(read(folder,"report.json")["sha256"] for folder in pair))
            orders.append("".join(x["name"][-1] for x in runs[i:i+2]))
            if ref is not None:
                same = compare(ref,pair[0])
                if not same["matched"]:
                    raise ValueError(["reference scene changed", same["issues"]])
            ref = pair[0]
            result = compare(*pair)
            if not result["matched"]:
                raise ValueError(result["issues"])
            pairs.append(result)
    if len(digests)!=1:
        raise ValueError("binary changed")
    hashes = digests.pop()
    both = orders.count("ab")==orders.count("ba") and len(orders)>=2
    timed = both and hashes[0]!=hashes[1] and all(p["eligible_for_timing"] for p in pairs)
    info = dict(inputs=inputs, roots=[p.name for p in roots], sha256=hashes, orders=orders,
                matched=True, balanced_timing=timed, measurements={})
    for key in pairs[0]["measurements"]:
        if not all(key in p["measurements"] for p in pairs):
            continue
        x,y = zip(*(p["measurements"][key] for p in pairs))
        obs = info["measurements"][key] = dict(reference=x, candidate=y)
        if timed and min(x)>0:
            obs["median_saved_pct"] = round(100*(1-median(y)/median(x)),2)
            obs["ranges"] = "lower" if max(y)<min(x) else "higher" if min(y)>max(x) else "overlap"
    return info


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="task",required=True)
    new = sub.add_parser("run")
    for p in ("root","base","test"):
        new.add_argument(p,type=Path)
    new.add_argument("order",choices=("ab","ba","abba","baab"))
    new.add_argument("params",nargs=argparse.REMAINDER)
    analyze = sub.add_parser("summary")
    analyze.add_argument("roots",type=Path,nargs="+")
    analyze.add_argument("--file",type=Path)
    args = parser.parse_args()
    if args.task=="run":
        report = run(args.root,args.base,args.test,args.order,args.params)
        path = args.root/"paired.json"
    else:
        report = summary(args.roots)
        path = args.file
    if path:
        write(path, report)
    print(json.dumps(report,indent=2))

if __name__=="__main__":
    main()
