# Project 40 benchmark (Windows: uses typeperf and nvidia-smi). usage: python -I b40.py <label> <runs> [llama-server args overriding/added]
# Same model/prompt/ctx as RunLlama; 1 warm-up + N timed runs of 400 tokens; waits for an idle machine before each run.
import json, subprocess, sys, time, urllib.request, re, os, socket, threading, hashlib
EXE = os.environ["B40_EXE"]  # path to llama-server
MODEL = os.environ["B40_MODEL"]  # Qwen3.6-35B-A3B-UD-Q2_K_XL.gguf
OUT = os.path.join(os.path.dirname(os.path.abspath(__file__)), "res"); os.makedirs(OUT, exist_ok=True)
PROMPT = "請用繁體中文詳細說明光合作用的過程，包括光反應與暗反應，並舉例說明它對生態系統的重要性。"
N = 400
label, runs, extra = sys.argv[1], int(sys.argv[2]), sys.argv[3:]
base = ["-ngl", "auto", "-c", "16384", "-b", "2048", "-ub", "512", "-fa", "auto", "-ctk", "f16", "-ctv", "f16", "-np", "1", "-lv", "4"]
if "--raw" in extra:  # caller gives everything except model/host/port/ctx
    extra.remove("--raw"); base = ["-c", "16384", "-np", "1", "-lv", "4"]
def cpu(sec=3):
    o = subprocess.run(["typeperf", r"\Processor(_Total)\% Processor Time", "-sc", str(sec)], capture_output=True, text=True).stdout
    v = [float(m) for m in re.findall(r'"[^"]+","([\d.]+)"', o)]
    return sum(v) / len(v) if v else -1
def gpu():
    o = subprocess.run(["nvidia-smi", "--query-gpu=memory.used,utilization.gpu,clocks.sm,clocks.mem,power.draw,temperature.gpu", "--format=csv,noheader,nounits"], capture_output=True, text=True).stdout
    return o.strip()
def wait_quiet(limit=20.0, maxwait=1800):
    t0 = time.time()
    while True:
        c = cpu(3)
        if c < limit or time.time() - t0 > maxwait: return c
        print(f"  waiting: system CPU {c:.0f}%", flush=True); time.sleep(10)
s = socket.socket(); s.bind(("127.0.0.1", 0)); port = s.getsockname()[1]; s.close()
args = [EXE, "-m", MODEL, "--host", "127.0.0.1", "--port", str(port)] + base + extra
idle_cpu = wait_quiet(); before = gpu()
logf = open(os.path.join(OUT, f"log_{label}.txt"), "w", encoding="utf-8", errors="replace")
t0 = time.time()
p = subprocess.Popen(args, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
lines = []
def pump():
    for raw in p.stdout:
        x = raw.decode("utf-8", "replace"); logf.write(x); logf.flush(); lines.append(x)
threading.Thread(target=pump, daemon=True).start()
res = []
try:
    while True:
        try:
            if urllib.request.urlopen(f"http://127.0.0.1:{port}/health", timeout=2).status == 200: break
        except Exception: pass
        if p.poll() is not None: raise SystemExit("server exited: " + "".join(lines[-15:]))
        time.sleep(0.5)
    load_s = time.time() - t0
    loaded = gpu()
    DISTINCT = ["請用繁體中文詳細說明光合作用的過程，包括光反應與暗反應，並舉例說明它對生態系統的重要性。",
        "請用繁體中文詳細介紹板塊構造學說，包括板塊邊界的類型、地震與火山的成因，並舉出台灣的例子。",
        "請用繁體中文說明人體免疫系統如何運作，包括先天免疫與後天免疫，以及疫苗的原理。",
        "請用繁體中文解釋電腦中央處理器的運作原理，包括指令週期、快取記憶體與管線化，並說明它們如何影響效能。"]
    k = [0]
    def ask():
        prompt = PROMPT
        if os.environ.get("B40_DISTINCT") == "1":
            prompt = DISTINCT[k[0] % 4]; k[0] += 1
        body = {"messages": [{"role": "user", "content": prompt}], "max_tokens": N, "temperature": 0, "seed": 42,
                "ignore_eos": True, "cache_prompt": False, "stream": False}
        r = json.load(urllib.request.urlopen(urllib.request.Request(f"http://127.0.0.1:{port}/v1/chat/completions",
            data=json.dumps(body).encode(), headers={"Content-Type": "application/json"}), timeout=900))
        m = r["choices"][0]["message"]
        text = (m.get("reasoning_content") or "") + "\x00" + (m.get("content") or "")
        return r["timings"], text
    ask()
    for i in range(runs):
        c = wait_quiet()
        mon = subprocess.Popen(["typeperf", r"\Processor(_Total)\% Processor Time", r"\Process(llama-server)\% Processor Time", "-si", "1"], stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True)
        t, text = ask()
        mon.kill(); mo = mon.stdout.read()
        rows = [[float(x) for x in re.findall(r'"([\d.]+)"', l)] for l in mo.splitlines() if l.startswith('"12') or l[:2].isdigit() or l.startswith('"0') or l.startswith('"1')]
        rows = [r for r in rows if len(r) >= 2]
        other = [max(0.0, r[-2] - r[-1] / 12) for r in rows]
        other_avg = round(sum(other) / len(other), 1) if other else -1
        other_max = round(max(other), 1) if other else -1
        g = gpu()
        res.append({"tps": t["predicted_per_second"], "n": t["predicted_n"], "pp": t["prompt_per_second"], "cpu_before": round(c, 1), "other_cpu_avg": other_avg, "other_cpu_max": other_max, "gpu_after": g,
                    "sha": hashlib.sha256(text.encode()).hexdigest()[:12], "draft": t.get("draft_n"), "draft_ok": t.get("draft_n_accepted")})
        print(f"  {label} run {i+1}: {t['predicted_n']} tok @ {t['predicted_per_second']:.2f} tok/s (pp {t['prompt_per_second']:.0f}) cpu-before {c:.0f}% others {other_avg}%/{other_max}% out {res[-1]['sha']} draft {t.get('draft_n')}/{t.get('draft_n_accepted')}", flush=True)
    open(os.path.join(OUT, f"text_{label}.txt"), "w", encoding="utf-8").write(text)
    text_all = "".join(lines)
    keep = [l.strip() for l in text_all.splitlines() if re.search(r"offloaded|buffer size|fit|overrid|n_threads|CUDA0 |graph|repack|memory breakdown|\| +- ", l, re.I)]
    tps = [r["tps"] for r in res]
    out = {"label": label, "args": args[1:], "load_s": round(load_s, 1), "idle_cpu": round(idle_cpu, 1), "gpu_before": before, "gpu_loaded": loaded,
           "runs": res, "mean": sum(tps) / len(tps), "notes": keep[:120]}
    json.dump(out, open(os.path.join(OUT, f"res_{label}.json"), "w", encoding="utf-8"), ensure_ascii=False, indent=1)
    print(f"RESULT {label}: mean {out['mean']:.2f} tok/s  [{' / '.join(f'{x:.2f}' for x in tps)}]  load {load_s:.1f}s  gpu-before {before}  gpu-loaded {loaded}")
finally:
    p.terminate()
    try: p.wait(15)
    except Exception: p.kill()
    time.sleep(3)
