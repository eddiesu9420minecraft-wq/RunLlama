"""Upgrade test: RunLlama built from origin/nightly (writes ssd://) -> this branch (vault://).

Isolated: RUNLLAMA_DATA_DIR and RUNLLAMA_STORAGE_BASE point into a fresh temp folder.
The user's real %APPDATA%\\RunLlama is never touched. No window opens (CREATE_NO_WINDOW).
"""
import hashlib, json, os, shutil, sqlite3, struct, subprocess, sys

import tempfile
if len(sys.argv) < 3:
    sys.exit(__doc__)
OLD, NEW = os.path.abspath(sys.argv[1]), os.path.abspath(sys.argv[2])
ROOT = os.path.abspath(sys.argv[3]) if len(sys.argv) > 3 else os.path.join(tempfile.gettempdir(), f"runllama-vault-upgrade-{os.getpid()}")
VAULT = os.path.join(ROOT, "vault")
MODELS = os.path.join(VAULT, "models", "pikara__tiny")
CREATE_NO_WINDOW = 0x08000000 if os.name == "nt" else 0

def env():
    e = dict(os.environ)
    e["RUNLLAMA_DATA_DIR"] = VAULT
    e["RUNLLAMA_STORAGE_BASE"] = os.path.join(ROOT, "base")
    return e

def run(exe, *args, ok=True):
    p = subprocess.run([exe, *args], env=env(), capture_output=True, text=True, encoding="utf-8", errors="replace", creationflags=CREATE_NO_WINDOW, timeout=120)
    if ok and p.returncode != 0:
        sys.exit(f"FAILED {os.path.basename(exe)} {args}: {p.returncode}\n{p.stdout}\n{p.stderr}")
    return p

def gguf_str(s):
    b = s.encode()
    return struct.pack("<Q", len(b)) + b

def tiny_gguf(path):
    # GGUF v3, no tensors, a few metadata keys (type 8 = string, 4 = uint32).
    kv = [("general.architecture", 8, gguf_str("llama")), ("general.name", 8, gguf_str("Tiny Test")), ("llama.context_length", 4, struct.pack("<I", 2048)), ("llama.block_count", 4, struct.pack("<I", 2))]
    data = b"GGUF" + struct.pack("<I", 3) + struct.pack("<Q", 1) + struct.pack("<Q", len(kv))
    for k, t, v in kv:
        data += gguf_str(k) + struct.pack("<I", t) + v
    data += b"\0" * (4096 - len(data) % 4096) + os.urandom(1 << 20)  # 1 MiB of "weights"
    with open(path, "wb") as f:
        f.write(data)

def sha(p):
    return hashlib.sha256(open(p, "rb").read()).hexdigest()

shutil.rmtree(ROOT, ignore_errors=True)
os.makedirs(MODELS)
model = os.path.join(MODELS, "tiny-Q4_K_M.gguf")
tiny_gguf(model)

# ---- old version ----
print(run(OLD, "--version").stdout.strip())
run(OLD, "config", "add-dir", os.path.join(VAULT, "models"))
listed = json.loads(run(OLD, "list", "--json").stdout)
print("old list:", [m.get("file_name") for m in listed]); assert len(listed) == 1, listed
db = os.path.join(VAULT, "runllama.db")
assert os.path.exists(db), "old version created the database"
# What the old desktop app stores: a chat, and the last AutoTune result whose file lives in ssd://benchmarks.
os.makedirs(os.path.join(VAULT, "benchmarks"), exist_ok=True)
tune_file = os.path.join(VAULT, "benchmarks", "autotune-20261205-095620.json")
json.dump({"model_path": model, "best": 1, "trials": [{"label": "current", "tg_tps": 26.6}, {"label": "threads-8", "tg_tps": 29.9}]}, open(tune_file, "w"))
c = sqlite3.connect(db)
c.execute("INSERT INTO settings (key, value) VALUES ('autotune_last', ?)", (json.dumps({"model_path": model, "best": 1, "trials": [], "cancelled": False, "saved_to": "ssd://benchmarks/autotune-20261205-095620.json"}),))
c.execute("INSERT INTO conversations (id, title, model_path, created_at, updated_at) VALUES ('c1', '測試對話 ssd://不要改', ?, 't', 't')", (model,))
for i, (role, text) in enumerate([("user", "你好，ssd://這段是使用者文字"), ("assistant", "哈囉！")]):
    c.execute("INSERT INTO messages (id, conv_id, seq, role, content, attachments_json, created_at) VALUES (?, 'c1', ?, ?, ?, '[]', 't')", (f"m{i}", i, role, text))
c.commit(); c.close()
before = {"model_sha": sha(model), "model_mtime": os.stat(model).st_mtime_ns, "tune_sha": sha(tune_file)}

# ---- new version ----
print(run(NEW, "--version").stdout.strip())
info = json.loads(run(NEW, "storage", "info", "--json").stdout)
print("new storage info:", {k: info[k] for k in ("scheme", "root", "uris_migrated", "legacy_scheme")})
assert info["scheme"] == "vault://" and info["uris_migrated"] is True
listed2 = json.loads(run(NEW, "list", "--json").stdout)
assert [m["path"] for m in listed2] == [m["path"] for m in listed], "same models, nothing re-scanned away"
p_new = run(NEW, "storage", "resolve", "vault://benchmarks/autotune-20261205-095620.json").stdout.strip()
r_old = run(NEW, "storage", "resolve", "ssd://benchmarks/autotune-20261205-095620.json")
assert p_new == r_old.stdout.strip() == tune_file, (p_new, r_old.stdout, tune_file)
assert "old name" in r_old.stderr
bad = run(NEW, "storage", "resolve", "vault://../escape", ok=False)
assert bad.returncode != 0, "traversal refused"
c = sqlite3.connect(db)
at = json.loads(c.execute("SELECT value FROM settings WHERE key='autotune_last'").fetchone()[0])
assert at["saved_to"] == "vault://benchmarks/autotune-20261205-095620.json", at
msgs = c.execute("SELECT content FROM messages ORDER BY seq").fetchall()
title = c.execute("SELECT title FROM conversations").fetchone()[0]
assert [m[0] for m in msgs] == ["你好，ssd://這段是使用者文字", "哈囉！"] and title == "測試對話 ssd://不要改", "chat history kept, user text untouched"
c.close()
assert sha(model) == before["model_sha"] and os.stat(model).st_mtime_ns == before["model_mtime"], "model untouched"
assert sha(tune_file) == before["tune_sha"], "AutoTune result untouched"
bak = os.path.join(VAULT, "runllama.db.pre-vault.bak")
assert os.path.exists(bak), "database backup made"
cb = sqlite3.connect(bak)
assert "ssd://" in cb.execute("SELECT value FROM settings WHERE key='autotune_last'").fetchone()[0]
cb.close()
# A second start does nothing more.
run(NEW, "storage", "info")
assert not os.path.exists(bak + "2")
print("models:", len(listed2), "| chat messages:", len(msgs), "| autotune saved_to:", at["saved_to"])
print("UPGRADE TEST PASSED")
